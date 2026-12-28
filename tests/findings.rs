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

#[test]
fn columns_named_after_the_time_are_not_blamed_on_an_edit() {
    let old = spaced(&[
        "true",
        "n=$(cat n 2>/dev/null || echo 1)",
        "echo $((n + 1)) > n",
        "echo id,v,c$n; echo 1,x,0",
    ]);
    let new = old.replacen("true", "true # hello", 1);
    let (text, json, code) = both(&old, &new, "sh {file}");
    assert_eq!(json["columns"], json!([]));
    assert_eq!(json["no_effect"], json!([1]));
    assert_eq!(json["unstable_columns"].as_array().unwrap().len(), 4);
    assert!(
        text.starts_with("0 changes, 1 edit, 4 runs\nignored columns, "),
        "{text}"
    );
    assert_eq!(code, Some(0));
}

#[test]
fn comments_have_no_effect_when_a_column_has_another_name_each_time() {
    let old = spaced(&[
        "n=$(cat n 2>/dev/null || echo 1)",
        "echo $((n + 1)) > n",
        "true",
        "echo id,v,c$n; echo 1,x,0",
        "true",
    ]);
    let new = old.replace("true", "true # hello");
    let (text, json, code) = both(&old, &new, "sh {file}");
    assert_eq!(json["no_effect"], json!([1, 2]));
    assert_eq!(json["overridden"], json!([]));
    let second = text.lines().nth(1).unwrap();
    assert!(
        second.ends_with("; and every column that neither version prints"),
        "{text}"
    );
    assert_eq!(code, Some(0));
}

