//! Helpers shared by the tests: a small shop database and calls to the binary.
#![allow(dead_code)]

use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use tempfile::TempDir;

pub const SEED: &str = "
create table orders(id integer primary key, customer text, status text, amount integer, country text);
insert into orders values (1,'an','paid',100,'VN'),(2,'binh','paid',0,'VN'),(3,'chi','settled',50,'JP'),(4,'dung','refunded',70,'JP'),(5,'em','settled',0,'VN'),(6,'giang','paid',30,'TEST');
create table tags(order_id integer, tag text);
insert into tags values (1,'gift'),(1,'rush'),(3,'gift');
";
pub const RUN: &str = "/usr/bin/sqlite3 -csv -header shop.db < {file}";

/// Creates a directory holding `shop.db` and the two versions of the query.
pub fn workspace(old: &str, new: &str) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let status = Command::new("/usr/bin/sqlite3")
        .arg("shop.db")
        .arg(SEED)
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::write(dir.path().join("old.sql"), old).unwrap();
    std::fs::write(dir.path().join("new.sql"), new).unwrap();
    dir
}

/// Runs the binary in `dir` with the given `--run` command and extra arguments.
pub fn hunkblame(dir: &Path, run: &str, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hunkblame"))
        .args(["old.sql", "new.sql", "--key", "id", "--run", run])
        .args(extra)
        .current_dir(dir)
        .output()
        .unwrap()
}

/// Runs a case expected to exit 1 and returns its JSON report.
pub fn report(old: &str, new: &str) -> Value {
    let dir = workspace(old, new);
    let out = hunkblame(dir.path(), RUN, &["--json"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "stderr: {stderr}");
    serde_json::from_slice(&out.stdout).unwrap()
}

/// Checks the exit code and that stderr holds `message`.
pub fn fails_with(out: &Output, message: &str) {
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "stderr: {stderr}");
    assert!(stderr.contains(message), "stderr: {stderr}");
}
