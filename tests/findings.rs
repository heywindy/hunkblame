//! Reports that were misleading once, each kept from coming back.

mod common;

use common::{fails_with, hunkblame, workspace, RUN};
use serde_json::{json, Value};
use std::process::{Command, Output};

/// Puts lines that no edit touches between the lines of a script, so that
/// each changed line is an edit of its own.
fn spaced(lines: &[&str]) -> String {
    lines.join("\n#\n") + "\n"
}

/// The text report and the JSON report of two scripts, and the exit code.
fn both(old: &str, new: &str, run: &str) -> (String, Value, Option<i32>) {
    let dir = workspace(old, new);
    let (text, json) = (
        hunkblame(dir.path(), run, &[]),
        hunkblame(dir.path(), run, &["--json"]),
    );
    let code = text.status.code();
    assert_eq!(code, json.status.code());
    (
        stdout(text),
        serde_json::from_str(&stdout(json)).unwrap(),
        code,
    )
}

/// What a run printed; it must not have ended in an error.
fn stdout(out: Output) -> String {
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.code() < Some(2), "stderr: {stderr}");
    String::from_utf8(out.stdout).unwrap()
}

/// The lines of a report that name an edit's place, as `#1`.
fn edits_shown(text: &str) -> Vec<&str> {
    let lines = text.lines().filter(|line| line.starts_with("  #"));
    let mut shown: Vec<&str> = lines.filter_map(|l| l.split_whitespace().next()).collect();
    shown.sort_unstable();
    shown.dedup();
    shown
}

#[test]
fn any_two_of_three_edits() {
    let old = spaced(&["a=0", "b=0", "c=0", "echo id,v; echo 1,$((a+b+c >= 2))"]);
    let new = old.replace("=0\n", "=1\n");
    let (text, json, _) = both(&old, &new, "sh {file}");
    assert!(
        text.contains("\nmixed: no edit is enough alone, and none is needed (1 key)\n"),
        "{text}"
    );
    assert_eq!(json["changes"][0]["cause"], "mixed");
    assert_eq!(json["changes"][0]["enough"], json!([]));
    assert_eq!(json["changes"][0]["needed"], json!([]));
    assert_eq!(json["no_effect"], json!([1, 2, 3]));
}

#[test]
fn a_random_cell_is_announced_before_anything_else() {
    let old = spaced(&["v=5", "echo id,v; echo 1,$RANDOM; echo 2,$v"]);
    let (text, json, code) = both(&old, &old.replace("v=5", "v=6"), "bash {file}");
    let second = text.lines().nth(1).unwrap();
    assert!(
        second.starts_with("ignored columns, ") && second.ends_with(": v"),
        "{text}"
    );
    assert_eq!(json["unstable_columns"], json!(["v"]));
    assert_eq!(code, Some(0));
}

#[test]
fn an_edit_that_adds_a_random_column_has_an_effect() {
    let old = spaced(&["echo id,v; echo 1,2"]);
    let new = "echo id,v,r; echo 1,2,$RANDOM\n";
    let (text, json, code) = both(&old, new, "bash {file}");
    assert_eq!(json["no_effect"], json!([]));
    assert_eq!(json["unstable_columns"], json!(["r"]));
    assert_eq!(json["columns"][0]["hunks"], json!([1]));
    assert!(text.contains("\n  column r  added\n"), "{text}");
    assert_eq!(code, Some(1));
}

/// The third edit needs the second one, which needs nothing; the first and the
/// fourth have nothing to do with them.
#[test]
fn unrelated_edits_stay_apart() {
    let old = spaced(&[
        "a=1",
        "true",
        "v=8",
        "w=1",
        "echo id,a,v,w; echo 1,$a,$v,$w",
    ]);
    let new = spaced(&[
        "a=2",
        "m=2",
        "v=$((8 * ${m?}))",
        "w=2",
        "echo id,a,v,w; echo 1,$a,$v,$w",
    ]);
    let (text, json, _) = both(&old, &new, "sh {file}");
    assert_eq!(json["groups"], json!([[1], [2, 3], [4]]));
    let reason = text.lines().find(|line| line.starts_with("  only #3: "));
    assert!(reason.is_some_and(|line| line.contains("m: ")), "{text}");
}

