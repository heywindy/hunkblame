//! Nothing is left behind, however hunkblame ends: no command, no child of a
//! command, no helper process and no temporary directory.

mod common;

use common::{fails_with, workspace, RUN};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const OLD: &str = "select id, amount\nfrom orders\nwhere amount > 0;\n";
const NEW: &str = "select id, amount * 2 as amount\nfrom orders\nwhere amount > 50;\n";

/// A command that starts two children, notes the three process ids and hangs.
const HANG: &str = "for i in 1 2; do sh -c 'echo $$ >> pids; exec sleep 300' & done
    echo $$ >> pids; wait; cat {file}";

/// A workspace, with an empty `TMPDIR` whose path needs quoting.
struct Place {
    dir: TempDir,
    tmp: PathBuf,
}

impl Place {
    fn new() -> Place {
        let dir = workspace(OLD, NEW);
        let tmp = dir.path().join("it's a \"tmp\" $dir");
        std::fs::create_dir(&tmp).unwrap();
        Place { dir, tmp }
    }

    /// The call of hunkblame with this command, as the leader of a process group.
    fn command(&self, run: &str, extra: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_hunkblame"));
        command
            .args(["old.sql", "new.sql", "--key", "id", "--run", run])
            .args(extra)
            .current_dir(self.dir.path())
            .env("TMPDIR", &self.tmp)
            .stdin(Stdio::null())
            .process_group(0);
        command
    }

    /// The process ids that the commands have noted so far.
    fn pids(&self) -> Vec<String> {
        let pids = std::fs::read_to_string(self.dir.path().join("pids")).unwrap_or_default();
        pids.lines().map(str::to_owned).collect()
    }

    /// Whether any of the noted processes is alive.
    fn alive(&self) -> bool {
        let ps = Command::new("ps")
            .args(["-o", "stat=", "-p", &self.pids().join(",")])
            .output()
            .unwrap();
        let states = String::from_utf8(ps.stdout).unwrap();
        states.lines().any(|state| !state.trim().starts_with('Z'))
    }

    /// How many helper processes work for this `TMPDIR`.
    fn helpers(&self) -> usize {
        let ps = Command::new("ps")
            .args(["-axww", "-o", "command="])
            .output()
            .unwrap();
        let ps = String::from_utf8_lossy(&ps.stdout);
        let tmp = self.tmp.to_str().unwrap();
        let ours = |line: &&str| line.contains("hunkblame-helper") && line.contains(tmp);
        ps.lines().filter(ours).count()
    }

    /// How many entries `TMPDIR` has.
    fn entries(&self) -> usize {
        std::fs::read_dir(&self.tmp).unwrap().count()
    }
}

/// Waits until `done` returns true, for at most 20 seconds.
fn eventually(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(20), "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Sends a signal to a process, or to its group.
fn send(signal: &str, child: &Child, group: bool) {
    let target = format!("{}{}", if group { "-" } else { "" }, child.id());
    let kill = Command::new("kill")
        .args(["-s", signal, "--", &target])
        .status();
    assert!(kill.unwrap().success());
}

/// Ends hunkblame with a signal while the old and the new version hang.
fn ended_by(signal: &str, number: i32, group: bool) {
    let place = Place::new();
    let mut child = place.command(HANG, &["--jobs", "2"]).spawn().unwrap();
    eventually("both runs started", || place.pids().len() == 6);
    assert!(place.alive());
    assert_eq!((place.helpers(), place.entries()), (1, 1));
    send(signal, &child, group);
    assert_eq!(child.wait().unwrap().signal(), Some(number));
    eventually("the commands are gone", || !place.alive());
    eventually("the directory is gone", || place.entries() == 0);
    eventually("the helper is gone", || place.helpers() == 0);
}

#[test]
fn ctrl_c_cleans_up() {
    ended_by("INT", 2, true);
}

#[test]
fn a_closed_terminal_cleans_up() {
    ended_by("HUP", 1, true);
}

#[test]
fn sigterm_cleans_up() {
    ended_by("TERM", 15, false);
}

#[test]
fn sigkill_cleans_up() {
    ended_by("KILL", 9, false);
}

#[test]
fn a_normal_run_leaves_nothing() {
    let place = Place::new();
    let run = format!("sleep 300 & echo $! >> pids; {RUN}");
    let out = place.command(&run, &["--jobs", "4"]).output().unwrap();
    assert_eq!((place.helpers(), place.entries()), (0, 0));
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(place.pids().len(), 6);
    eventually("what the commands left is gone", || !place.alive());
}

#[test]
fn what_a_command_leaves_is_stopped_before_the_end() {
    let place = Place::new();
    let run = format!(
        "n=0
        while [ -e left ] && kill -0 $(cat left) 2>/dev/null; do
          n=$((n + 1))
          [ $n -lt 100 ] || exit 1
          sleep 0.1
        done
        sleep 300 & echo $! > left
        {RUN}"
    );
    let out = place.command(&run, &[]).output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
}

#[test]
fn a_broken_version_leaves_nothing() {
    let place = Place::new();
    let out = place.command("cat {file} >&2; exit 3", &[]).output();
    let out = out.unwrap();
    assert_eq!((place.helpers(), place.entries()), (0, 0));
    fails_with(&out, "exit status: 3");
}

#[test]
fn a_timeout_stops_several_jobs() {
    let place = Place::new();
    let extra = ["--jobs", "2", "--timeout", "1"];
    let out = place.command(HANG, &extra).output().unwrap();
    assert_eq!((place.helpers(), place.entries()), (0, 0));
    fails_with(&out, "the old version does not run: no result after 1 s");
    assert_eq!(place.pids().len(), 6);
    eventually("the commands are gone", || !place.alive());
}
