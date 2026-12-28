//! Stops commands and removes the temporary directory when this process ends,
//! even if it is killed.
//!
//! Every command has its own process group, so a signal that ends this process
//! does not reach it. A small `sh` process, the helper, therefore keeps a list
//! of the groups that run. It reads the changes to that list from a pipe. Only
//! this process holds the write end, and each new command until it has put
//! itself on the list, so no moment is left in which a command runs unlisted.
//! When this process is gone, the helper reaches the end of the pipe, kills the
//! groups on the list and removes the directory.
//!
//! A command that moves to a process group of its own is out of reach.

use std::fs::File;
use std::io::{Error, Result, Write};
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// The helper. Its argument is the directory to remove.
///
/// `+ 12` puts group 12 on the list. `- 12` takes it off and kills what is left
/// of it. That comes right after the end of the command, long before the system
/// has gone through all other numbers and gives 12 to a new process. The helper
/// ignores the signals of a terminal and starts nothing before the pipe ends.
/// It removes the directory in several attempts, since a process that was just
/// killed may still finish a write.
const HELPER: &str = r#"
trap '' HUP INT QUIT TERM
list=
while read -r change group; do
  others=
  for g in $list; do
    [ "$g" = "$group" ] || others="$others $g"
  done
  case $change in
    +) list="$others $group" ;;
    -) list=$others; kill -9 "-$group" ;;
  esac
done
for g in $list; do
  kill -9 "-$g"
done
for i in 1 2 3 4 5 6 7 8 9 10; do
  [ -e "$1" ] || exit 0
  rm -rf -- "$1" || sleep 0.1
done
"#;

/// What a new process does: it puts itself on the list through its standard
/// input, then closes that and becomes the command.
const START: &str = r#"echo "+ $$" >&0; exec sh -c "$1" </dev/null"#;

/// The helper process. Dropping this waits until it has cleaned up.
pub struct Guard {
    helper: Child,
}

/// Waits for `child`. Returns `None` if it still runs after `timeout`.
fn wait(child: &mut Child, timeout: Duration) -> Result<Option<ExitStatus>> {
    let start = Instant::now();
    let mut pause = Duration::from_millis(1);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if start.elapsed() >= timeout {
            return Ok(None);
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(50));
    }
}

impl Guard {
    /// Starts the helper, in its own process group so that Ctrl-C misses it.
    pub fn new(dir: &Path) -> Result<Guard> {
        let helper = Command::new("sh")
            .args(["-c", HELPER, "hunkblame-helper"])
            .arg(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()?;
        Ok(Guard { helper })
    }

    /// The write end of the pipe.
    fn pipe(&self) -> Result<&ChildStdin> {
        let pipe = self.helper.stdin.as_ref();
        pipe.ok_or_else(|| Error::other("the helper process is gone"))
    }

    /// Kills what is left of the group that `child` leads.
    fn stop(&self, child: &Child) -> Result<()> {
        let line = format!("- {}\n", child.id());
        let gone = |e| Error::other(format!("the helper process is gone: {e}"));
        self.pipe()?.write_all(line.as_bytes()).map_err(gone)
    }

    /// Runs `command` with `sh` in `dir`, writing to the files for its output
    /// and its errors. Returns `None` if it was stopped after `timeout`.
    pub fn run(
        &self,
        command: &str,
        dir: &Path,
        [output, errors]: [File; 2],
        timeout: Duration,
    ) -> Result<Option<ExitStatus>> {
        let mut child = Command::new("sh")
            .args(["-c", START, "sh", command])
            .current_dir(dir)
            .stdin(self.pipe()?.as_fd().try_clone_to_owned()?)
            .stdout(output)
            .stderr(errors)
            .process_group(0)
            .spawn()?;
        let status = wait(&mut child, timeout)?;
        if status.is_none() {
            if self.stop(&child).is_err() {
                child.kill()?;
            }
            child.wait()?;
        }
        self.stop(&child)?;
        Ok(status)
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.helper.wait();
    }
}
