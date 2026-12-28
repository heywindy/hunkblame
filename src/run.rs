//! Runs the script with a chosen set of edits and keeps the output on disk.

use crate::guard::Guard;
use crate::hunks::Patch;
use crate::repo::Repo;
use crate::table::Table;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

/// Most bytes of a command's error output that are kept.
const MAX_ERRORS: u64 = 8192;
/// How many bytes must still fit on the disk after a run that worked. If they
/// do not, the output may have been cut off without the command noticing.
const ROOM: usize = 1 << 16;
/// The same after a run that failed. It may have failed because one large write
/// did not fit, which leaves more room than small writes do.
const ROOM_AFTER_FAILURE: usize = 1 << 22;

/// How a version is put in place before a run.
pub enum Place {
    /// As one file with this name; its path replaces `{file}` in the command.
    File { name: String },
    /// As a copy of a repository's working directory, where the command runs.
    Copy(Repo),
}

/// Runs versions of the script.
pub struct Runner<'a> {
    patch: &'a Patch,
    place: Place,
    command: String,
    timeout: Duration,
    jobs: usize,
    pub key: Vec<String>,
    guard: Guard,
    known: HashMap<u64, Result<PathBuf, String>>,
    pub runs: usize,
    /// The first error of our own. After it nothing is run any more.
    broken: OnceLock<String>,
}

/// Quotes a path for `sh` when it holds anything unusual.
fn quote(path: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-".contains(c);
    if path.chars().all(plain) {
        path.to_owned()
    } else {
        format!("'{}'", path.replace('\'', r"'\''"))
    }
}

/// The end of a command's error output.
fn last_errors(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let start = file.metadata()?.len().saturating_sub(MAX_ERRORS);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).trim_end().to_owned())
}

impl Place {
    /// Writes the version with the edits in `set` into `dir`. Returns the
    /// command to run and the directory to run it in, if not the current one,
    /// or why there can be no such version.
    fn put(
        &self,
        patch: &Patch,
        set: u64,
        dir: &Path,
        command: &str,
    ) -> std::io::Result<Result<(String, Option<PathBuf>), String>> {
        match self {
            Place::File { name } => {
                let path = dir.join(name);
                std::fs::write(&path, patch.apply(0, set).unwrap_or_default())?;
                let path = quote(&path.to_string_lossy());
                let forms = ["\"{file}\"", "'{file}'", "{file}"];
                let command = forms
                    .iter()
                    .fold(command.to_owned(), |c, form| c.replace(form, &path));
                Ok(Ok((command, None)))
            }
            Place::Copy(repo) => {
                let dir = repo.put(patch, set, dir)?;
                Ok(dir.map(|dir| (command.to_owned(), Some(dir))))
            }
        }
    }
}

