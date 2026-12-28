//! Runs the script with a chosen set of edits and keeps the output on disk.

use crate::hunks::Patch;
use crate::repo::Repo;
use crate::table::Table;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// Most bytes of a command's error output that are kept.
const MAX_ERRORS: u64 = 8192;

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
    pub key: Vec<String>,
    dir: TempDir,
    known: HashMap<u64, Result<PathBuf, String>>,
    pub runs: usize,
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

/// Waits for `child`; past the deadline kills its process group and returns `None`.
fn wait(child: &mut Child, timeout: Duration) -> std::io::Result<Option<ExitStatus>> {
    let start = Instant::now();
    let mut pause = Duration::from_millis(1);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if start.elapsed() >= timeout {
            Command::new("sh")
                .args(["-c", &format!("kill -9 -{}", child.id())])
                .stderr(Stdio::null())
                .status()?;
            child.wait()?;
            return Ok(None);
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(50));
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
    /// command to run and the directory to run it in, if not the current one.
    fn put(
        &self,
        patch: &Patch,
        set: u64,
        dir: &Path,
        command: &str,
    ) -> std::io::Result<(String, Option<PathBuf>)> {
        match self {
            Place::File { name } => {
                let path = dir.join(name);
                std::fs::write(&path, patch.apply(0, set).unwrap_or_default())?;
                let path = quote(&path.to_string_lossy());
                let forms = ["\"{file}\"", "'{file}'", "{file}"];
                let command = forms
                    .iter()
                    .fold(command.to_owned(), |c, form| c.replace(form, &path));
                Ok((command, None))
            }
            Place::Copy(repo) => Ok((command.to_owned(), Some(repo.put(patch, set, dir)?))),
        }
    }
}

impl<'a> Runner<'a> {
    /// `command` is given to `sh -c`.
    pub fn new(
        patch: &'a Patch,
        place: Place,
        command: String,
        key: Vec<String>,
        timeout: Duration,
    ) -> Result<Runner<'a>, String> {
        let dir = tempfile::Builder::new().prefix("hunkblame-").tempdir();
        Ok(Runner {
            patch,
            place,
            command,
            timeout,
            key,
            dir: dir.map_err(|e| format!("cannot create a temporary directory: {e}"))?,
            known: HashMap::new(),
            runs: 0,
        })
    }

    /// The set holding every edit.
    pub fn all(&self) -> u64 {
        self.patch.all()
    }

    /// Runs one version. Returns where its CSV is, or why it does not run.
    fn execute(&self, set: u64, number: usize) -> Result<PathBuf, String> {
        let io = |e: std::io::Error| format!("cannot run the command: {e}");
        let name = |suffix: &str| self.dir.path().join(format!("{number}{suffix}"));
        let (work, output, errors) = (name(""), name(".csv"), name(".err"));
        std::fs::create_dir(&work).map_err(io)?;
        let put = self.place.put(self.patch, set, &work, &self.command);
        let (command, dir) = put.map_err(io)?;
        let mut child = Command::new("sh")
            .args(["-c", &command])
            .current_dir(dir.as_deref().unwrap_or(Path::new(".")))
            .stdin(Stdio::null())
            .stdout(File::create(&output).map_err(io)?)
            .stderr(File::create(&errors).map_err(io)?)
            .process_group(0)
            .spawn()
            .map_err(io)?;
        let status = wait(&mut child, self.timeout).map_err(io)?;
        let problem = match status {
            None => Some(format!("no result after {} s", self.timeout.as_secs())),
            Some(status) if !status.success() => Some(status.to_string()),
            Some(_) => Table::read(&output, &self.key).err(),
        };
        let result = match problem {
            None => Ok(output),
            Some(problem) => {
                let errors = last_errors(&errors).map_err(io)?;
                let _ = std::fs::remove_file(&output);
                Err(format!("{problem}\n{errors}").trim_end().to_owned())
            }
        };
        let _ = std::fs::remove_file(&errors);
        let _ = std::fs::remove_dir_all(&work);
        result
    }

    /// Runs each version once, in a new process, and returns the results in order.
    fn execute_all(&mut self, sets: &[u64]) -> Vec<Result<PathBuf, String>> {
        let first = self.runs;
        self.runs += sets.len();
        let numbered = sets.iter().enumerate();
        numbered
            .map(|(i, set)| self.execute(*set, first + i))
            .collect()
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
        Table::read(self.known[&set].as_ref().map_err(String::clone)?, &self.key)
    }

    /// The outputs of new runs of versions that have already run.
    pub fn again(&mut self, sets: &[u64]) -> Vec<Result<Table, String>> {
        let results = self.execute_all(sets).into_iter();
        results.map(|r| Table::read(&r?, &self.key)).collect()
    }
}
