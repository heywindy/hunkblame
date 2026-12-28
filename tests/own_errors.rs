//! An error of our own, such as a full disk, says nothing about a version: it
//! ends the analysis, and is never taken for a version that does not run.

mod common;

use common::{fails_with, workspace, RUN};
use std::process::{Command, Output};
use tempfile::TempDir;

/// Four edits that have nothing to do with each other.
fn four_edits() -> TempDir {
    let script =
        |n: usize| format!("select {n} as a,\n  {n} as b,\n  {n} as c,\n  {n} as d,\n  1 as id;\n");
    workspace(&script(1), &script(2))
}

/// Runs a shell script in `dir` that calls hunkblame as `"$@"`. Checks that the
/// call failed with an error of our own, and returns how many runs it started.
fn ends_early(dir: &TempDir, script: &str, run: &str, jobs: &str) -> usize {
    let tmp = dir.path().join("tmp");
    std::fs::create_dir(&tmp).unwrap();
    let out: Output = Command::new("sh")
        .args(["-c", script, "sh", env!("CARGO_BIN_EXE_hunkblame")])
        .args(["old.sql", "new.sql", "--key", "id", "--jobs", jobs])
        .args(["--run", &format!("echo run >> log; {run}")])
        .current_dir(dir.path())
        .env("TMPDIR", &tmp)
        .output()
        .unwrap();
    fails_with(
        &out,
        "hunkblame: cannot run the command with temporary files in ",
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("does not run"), "{stderr}");
    assert_eq!(std::fs::read_dir(&tmp).unwrap().count(), 0);
    let log = std::fs::read_to_string(dir.path().join("log")).unwrap();
    log.lines().count()
}

#[test]
fn a_temporary_directory_that_disappears() {
    let run = format!("[ $(wc -l < log) -lt 3 ] || rm -rf \"$TMPDIR\"/hunkblame-*; {RUN}");
    assert_eq!(ends_early(&four_edits(), "\"$@\"", &run, "1"), 3);
    let runs = ends_early(&four_edits(), "\"$@\"", &run, "4");
    assert!((3..=6).contains(&runs), "{runs} runs");
}

/// A limit on the size of files stands in for a disk that is almost full. The
/// command itself works, because its output is small.
#[test]
fn no_room_for_the_output() {
    let limited = "trap '' XFSZ; ulimit -f 50; \"$@\"";
    assert_eq!(ends_early(&four_edits(), limited, RUN, "1"), 1);
}
