//! Runs the script with a chosen set of edits and remembers the output.

use crate::hunks::Script;
use crate::table::Table;
use std::collections::HashMap;
use std::io::{Read, Seek, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Runs versions of one script.
pub struct Runner<'a> {
    script: &'a Script,
    command: String,
    suffix: String,
    pub key: Vec<String>,
    timeout: Duration,
    memory: HashMap<u64, Option<Rc<Table>>>,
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

impl<'a> Runner<'a> {
    /// `command` is given to `sh -c` with `{file}` replaced by the script's path.
    pub fn new(
        script: &'a Script,
        command: String,
        suffix: String,
        key: Vec<String>,
        timeout: Duration,
    ) -> Runner<'a> {
        Runner {
            script,
            command,
            suffix,
            key,
            timeout,
            memory: HashMap::new(),
            runs: 0,
        }
    }

    /// The set holding every edit.
    pub fn all(&self) -> u64 {
        self.script.all()
    }

    /// Runs the script with the edits in `set`, always starting a new process.
    pub fn fresh(&mut self, set: u64) -> Result<Table, String> {
        self.runs += 1;
        self.execute(set).map_err(|e| e.trim_end().to_owned())
    }

    /// Starts the command, waits for it and reads its output as a table.
    fn execute(&self, set: u64) -> Result<Table, String> {
        let io = |e: std::io::Error| format!("cannot run the command: {e}");
        let mut file = tempfile::Builder::new()
            .prefix("hunkblame-")
            .suffix(&self.suffix)
            .tempfile()
            .map_err(io)?;
        file.write_all(&self.script.apply(set)).map_err(io)?;
        let path = quote(&file.path().to_string_lossy());
        let mut stdout = tempfile::tempfile().map_err(io)?;
        let mut stderr = tempfile::tempfile().map_err(io)?;
        let mut child = Command::new("sh")
            .args(["-c", &self.command.replace("{file}", &path)])
            .stdin(Stdio::null())
            .stdout(stdout.try_clone().map_err(io)?)
            .stderr(stderr.try_clone().map_err(io)?)
            .process_group(0)
            .spawn()
            .map_err(io)?;
        let status = wait(&mut child, self.timeout).map_err(io)?;
        let mut errors = Vec::new();
        stderr.rewind().map_err(io)?;
        stderr.read_to_end(&mut errors).map_err(io)?;
        let errors = String::from_utf8_lossy(&errors);
        match status {
            None => {
                let seconds = self.timeout.as_secs();
                return Err(format!("no result after {seconds} s\n{errors}"));
            }
            Some(status) if !status.success() => return Err(format!("{status}\n{errors}")),
            Some(_) => {}
        }
        let mut output = Vec::new();
        stdout.rewind().map_err(io)?;
        stdout.read_to_end(&mut output).map_err(io)?;
        Table::parse(&output, &self.key).map_err(|e| format!("{e}\n{errors}"))
    }

    /// Remembers `table` as the output for `set`.
    pub fn remember(&mut self, set: u64, table: Table) -> Rc<Table> {
        let table = Rc::new(table);
        self.memory.insert(set, Some(table.clone()));
        table
    }

    /// The output for `set`, or `None` when that version does not run.
    pub fn get(&mut self, set: u64) -> Option<Rc<Table>> {
        if let Some(known) = self.memory.get(&set) {
            return known.clone();
        }
        let table = self.fresh(set).ok().map(Rc::new);
        self.memory.insert(set, table.clone());
        table
    }
}
