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

use std::ffi::OsStr;
use std::fs::{DirBuilder, File};
use std::io::{Error, Result, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

/// The helper. Its argument is the directory to remove.
///
/// Every line it reads has a word and the number of a group. `run` puts the
/// group on the list. `end` says that the command has ended: the group leaves
/// the list and what the command left is killed at once. That is long before
/// the system has gone through all other numbers and gives this one to a new
/// process.
///
/// `finish` stops groups that still work: it interrupts them, as Ctrl-C would,
/// so that a database client can cancel its query, and kills what is still
/// there a second later. With that word and the number of a group as arguments
/// the script does only this, for a run that takes too long.
///
/// `send` repeats a signal until the groups are gone, because a process that is
/// being forked at that moment can be missed. If nothing is left, as after most
/// runs, it starts no process. The helper ignores the signals that a terminal
/// or `pkill` may send to it. A killed process may still finish a write, so
/// removing the directory is tried again too.
const HELPER: &str = r#"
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
if [ "$1" = finish ]; then
  finish "$2"
  exit
fi
trap '' HUP INT QUIT TERM
list=
while read -r word group; do
  others=
  for g in $list; do [ "$g" = "$group" ] || others="$others $g"; done
  case $word in
    run) list="$others $group" ;;
    end) list=$others; send 9 "$group" ;;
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

/// A call of the helper script that reads and prints nothing.
fn script(args: &[&OsStr]) -> Command {
    let mut sh = Command::new("sh");
    sh.args(["-c", HELPER, "hunkblame-helper"]).args(args);
    sh.stdin(Stdio::null());
    sh.stdout(Stdio::null()).stderr(Stdio::null());
    sh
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
    /// helper must not remove it. Only this user can read `dir`, because it holds
    /// the output of every run.
    fn start(dir: &Path) -> Result<Guard> {
        let mut helper = script(&[dir.as_os_str()])
            .stdin(Stdio::piped())
            .process_group(0)
            .spawn()?;
        if let Err(e) = DirBuilder::new().mode(0o700).create(dir) {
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

    /// Waits for `child`, stops its whole group after `timeout`, and has the
    /// helper take the group off its list.
    fn watch(&self, child: &mut Child, timeout: Duration) -> Result<Option<ExitStatus>> {
        let group = child.id().to_string();
        let status = wait(child, timeout)?;
        if status.is_none() {
            let mut stop = script(&["finish".as_ref(), group.as_ref()]).spawn()?;
            child.wait()?;
            stop.wait()?;
        }
        let gone = |e| Error::other(format!("the helper process is gone: {e}"));
        let end = self.pipe()?.write_all(format!("end {group}\n").as_bytes());
        end.map_err(gone).map(|()| status)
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