#[test]
fn an_overridden_edit_is_listed() {
    let old = spaced(&["x=10", "y=$x", "echo id,v; echo 1,$y"]);
    let new = old.replace("=10", "=20").replace("=$x", "=30");
    let (text, json, _) = both(&old, &new, "sh {file}");
    assert_eq!(json["overridden"], json!([1]));
    assert!(text.contains("\noverridden: "), "{text}");
    assert_eq!(edits_shown(&text), ["#1", "#2"]);
}

#[test]
fn a_renamed_column_has_a_cause() {
    let old = spaced(&["h=a", "v=1", "echo id,$h; echo 1,$v"]);
    let new = old.replace("=a", "=b").replace("=1", "=2");
    let (text, json, code) = both(&old, &new, "sh {file}");
    let column = |name: &str, kind: &str| json!({"column": name, "kind": kind, "cause": "one", "hunks": [1]});
    assert_eq!(
        json["columns"],
        json!([column("a", "removed"), column("b", "added")])
    );
    assert_eq!(json["only_old_columns"], json!(["a"]));
    assert_eq!(json["only_new_columns"], json!(["b"]));
    assert!(
        text.starts_with("2 changes, 2 edits, 6 runs\n\nbecause of #1 (2 columns)\n"),
        "{text}"
    );
    assert_eq!(edits_shown(&text), ["#1", "#2"]);
    assert_eq!(code, Some(1));
}

#[test]
fn a_trial_run_that_fails_is_reported() {
    let old = spaced(&["a=1", "b=1", "c=1", "echo id,a,b,c; echo 1,$a,$b,$c"]);
    let run = "echo >> k; [ $(wc -l < k) -ne 8 ] || { echo 'server gone' >&2; exit 5; }; sh {file}";
    let dir = workspace(&old, &old.replace("=1\n", "=2\n"));
    let text = stdout(hunkblame(dir.path(), run, &[]));
    assert!(
        text.contains("\ntrial runs that failed\n  without #"),
        "{text}"
    );
    assert!(text.contains(": server gone\n"), "{text}");
}

#[test]
fn a_blank_line_is_a_row_of_a_one_column_output() {
    let dir = workspace("echo id; echo paid\n", "echo id; echo paid; echo\n");
    let text = stdout(hunkblame(dir.path(), "sh {file}", &[]));
    assert!(text.contains("\n  id=\"\"  added (1 row)\n"), "{text}");
}

#[test]
fn a_quote_that_is_never_closed_is_an_error() {
    let old = "id,v\n1,a\n2,b\n3,c\n";
    let dir = workspace(old, &old.replace("2,b", "2,\"b"));
    fails_with(
        &hunkblame(dir.path(), "cat {file}", &[]),
        "a quote is never closed",
    );
}

#[test]
fn only_the_rows_that_differ_are_shown() {
    let old = "id,v\n1,1\n1,2\n1,3\n1,4\n1,5\n1,7\n";
    let (text, json, _) = both(old, &old.replace("1,7", "1,9"), "cat {file}");
    assert!(text.ends_with("\n  id=1  v: (7) -> (9)\n"), "{text}");
    assert_eq!(json["changes"][0]["old"].as_array().unwrap().len(), 6);
}

#[test]
fn other_line_ends_do_not_hide_the_edit() {
    let old = "id,v\n1,a\n2,b\n3,c\n";
    let new = old.replace("2,b", "2,x").replace('\n', "\r\n");
    let (text, json, _) = both(old, &new, "cat {file}");
    assert_eq!(json["hunks"].as_array().unwrap().len(), 1);
    assert!(text.contains("\n    - 2,b\n    + 2,x\n"), "{text}");
}

