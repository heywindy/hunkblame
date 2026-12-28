//! Nothing is left behind, however hunkblame ends: no command, no child of a
//! command, no helper process and no temporary directory.

mod common;

use common::{fails_with, workspace, RUN};
use std::io::Write;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const PROGRAM: &str = env!("CARGO_BIN_EXE_hunkblame");
const OLD: &str = "select id, amount\nfrom orders\nwhere amount > 0;\n";
const NEW: &str = "select id, amount * 2 as amount\nfrom orders\nwhere amount > 50;\n";

/// A command that starts two children, notes the three process ids and hangs.
const HANG: &str = "for i in 1 2; do sh -c 'echo $$ >> pids; exec sleep 300' & done
    echo $$ >> pids; wait; cat {file}";

/// A command that hangs, and ends in its own way when it is interrupted, as a
/// database client does to cancel its query.
const CAREFUL: &str = "trap 'echo cancelled >> cancelled; exit 1' INT
    for i in 1 2; do sleep 300 & echo $! >> pids; done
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

    /// A program that will run here, as the leader of a process group.
    fn program(&self, name: &str) -> Command {
        let mut program = Command::new(name);
        program.current_dir(self.dir.path()).process_group(0);
        program.env("TMPDIR", &self.tmp).stdin(Stdio::null());
        program
    }

    /// The call of hunkblame with this command.
    fn hunkblame(&self, run: &str, extra: &[&str]) -> Command {
        let mut program = self.program(PROGRAM);
        program.args(["old.sql", "new.sql", "--key", "id", "--run", run]);
        program.args(extra);
        program
    }

    /// Calls hunkblame, which must have cleaned up when it ends.
    fn finish(&self, run: &str, extra: &[&str]) -> Output {
        let out = self.hunkblame(run, extra).output().unwrap();
        assert_eq!((self.helpers().len(), self.entries()), (0, 0));
        out
    }

    /// The lines of a file that the commands write, if there is one.
    fn lines(&self, name: &str) -> Vec<String> {
        let text = std::fs::read_to_string(self.dir.path().join(name)).unwrap_or_default();
        text.lines().map(str::to_owned).collect()
    }

    /// Whether any process is alive that the commands noted in `pids`.
    fn alive(&self) -> bool {
        let pids = self.lines("pids").join(",");
        let ps = Command::new("ps")
            .args(["-o", "stat=", "-p", &pids])
            .output();
        let states = String::from_utf8(ps.unwrap().stdout).unwrap();
        states.lines().any(|state| !state.trim().starts_with('Z'))
    }

    /// The ids of the processes whose command line has this word and `TMPDIR`.
    fn processes(&self, word: &str) -> Vec<String> {
        let ps = Command::new("ps")
            .args(["-axww", "-o", "pid=,command="])
            .output();
        let ps = String::from_utf8_lossy(&ps.unwrap().stdout).into_owned();
        let tmp = self.tmp.to_str().unwrap();
        let ours = |line: &&str| line.contains(word) && line.contains(tmp);
        let ids = ps
            .lines()
            .filter(ours)
            .filter_map(|l| l.split_whitespace().next());
        ids.map(str::to_owned).collect()
    }

    /// The ids of the helper processes that work here.
    fn helpers(&self) -> Vec<String> {
        self.processes("hunkblame-helper")
    }

    /// How many entries `TMPDIR` has.
    fn entries(&self) -> usize {
        std::fs::read_dir(&self.tmp).unwrap().count()
    }

    /// Waits until the old and the new version hang, side by side.
    fn hangs(&self) {
        eventually("both runs hang", || self.lines("pids").len() == 6);
        assert!(self.alive());
        assert_eq!((self.helpers().len(), self.entries()), (1, 1));
    }

    /// Waits until nothing is left.
    fn is_cleaned_up(&self) {
        eventually("the commands are gone", || !self.alive());
        eventually("the directory is gone", || self.entries() == 0);
        eventually("the helper is gone", || self.helpers().is_empty());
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

/// Sends a signal to a process, or to a group if there is a minus sign.
fn send(signal: &str, target: &str) {
    let kill = Command::new("kill")
        .args(["-s", signal, "--", target])
        .status();
    assert!(kill.unwrap().success());
}

/// Whether an interrupt can end a program. It cannot when a script runs the
/// tests in the background: such programs ignore it, and so do all they start.
fn interrupts_arrive() -> bool {
    let out = Command::new("sh")
        .args(["-c", "kill -INT $$; echo ignored"])
        .output();
    out.unwrap().stdout.is_empty()
}

/// Ends hunkblame, or its whole group, with a signal while two runs hang.
fn ended_by(signal: &str, number: i32, group: bool, run: &str) -> Place {
    let place = Place::new();
    let mut child = place.hunkblame(run, &["--jobs", "2"]).spawn().unwrap();
    place.hangs();
    send(
        signal,
        &format!("{}{}", if group { "-" } else { "" }, child.id()),
    );
    assert_eq!(child.wait().unwrap().signal(), Some(number));
    place.is_cleaned_up();
    place
}

#[test]
fn interrupt_of_the_whole_group() {
    if interrupts_arrive() {
        ended_by("INT", 2, true, HANG);
    }
}

#[test]
fn hangup_of_the_whole_group() {
    ended_by("HUP", 1, true, HANG);
}

#[test]
fn sigterm() {
    ended_by("TERM", 15, false, HANG);
}

#[test]
fn sigkill() {
    ended_by("KILL", 9, false, HANG);
}

#[test]
fn sigkill_in_the_first_moments() {
    let place = Place::new();
    for step in 0..40 {
        let mut child = place
            .hunkblame("sleep 300; cat {file}", &[])
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_micros(300 * step));
        child.kill().unwrap();
        child.wait().unwrap();
    }
    eventually("the processes are gone", || place.processes("").is_empty());
    assert_eq!(place.entries(), 0);
}

