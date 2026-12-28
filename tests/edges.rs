//! Awkward files, paths, commands and outputs.

mod common;

use common::{fails_with, hunkblame, workspace, RUN};
use serde_json::{json, Value};
use std::process::{Command, Output};

const OLD: &str = "select id, amount\nfrom orders\nwhere amount > 0\norder by id;\n";
const NEW: &str = "select id, amount\nfrom orders\nwhere amount > 50\norder by id;\n";

/// The JSON report of a run that is expected to find changes.
fn changed(out: &Output) -> Value {
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "stderr: {stderr}");
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn windows_line_ends() {
    let dir = workspace(&OLD.replace('\n', "\r\n"), &NEW.replace('\n', "\r\n"));
    let r = changed(&hunkblame(dir.path(), RUN, &["--json"]));
    assert_eq!(r["hunks"].as_array().unwrap().len(), 1);
    assert_eq!(r["changes"].as_array().unwrap().len(), 2);
    let text = String::from_utf8(hunkblame(dir.path(), RUN, &[]).stdout).unwrap();
    assert!(text.contains("    - where amount > 0\n"), "{text}");
}

#[test]
fn only_the_line_ends_differ() {
    let dir = workspace("select 1 as id;\n", "select 1 as id;\r\n");
    let out = hunkblame(dir.path(), RUN, &[]);
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.starts_with("0 changes, 0 edits, 0 runs\n"), "{text}");
}

#[test]
fn no_newline_at_the_end() {
    let dir = workspace(OLD.trim_end(), NEW.trim_end());
    let run = "tail -c 1 {file} | grep -q ';' && /usr/bin/sqlite3 -csv -header shop.db < {file}";
    let r = changed(&hunkblame(dir.path(), run, &["--json"]));
    assert_eq!(r["changes"][0]["cause"], "one");
}

#[test]
fn a_newline_added_at_the_end_is_no_edit() {
    let dir = workspace(OLD.trim_end(), OLD);
    let out = hunkblame(dir.path(), RUN, &["--json"]);
    assert_eq!(out.status.code(), Some(0));
}

#[test]
fn paths_with_spaces_and_quotes() {
    let dir = workspace(OLD, NEW);
    let odd = dir.path().join("it's a \"test\" $dir");
    std::fs::create_dir(&odd).unwrap();
    std::fs::rename(dir.path().join("old.sql"), odd.join("be'fore.sql")).unwrap();
    std::fs::rename(dir.path().join("new.sql"), odd.join("af ter's.sql")).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_hunkblame"))
        .args([odd.join("be'fore.sql"), odd.join("af ter's.sql")])
        .args(["--key", "id", "--json", "--run", RUN])
        .current_dir(dir.path())
        .env("TMPDIR", &odd)
        .output()
        .unwrap();
    assert_eq!(changed(&out)["changes"].as_array().unwrap().len(), 2);
}

#[test]
fn japanese_key_with_a_comma() {
    let old = "select '東京, 港区' as \"場所\", 1 as n;\n";
    let dir = workspace(old, &old.replace("1 as", "2 as"));
    let out = Command::new(env!("CARGO_BIN_EXE_hunkblame"))
        .args([
            "old.sql", "new.sql", "--key", "場所", "--json", "--run", RUN,
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let r = changed(&out);
    assert_eq!(r["changes"][0]["key"], json!({"場所": "東京, 港区"}));
    assert_eq!(r["changes"][0]["new"], "2");
}

#[test]
fn warnings_on_stderr_are_not_an_error() {
    let dir = workspace(OLD, NEW);
    let run = format!("echo 'warning: old config' >&2; {RUN}");
    let r = changed(&hunkblame(dir.path(), &run, &["--json"]));
    assert_eq!(r["changes"].as_array().unwrap().len(), 2);
}

#[test]
fn a_column_that_follows_a_slow_clock_is_unstable() {
    let old = OLD.replace("amount\n", "amount, CLOCK as loaded_at\n");
    let dir = workspace(&old, &old.replace("> 0", "> 50"));
    let run = "n=$(cat n 2>/dev/null || echo 0); echo $((n + 1)) > n
        sed \"s/CLOCK/$((n / 3))/\" {file} | /usr/bin/sqlite3 -csv -header shop.db";
    let r = changed(&hunkblame(dir.path(), run, &["--json"]));
    assert_eq!(r["unstable_columns"], json!(["loaded_at"]));
    assert_eq!(r["changes"].as_array().unwrap().len(), 2);
    assert_eq!(r["changes"][0]["kind"], "removed");
}

#[test]
fn slow_command_and_its_children_are_stopped() {
    let dir = workspace(OLD, NEW);
    let start = std::time::Instant::now();
    let run = "cat {file} >/dev/null; (sleep 3; touch survived) & sleep 30";
    let out = hunkblame(dir.path(), run, &["--timeout", "1"]);
    fails_with(&out, "no result after 1 s");
    assert!(start.elapsed().as_secs() < 10);
    std::thread::sleep(std::time::Duration::from_secs(4));
    assert!(!dir.path().join("survived").exists());
}

#[test]
fn long_cells_show_where_they_differ() {
    let old = format!(
        "select 1 as id, '{}x{}' as t;\n",
        "a".repeat(200),
        "b".repeat(200)
    );
    let dir = workspace(&old, &old.replace("ax", "ay"));
    let text = String::from_utf8(hunkblame(dir.path(), RUN, &[]).stdout).unwrap();
    let line = text
        .lines()
        .find(|line| line.starts_with("  id=1"))
        .unwrap();
    assert!(line.contains("aaxbb") && line.contains("aaybb"), "{line}");
    assert!(line.len() < 200, "{line}");
}