#[test]
fn random_keys_are_not_called_masked() {
    let old = spaced(&[
        "true a",
        "echo id; for i in 1 2 3; do echo $RANDOM; done",
        "true b",
    ]);
    let new = old.replace("true", "true x");
    let (text, json, _) = both(&old, &new, "bash {file}");
    assert_eq!(json["masked"], json!([]));
    assert_eq!(json["changes"], json!([]));
    assert_eq!(edits_shown(&text), ["#1", "#2"]);
}

#[test]
fn control_characters_cannot_forge_a_line() {
    let old = "\"id\nbecause of #8 (1 key)\",\"v\nbecause of #9 (1 key)\"\n\"x\nno effect\",1\n";
    let dir = workspace(old, &old.replace(",1\n", ",2\n"));
    let out = Command::new(env!("CARGO_BIN_EXE_hunkblame"))
        .args(["old.sql", "new.sql", "--run", "cat {file}"])
        .args(["--key", "id\nbecause of #8 (1 key)"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let text = stdout(out);
    let headings = text.lines().filter(|line| line.starts_with("because"));
    assert_eq!(headings.count(), 1, "{text}");
    assert!(!text.contains("\nno effect"), "{text}");
}

#[test]
fn a_quoted_placeholder_works_with_any_path() {
    let dir = workspace("id,v\n1,a\n", "id,v\n1,b\n");
    let odd = dir.path().join("it's a $dir");
    std::fs::create_dir(&odd).unwrap();
    for run in ["cat {file}", "cat \"{file}\"", "cat '{file}'"] {
        let out = Command::new(env!("CARGO_BIN_EXE_hunkblame"))
            .args(["old.sql", "new.sql", "--key", "id", "--run", run])
            .current_dir(dir.path())
            .env("TMPDIR", &odd)
            .output()
            .unwrap();
        assert!(stdout(out).ends_with("\n  id=1  v: a -> b\n"), "{run}");
    }
}

#[test]
fn key_columns_may_have_a_space_after_the_comma() {
    let old = "select id, status, amount from orders where id = 1;\n";
    let dir = workspace(old, &old.replace("amount", "amount + 1 as amount"));
    let out = Command::new(env!("CARGO_BIN_EXE_hunkblame"))
        .args(["old.sql", "new.sql", "--key", "id, status", "--run", RUN])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let text = stdout(out);
    assert!(
        text.ends_with("\n  id=1, status=paid  amount: 100 -> 101\n"),
        "{text}"
    );
}

/// Two pairs of edits that only run together. Finding the pairs takes a few
/// trial runs, which a low limit forbids.
#[test]
fn the_run_limit_is_kept_and_reported() {
    let old = spaced(&[
        "a=1",
        "b=1",
        "v=${a?}",
        "w=${b?}",
        "echo id,v,w; echo 1,$v,$w",
    ]);
    let new = spaced(&[
        "c=2",
        "d=2",
        "v=${c?}",
        "w=${d?}",
        "echo id,v,w; echo 1,$v,$w",
    ]);
    let dir = workspace(&old, &new);
    let with = |limit: &str| hunkblame(dir.path(), "sh {file}", &["--json", "--max-runs", limit]);
    fails_with(
        &with("11"),
        "4 edits need at least 12 runs, but --max-runs is 11",
    );
    for limit in 12..=20 {
        let out = stdout(with(&limit.to_string()));
        let json: Value = serde_json::from_str(&out).unwrap();
        assert!(json["runs"].as_u64().unwrap() <= limit, "{limit}: {out}");
        assert_eq!(json["capped"], json!(limit < 15), "{limit}: {out}");
        if limit >= 15 {
            assert_eq!(json["groups"], json!([[1, 3], [2, 4]]), "{limit}");
            assert_eq!(json["runs"], json!(12), "{limit}");
        }
    }
    let text = stdout(hunkblame(dir.path(), "sh {file}", &["--max-runs", "12"]));
    let second = text.lines().nth(1).unwrap();
    assert!(second.starts_with("run limit reached: "), "{text}");
}