impl<'a> Runner<'a> {
    /// `command` is given to `sh -c`. At most `jobs` of them run at a time.
    pub fn new(
        patch: &'a Patch,
        place: Place,
        command: String,
        key: Vec<String>,
        timeout: Duration,
        jobs: usize,
    ) -> Result<Runner<'a>, String> {
        let guard = Guard::new();
        Ok(Runner {
            patch,
            place,
            command,
            timeout,
            jobs,
            key,
            guard: guard.map_err(|e| format!("cannot create a temporary directory: {e}"))?,
            known: HashMap::new(),
            runs: 0,
            broken: OnceLock::new(),
        })
    }

    /// The set holding every edit.
    pub fn all(&self) -> u64 {
        self.patch.all()
    }

    /// Fails if a version could not be put in place, started or read back. That
    /// says nothing about the version, so no result may be built on it.
    pub fn check(&self) -> Result<(), String> {
        self.broken.get().map_or(Ok(()), |e| Err(e.clone()))
    }

    /// Passes on what worked, and remembers an error of our own.
    fn own<T>(&self, result: std::io::Result<T>) -> Result<T, String> {
        let dir = self.guard.dir.display();
        let message = |e| format!("cannot run the command with temporary files in {dir}: {e}");
        result.map_err(|e| self.broken.get_or_init(|| message(e)).clone())
    }

    /// Runs one version. Returns where its CSV is, or why it does not run.
    fn execute(&self, set: u64, number: usize) -> Result<PathBuf, String> {
        self.check()?;
        let name = |suffix: &str| self.guard.dir.join(format!("{number}{suffix}"));
        let (work, output, errors, room) = (name(""), name(".csv"), name(".err"), name(".room"));
        self.own(std::fs::create_dir(&work))?;
        let put = self.place.put(self.patch, set, &work, &self.command);
        let (command, dir) = self.own(put)??;
        let dir = dir.as_deref().unwrap_or(Path::new("."));
        let [out, err] = [&output, &errors].map(|path| self.own(File::create(path)));
        let status = self.guard.run(&command, dir, [out?, err?], self.timeout);
        let status = self.own(status)?;
        let worked = status.is_some_and(|status| status.success());
        let bytes = if worked { ROOM } else { ROOM_AFTER_FAILURE };
        self.own(std::fs::write(&room, vec![0; bytes]))?;
        self.own(std::fs::remove_file(&room))?;
        let problem = match status {
            None => Some(format!(
                "no result after {} s; --timeout sets the limit",
                self.timeout.as_secs()
            )),
            Some(status) if !status.success() => Some(status.to_string()),
            Some(_) => self.read(&output).err(),
        };
        let result = match problem {
            None => Ok(output),
            Some(problem) => {
                let errors = self.own(last_errors(&errors))?;
                let _ = std::fs::remove_file(&output);
                Err(format!("{problem}\n{errors}").trim_end().to_owned())
            }
        };
        let _ = std::fs::remove_file(&errors);
        let _ = std::fs::remove_dir_all(&work);
        result
    }

    /// Reads the output of a run.
    fn read(&self, output: &Path) -> Result<Table, String> {
        Table::parse(self.own(std::fs::read(output))?, &self.key)
    }

    /// Runs each version once, in a new process, and returns the results in
    /// order. All of them have ended when this returns.
    fn execute_all(&mut self, sets: &[u64]) -> Vec<Result<PathBuf, String>> {
        let first = self.runs;
        self.runs += sets.len();
        let (runner, next) = (&*self, AtomicUsize::new(0));
        let work = || {
            let turns = std::iter::repeat_with(|| next.fetch_add(1, Ordering::Relaxed));
            let mine = turns.take_while(|i| *i < sets.len());
            mine.map(|i| (i, runner.execute(sets[i], first + i)))
                .collect::<Vec<_>>()
        };
        let mut results = std::thread::scope(|scope| {
            let count = runner.jobs.min(sets.len());
            let threads: Vec<_> = (0..count).map(|_| scope.spawn(work)).collect();
            let done = threads
                .into_iter()
                .map(|t| t.join().expect("a run panicked"));
            done.flatten().collect::<Vec<_>>()
        });
        results.sort_unstable_by_key(|(i, _)| *i);
        results.into_iter().map(|(_, result)| result).collect()
    }

    /// Runs the versions that have not run yet.
    pub fn fill(&mut self, sets: &[u64]) {
        let mut missing = sets.to_vec();
        missing.sort_unstable();
        missing.dedup();
        missing.retain(|set| !self.known.contains_key(set));
        let results = self.execute_all(&missing);
        self.known.extend(missing.into_iter().zip(results));
    }

    /// Whether this version has been run.
    pub fn knows(&self, set: u64) -> bool {
        self.known.contains_key(&set)
    }

    /// Whether this version runs.
    pub fn works(&mut self, set: u64) -> bool {
        self.fill(&[set]);
        self.known[&set].is_ok()
    }

    /// Why this version does not run, if it has been tried and does not.
    pub fn error(&self, set: u64) -> Option<&String> {
        self.known.get(&set)?.as_ref().err()
    }

    /// The output of this version, or why it does not run.
    pub fn table(&mut self, set: u64) -> Result<Table, String> {
        self.fill(&[set]);
        self.read(self.known[&set].as_ref().map_err(String::clone)?)
    }

    /// The outputs of new runs of versions that have already run.
    pub fn again(&mut self, sets: &[u64]) -> Vec<Result<Table, String>> {
        let results = self.execute_all(sets).into_iter();
        results.map(|output| self.read(&output?)).collect()
    }
}