/// Paths with the same start, and long texts under one key.
#[test]
fn long_keys_and_rows_stay_apart() {
    let dir = "d".repeat(80);
    let text = "t".repeat(80);
    let old =
        format!("echo id,v; echo {dir}/a,1; echo {dir}/b,1; echo 1,{text}x; echo 1,{text}y\n");
    let new =
        format!("echo id,v; echo {dir}/a,2; echo {dir}/b,2; echo 1,{text}y; echo 1,{text}z\n");
    let (text, _, _) = both(&old, &new, "sh {file}");
    let (start, end) = ("d".repeat(28), "d".repeat(26));
    let shared = "t".repeat(20);
    for line in [
        format!("  id={start}...{end}/a  v: 1 -> 2\n"),
        format!("  id={start}...{end}/b  v: 1 -> 2\n"),
        format!("  id=1  v: (...{shared}x) -> (...{shared}z)\n"),
    ] {
        assert!(text.contains(&line), "{line}\n{text}");
    }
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
fn quote_signs_in_a_plain_cell_do_not_hide_a_row() {
    let dir = workspace("id\na\"\"\n\nb\"\n", "id\na\"\"\n\n\nb\"\n");
    let text = stdout(hunkblame(dir.path(), "cat {file}", &[]));
    assert!(text.contains("\n  id=\"\"  1 row -> 2 rows\n"), "{text}");
    let old = "id,v\n1,5\"\"\n";
    let dir = workspace(old, &format!("{old}2,7\n"));
    let text = stdout(hunkblame(dir.path(), "cat {file}", &[]));
    assert!(text.contains("\n  id=2  added (1 row)\n"), "{text}");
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

/// A script that runs unless its edits, all of which are assignments, are on
/// in one of these combinations.
fn failing_for(count: usize, sets: &[&[usize]]) -> (String, String) {
    let names: Vec<String> = (1..=count).map(|i| format!("e{i}")).collect();
    let lines: Vec<String> = names.iter().map(|name| format!("{name}=0")).collect();
    let state = names
        .iter()
        .map(|name| format!("${name}"))
        .collect::<String>();
    let pattern = |set: &&[usize]| -> String {
        let on = |i: usize| if set.contains(&i) { '1' } else { '0' };
        (1..=count).map(on).collect()
    };
    let bad: Vec<String> = sets
        .iter()
        .map(pattern)
        .chain(["none".to_owned()])
        .collect();
    let check = format!(
        "case {state} in {}) echo bad >&2; exit 3;; esac",
        bad.join("|")
    );
    let rows = names.iter().map(|name| format!("echo {name},${name}"));
    let rows = rows.collect::<Vec<_>>().join("; ");
    let last = format!("{check}; echo run >> log; echo id,v; {rows}");
    let mut all: Vec<&str> = lines.iter().map(String::as_str).collect();
    all.push(&last);
    let old = spaced(&all);
    let new = old.replace("=0\n", "=1\n");
    (old, new)
}

/// Runs a script with a limit and checks what holds for every limit. Returns
/// the report.
fn limited(old: &str, new: &str, limit: usize) -> Value {
    let dir = workspace(old, new);
    let run = "echo >> count; sh {file}";
    let limit_text = limit.to_string();
    let out = hunkblame(dir.path(), run, &["--json", "--max-runs", &limit_text]);
    let json: Value = serde_json::from_str(&stdout(out)).unwrap();
    let count = std::fs::read_to_string(dir.path().join("count")).unwrap();
    assert_eq!(json["runs"], json!(count.lines().count()));
    assert!(count.lines().count() <= limit, "{limit}: {json}");
    json
}

/// Two pairs of edits that only run together, with every limit from the lowest
/// possible one: the pairs are found, or the report says that it stopped.
#[test]
fn the_run_limit_is_kept() {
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
    let out = hunkblame(dir.path(), "sh {file}", &["--max-runs", "11"]);
    fails_with(&out, "with 4 edits --max-runs must be at least 12");
    for limit in 12..=18 {
        let json = limited(&old, &new, limit);
        let found = json["groups"] == json!([[1, 3], [2, 4]]);
        assert!(found || json["capped"] == json!(true), "{limit}: {json}");
        assert!(found || limit < 16, "{limit}: {json}");
    }
}

/// Nothing fails alone, but #2 and #4 cannot be left out. With enough runs each
/// joins the nearest edit that can be left out together with it: #2 joins #1,
/// and #4 joins #3. With the lowest limit there is no run left to find that out.
#[test]
fn the_run_limit_is_kept_when_edits_cannot_be_left_out() {
    let (old, new) = failing_for(4, &[&[1, 2, 3], &[1, 3, 4]]);
    for limit in 12..=16 {
        limited(&old, &new, limit);
    }
    let json = limited(&old, &new, 12);
    assert_eq!(json["groups"], json!([[1, 2, 3, 4]]));
    assert_eq!(json["group_state"], json!(["not minimal"]));
    assert_eq!(json["capped"], json!(true));
    let dir = workspace(&old, &new);
    let text = stdout(hunkblame(dir.path(), "sh {file}", &["--max-runs", "12"]));
    let second = text.lines().nth(1).unwrap();
    assert!(second.starts_with("run limit too low: "), "{text}");
    assert_eq!(limited(&old, &new, 300)["groups"], json!([[1, 2], [3, 4]]));
}

/// #3 does not run alone, #2 cannot be left out, and no edit changes a row. The
/// limit is too low to find out that #2 and #3 belong together.
#[test]
fn edits_that_were_not_understood_are_called_so() {
    let (old, new) = failing_for(3, &[&[3], &[1, 3]]);
    let rows = |script: String| {
        script.split("echo id,v; ").next().unwrap().to_owned() + "echo id,v; echo 1,1\n"
    };
    let (old, new) = (rows(old), rows(new));
    let json = limited(&old, &new, 10);
    assert_eq!(json["unexplained"], json!([2, 3]));
    assert_eq!(json["overridden"], json!([]));
    assert_eq!(limited(&old, &new, 300)["unexplained"], json!([]));
    let dir = workspace(&old, &new);
    let text = stdout(hunkblame(dir.path(), "sh {file}", &["--max-runs", "10"]));
    assert!(text.contains("\nunexplained: "), "{text}");
    assert_eq!(edits_shown(&text), ["#1", "#2", "#3"]);
}

#[test]
fn one_or_two_edits_need_fewer_runs() {
    let (old, new) = failing_for(1, &[]);
    assert_eq!(limited(&old, &new, 4)["runs"], json!(4));
    let dir = workspace(&old, &new);
    let out = hunkblame(dir.path(), "sh {file}", &["--max-runs", "3"]);
    fails_with(&out, "with 1 edit --max-runs must be at least 4");
    let (old, new) = failing_for(2, &[]);
    assert_eq!(limited(&old, &new, 6)["runs"], json!(6));
}

/// The two edits rename a table. Alone they do not run, so nothing may be said
/// about one of them alone.
#[test]
fn what_is_said_of_a_group_names_the_group() {
    let old = "with a as (select 1 as id)\nselect id\nfrom a\n;\n";
    let new = "with b as (select 1 as id)\nselect id\nfrom b\n;\n";
    let (text, json, code) = both(old, new, RUN);
    assert_eq!(json["no_effect"], json!([1, 2]));
    assert!(text.contains("\n  together: #1+#2\n  #1 "), "{text}");
    assert_eq!(code, Some(0));
}

#[test]
fn a_comment_has_no_effect_even_when_the_keys_are_random() {
    let old = "select abs(random()) as id\n, 1 as v\n;\n";
    let new = "select abs(random()) as id\n-- hello\n, 1 as v\n-- world\n;\n";
    let (_, json, _) = both(old, new, RUN);
    assert_eq!(json["no_effect"], json!([1, 2]));
    assert_eq!(json["overridden"], json!([]));
}

#[test]
fn a_changed_line_and_a_new_line_next_to_it_have_causes_of_their_own() {
    let old = "select id\nfrom orders\nwhere status = 'paid'\norder by id;\n";
    let new = old.replace("= 'paid'", "in ('paid', 'settled')\n  and amount > 0");
    let (text, json, _) = both(old, &new, RUN);
    let causes = json["changes"].as_array().unwrap().iter();
    let causes = causes.map(|c| json!([c["key"]["id"], c["kind"], c["cause"], c["hunks"]]));
    assert_eq!(
        causes.collect::<Vec<_>>(),
        [
            json!(["2", "removed", "one", [2]]),
            json!(["3", "added", "one", [1]])
        ],
        "{text}"
    );
    assert_eq!(json["runs"], 6);
}

/// `read` skips a last line without a line feed, and only NEW has one there.
#[test]
fn a_line_added_at_the_end_brings_its_line_feed() {
    let old = "a 1\nb 2\nc 3";
    let new = "a 5\nb 2\nc 3\nd 4\n";
    let run = "echo id,v; while read k v; do echo $k,$v; done < {file}";
    let (text, json, _) = both(old, new, run);
    assert!(
        text.ends_with(
            "\nbecause of #2 (2 keys)\n  #2 new.sql:4\n    + d 4\n  id=c  added (1 row)\n  \
             id=d  added (1 row)\n"
        ),
        "{text}"
    );
    assert_eq!(json["changes"].as_array().unwrap().len(), 3);
}

#[test]
fn a_masked_edit_is_shown_with_its_lines() {
    let old = "select 1 as id, 5\n+ 0\nas v\n;\n";
    let new = "select 1 as id, 5\n+ 3\n+ 0\n- 3\nas v\n;\n";
    let (text, _, _) = both(old, new, RUN);
    assert!(
        text.contains("\n  #1  id=1\n  #1 new.sql:2\n    + + 3\n"),
        "{text}"
    );
    assert!(
        text.contains("\n  #2  id=1\n  #2 new.sql:4\n    + - 3\n"),
        "{text}"
    );
}

#[test]
fn neighbouring_pairs_are_two_groups() {
    let old = spaced(&[
        "a=1",
        "v=${a?}",
        "b=1",
        "w=${b?}",
        "echo id,v,w; echo 1,$v,$w",
    ]);
    let new = spaced(&[
        "c=2",
        "v=${c?}",
        "d=2",
        "w=${d?}",
        "echo id,v,w; echo 1,$v,$w",
    ]);
    let (text, json, _) = both(&old, &new, "sh {file}");
    assert_eq!(json["groups"], json!([[1, 2], [3, 4]]));
    assert_eq!(json["group_state"], json!(["minimal", "minimal"]));
    assert!(text.contains("\nbecause of #1+#2 (1 key)\n"), "{text}");
}

/// The second edit needs the first or the fourth, and the fourth needs the
/// second. The search takes the nearest that helps, so the first edit joins
/// them although it could be left apart.
#[test]
fn a_group_that_could_be_split_says_so() {
    let old = spaced(&[
        "p=",
        "x() { v=1; }",
        "f=1",
        "true",
        "x; echo id,v,f; echo 1,$v,$f",
    ]);
    let new = spaced(&[
        "p=5",
        "c=1; x() { v=${p:-${q?}}; }",
        "f=2",
        "q=${c:+5}; : ${q:?}",
        "x; echo id,v,f; echo 1,$v,$f",
    ]);
    let (text, json, _) = both(&old, &new, "sh {file}");
    assert_eq!(json["groups"], json!([[1, 2, 4], [3]]));
    assert_eq!(json["group_state"], json!(["not minimal", "minimal"]));
    assert!(
        text.contains("\nbecause of #1+#2+#4 (not minimal) (1 key)\n"),
        "{text}"
    );
}

/// Each pair of values would look alike in a terminal.
#[test]
fn values_that_look_alike_are_written_out() {
    let pairs = [
        ("a b", "a\u{a0}b", "a b -> \"a\\u{a0}b\""),
        ("a\tb", "a b", "\"a\\tb\" -> a b"),
        ("ab", "a\u{200b}b", "ab -> \"a\\u{200b}b\""),
        ("x", "\u{feff}x", "x -> \"\\u{feff}x\""),
        ("a\u{202e}b", "ab", "\"a\\u{202e}b\" -> ab"),
        ("Đặng", "Đa\u{323}\u{306}ng", "Đặng -> Đa\\u{323}\\u{306}ng"),
        ("が", "か\u{3099}", "が -> か\\u{3099}"),
        ("e\u{301}a", "e\u{301}b", "e\u{301}a -> e\u{301}b"),
        ("กา", "กัน", "กา -> กัน"),
    ];
    let rows = |side: fn(&(&'static str, &'static str, &'static str)) -> &'static str| -> String {
        let rows = pairs.iter().enumerate();
        rows.map(|(i, pair)| format!("{i},{}\n", side(pair)))
            .collect()
    };
    let old = "id,v\n".to_owned() + &rows(|pair| pair.0);
    let new = "id,v\n".to_owned() + &rows(|pair| pair.1);
    let (text, _, _) = both(&old, &new, "cat {file}");
    for (i, (.., shown)) in pairs.iter().enumerate() {
        assert!(
            text.contains(&format!("  id={i}  v: {shown}\n")),
            "{shown}\n{text}"
        );
    }
}

/// The output of every run is kept there until the report is done.
#[test]
fn other_users_cannot_read_the_temporary_directory() {
    let run = "echo id,v; echo 1,$(ls -ld \"$(dirname \"$(dirname {file})\")\" | cut -c1-10)$(cat {file})";
    let (text, _, _) = both("a", "b", run);
    assert!(
        text.ends_with("\n  id=1  v: drwx------a -> drwx------b\n"),
        "{text}"
    );
}