#[test]
fn ctrl_c_typed_in_a_terminal() {
    if !interrupts_arrive() {
        return;
    }
    let place = Place::new();
    let call = "old.sql new.sql --key id --jobs 2 --run \"$(cat run)\"";
    std::fs::write(place.dir.path().join("run"), HANG).unwrap();
    std::fs::write(
        place.dir.path().join("go"),
        format!("exec '{PROGRAM}' {call}\n"),
    )
    .unwrap();
    let args: &[&str] = match std::env::consts::OS {
        "linux" => &["-qc", "sh go", "/dev/null"],
        _ => &["-q", "/dev/null", "sh", "go"],
    };
    let mut terminal = place.program("script");
    terminal
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null());
    let mut terminal = terminal.spawn().unwrap();
    place.hangs();
    terminal.stdin.as_mut().unwrap().write_all(b"\x03").unwrap();
    place.is_cleaned_up();
    terminal.wait().unwrap();
}

#[test]
fn a_signal_to_the_helper_as_well() {
    let place = Place::new();
    let mut child = place.hunkblame(HANG, &["--jobs", "2"]).spawn().unwrap();
    place.hangs();
    for signal in ["INT", "HUP", "QUIT", "TERM"] {
        send(signal, &place.helpers()[0]);
    }
    send("TERM", &child.id().to_string());
    child.wait().unwrap();
    place.is_cleaned_up();
}

#[test]
fn commands_that_ignore_signals() {
    let run = format!("trap '' HUP INT QUIT TERM; {HANG}");
    ended_by("TERM", 15, false, &run);
}

#[test]
fn commands_can_cancel_a_query() {
    if !interrupts_arrive() {
        return;
    }
    for signal in [("TERM", 15), ("KILL", 9)] {
        let place = ended_by(signal.0, signal.1, false, CAREFUL);
        assert_eq!(place.lines("cancelled").len(), 2);
    }
    let place = Place::new();
    let out = place.finish(CAREFUL, &["--jobs", "2", "--timeout", "1"]);
    fails_with(
        &out,
        "the old version failed: no result after 1 s; --timeout",
    );
    assert_eq!(place.lines("cancelled").len(), 2);
}

#[test]
fn a_timeout_stops_several_jobs() {
    let place = Place::new();
    let out = place.finish(HANG, &["--jobs", "2", "--timeout", "1"]);
    fails_with(
        &out,
        "the old version failed: no result after 1 s; --timeout",
    );
    assert_eq!(place.lines("pids").len(), 6);
    eventually("the commands are gone", || !place.alive());
}

#[test]
fn background_processes_do_not_outlive_a_run() {
    let place = Place::new();
    let run = format!("sleep 300 & echo $! >> pids; {RUN}");
    let out = place.finish(&run, &["--jobs", "4"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(place.lines("pids").len(), 6);
    eventually("the processes are gone", || !place.alive());
}

#[test]
fn background_processes_end_before_the_next_run_needs_them_gone() {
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
    let out = place.finish(&run, &[]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
}

#[test]
fn a_broken_version_leaves_nothing() {
    let out = Place::new().finish("cat {file} >&2; exit 3", &[]);
    fails_with(&out, "exit status: 3");
}

#[test]
fn a_lost_helper_is_an_error() {
    let place = Place::new();
    let run = "echo $$ >> pids; exec sleep 300 < {file}";
    let mut child = place.hunkblame(run, &["--jobs", "2", "--timeout", "2"]);
    let child = child.stderr(Stdio::piped()).spawn().unwrap();
    eventually("both runs hang", || place.lines("pids").len() == 2);
    send("KILL", &place.helpers()[0]);
    let out = child.wait_with_output().unwrap();
    fails_with(&out, "hunkblame: cannot run the command with ");
    fails_with(&out, "the helper process is gone");
    assert!(!place.alive());
    assert_eq!(place.entries(), 0);
}
