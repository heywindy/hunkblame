//! The temporary directory, and what stops commands and removes the directory
//! when this process ends, even if it is killed.
//!
//! Every command has its own process group, so a signal that ends this process
//! does not reach it. A small `sh` process, the helper, therefore keeps a list
//! of the groups that run. It reads the changes to that list from a pipe. Only
//! this process holds the write end, and each new command until it has put
//! itself on the list, so there is no moment in which a command runs unlisted.
//! When this process is gone, the helper reaches the end of the pipe, stops the
//! groups on the list and removes the directory.
//!
//! A program that moves to a process group of its own is out of reach.

use std::fs::File;
use std::io::{Error, Result, Write};
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// The helper. Its argument is the directory to remove.
///
/// Every line it reads has a word and the number of a group. `run` puts the
/// group on the list. `stop` interrupts it, as Ctrl-C would, so that a database
/// client can cancel its query, and kills what is still there a second later.
/// `end` says that the command has ended: what it left is killed at once and
/// the group leaves the list. That is long before the system has gone through
/// all other numbers and gives this one to a new process.
///
/// `send` repeats a signal until the groups are gone, because a process that is
/// being forked at that moment can be missed. If nothing is left, as after most
/// runs, it starts no process. The helper ignores the signals that a terminal
/// or `pkill` may send to it. A killed process may still finish a write, so
/// removing the directory is tried again too.
const HELPER: &str = r#"
trap '' HUP INT QUIT TERM
list=
send() {
  name=$1
  shift
  for pause in 0.01 0.02 0.05 0.1 0.2 0.2 0.2 0.2; do
    left=
    for g; do kill "-$name" "-$g" && left=1; done
    [ "$left" ] || return
    sleep $pause
  done
}
finish() {
  for g; do kill -INT "-$g"; done
  send 0 "$@"
  send 9 "$@"
}
while read -r word group; do
  case $word in
    run) list="$list $group" ;;
    stop) finish "$group" ;;
    end)
      send 9 "$group"
      others=
      for g in $list; do [ "$g" = "$group" ] || others="$others $g"; done
      list=$others ;;
  esac
done
finish $list
for pause in 0.1 0.1 0.2 0.2 0.5; do
  [ -e "$1" ] || break
  rm -rf -- "$1" || sleep $pause
done
"#;

/// What a new process does: it puts itself on the list through its standard
/// input, then closes that and becomes the command.
const START: &str = r#"echo "run $$" >&0; exec sh -c "$1" </dev/null"#;

/// A temporary directory and its helper. Dropping this removes the directory
/// and waits until the helper has stopped what still runs.
pub struct Guard {
    helper: Child,
    pub dir: PathBuf,
}

/// Waits for `child`. Returns `None` if it still runs after `timeout`.
fn wait(child: &mut Child, timeout: Duration) -> Result<Option<ExitStatus>> {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        let waited = start.elapsed();
        if waited >= timeout {
            return Ok(None);
        }
        let pause = waited / 20;
        std::thread::sleep(pause.clamp(Duration::from_micros(100), Duration::from_millis(50)));
    }
}

impl Guard {
    /// Creates a directory with a new name.
    pub fn new() -> Result<Guard> {
        let mut names = tempfile::Builder::new();
        names.prefix("hunkblame-").disable_cleanup(true);
        Ok(names.make(Guard::start)?.into_parts().0)
    }

    /// Starts the helper and then creates `dir`, which is therefore never there
    /// without the helper. The helper has its own process group, so that Ctrl-C
    /// misses it. If `dir` exists already, it belongs to somebody else and the
    /// helper must not remove it.
    fn start(dir: &Path) -> Result<Guard> {
        let mut helper = Command::new("sh")
            .args(["-c", HELPER, "hunkblame-helper"])
            .arg(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()?;
        if let Err(e) = std::fs::create_dir(dir) {
            helper.kill()?;
            helper.wait()?;
            return Err(Error::new(e.kind(), format!("{e} at path {dir:?}")));
        }
        let dir = dir.to_owned();
        Ok(Guard { helper, dir })
    }

    /// The write end of the pipe.
    fn pipe(&self) -> Result<&ChildStdin> {
        let pipe = self.helper.stdin.as_ref();
        pipe.ok_or_else(|| Error::other("the helper process is gone"))
    }

    /// Sends the helper a word about the group that `child` leads.
    fn tell(&self, word: &str, child: &Child) -> Result<()> {
        let line = format!("{word} {}\n", child.id());
        let gone = |e| Error::other(format!("the helper process is gone: {e}"));
        self.pipe()?.write_all(line.as_bytes()).map_err(gone)
    }

    /// Waits for `child`, stops it after `timeout` and clears its group.
    fn watch(&self, child: &mut Child, timeout: Duration) -> Result<Option<ExitStatus>> {
        let status = wait(child, timeout)?;
        if status.is_none() {
            self.tell("stop", child)?;
            child.wait()?;
        }
        self.tell("end", child)?;
        Ok(status)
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
        let status = self.watch(&mut child, timeout);
        if status.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        status
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
        let _ = self.helper.wait();
    }
}
