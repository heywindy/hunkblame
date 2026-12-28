//! `--jobs`: the report is the same for every number, runs overlap up to that
//! number, and the order of the stages stays.

mod common;

use common::{fails_with, hunkblame, workspace, RUN};
use std::path::Path;

/// Pairs of versions: edits that need each other's effect, edits that do not
/// run apart, a column that changes by itself, a broken old and a broken new version.
const CASES: [(&str, &str); 5] = [
    (
        "select id, amount\nfrom orders\nwhere status = 'paid'\n  and amount > 0;\n",
        "select id, amount * 2 as amount\nfrom orders\nwhere status in ('paid', 'settled')\n  and amount >= 0;\n",
    ),
    (
        "with a as (select * from orders)\nselect id,\n  amount,\n  status\nfrom a\nwhere amount > 0;\n",
        "with b as (select * from orders)\nselect id,\n  amount + 1 as amount,\n  status\nfrom b\nwhere amount > 40;\n",
    ),
    (
        "select id, random() as r,\n  amount\nfrom orders\nwhere amount > 0;\n",
        "select id, random() as r,\n  -amount as amount\nfrom orders\nwhere amount > 50;\n",
    ),
    (
        "select id, no_such_column\nfrom orders\nwhere amount > 0;\n",
        "select id, amount\nfrom orders\nwhere amount > 50;\n",
    ),
    (
        "select id, amount\nfrom orders\nwhere amount > 0;\n",
        "select id, no_such_column\nfrom orders\nwhere amount > 50;\n",
    ),
];

/// Two versions that differ in `count` edits, each on its own line.
fn edits(count: usize) -> (String, String) {
    let script = |value: usize| {
        let columns = (0..count).map(|i| format!(",\n  {value} as c{i}"));
        format!("select 1 as id{};\n", columns.collect::<String>())
    };
    (script(1), script(2))
}

/// A command that notes its start and its end in `log`, with the number of
/// edits that are switched on.
fn logged() -> String {
    let count = "$(grep -c ' 2 as' {file})";
    format!("n={count}; echo \"start $n\" >> log; sleep 0.1; echo \"end $n\" >> log; {RUN}")
}

/// The lines of `log`, and the largest number of runs that were under way at once.
fn read_log(dir: &Path) -> (Vec<String>, usize) {
    let log = std::fs::read_to_string(dir.join("log")).unwrap();
    let (mut now, mut most) = (0, 0);
    for line in log.lines() {
        if line.starts_with("start") {
            now += 1;
            most = most.max(now);
        } else {
            now -= 1;
        }
    }
    (log.lines().map(str::to_owned).collect(), most)
}

#[test]
fn the_report_is_the_same_for_every_number() {
    for (number, (old, new)) in CASES.into_iter().enumerate() {
        let dir = workspace(old, new);
        for format in [&["--json"][..], &[]] {
            let expected = hunkblame(dir.path(), RUN, format);
            let code = if number < 3 { 1 } else { 2 };
            assert_eq!(expected.status.code(), Some(code), "case {number}");
            for jobs in ["1", "4", "16"] {
                let found = hunkblame(dir.path(), RUN, &[format, &["--jobs", jobs]].concat());
                assert_eq!(found, expected, "case {number} with {jobs} jobs");
            }
        }
    }
}

#[test]
fn a_run_that_ends_late_keeps_its_place() {
    let (old, new) = edits(6);
    let dir = workspace(&old, &new);
    let expected = hunkblame(dir.path(), RUN, &["--json"]);
    let slow = format!("grep -q ' 2 as c0' {{file}} && sleep 0.3; {RUN}");
    let found = hunkblame(dir.path(), &slow, &["--json", "--jobs", "6"]);
    assert_eq!(found, expected);
}

#[test]
fn zero_jobs_is_an_error() {
    let dir = workspace("select 1 as id;\n", "select 2 as id;\n");
    fails_with(&hunkblame(dir.path(), RUN, &["--jobs", "0"]), "--jobs");
}

#[test]
fn runs_overlap() {
    let (old, new) = edits(6);
    let dir = workspace(&old, &new);
    let expected = hunkblame(dir.path(), RUN, &["--json"]);
    let meet = format!(
        "touch here-$$
        count() {{ ls here-* | wc -l; }}
        if [ $(count) -gt 2 ]; then
          n=0
          while [ $(count) -lt 6 ]; do
            n=$((n + 1))
            [ $n -lt 100 ] || touch alone
            [ ! -e alone ] || exit 1
            sleep 0.1
          done
        fi
        {RUN}"
    );
    let found = hunkblame(dir.path(), &meet, &["--json", "--jobs", "4"]);
    assert!(!dir.path().join("alone").exists(), "four runs never met");
    assert_eq!(found, expected);
}

#[test]
fn one_at_a_time_unless_asked() {
    let (old, new) = edits(2);
    let dir = workspace(&old, &new);
    let out = hunkblame(dir.path(), &logged(), &[]);
    assert_eq!(out.status.code(), Some(1));
    let (log, most) = read_log(dir.path());
    assert_eq!((log.len(), most), (2 * 6, 1), "{log:?}");
}

#[test]
fn never_more_than_asked_and_both_ends_run_again_last() {
    let (old, new) = edits(10);
    let dir = workspace(&old, &new);
    let out = hunkblame(dir.path(), &logged(), &["--jobs", "3"]);
    assert_eq!(out.status.code(), Some(1));
    let (log, most) = read_log(dir.path());
    assert_eq!(log.len(), 2 * 24, "{log:?}");
    assert!(most <= 3, "{most} at once: {log:?}");
    let ends = |lines: &[String]| {
        let mut lines = lines.to_vec();
        lines.sort();
        lines == ["end 0", "end 10", "start 0", "start 10"]
    };
    assert!(ends(&log[..4]) && ends(&log[44..]), "{log:?}");
}

#[test]
fn a_broken_version_is_reported_before_the_rest_runs() {
    let (old, new) = edits(10);
    let dir = workspace(&old, &new.replace("select", "selec"));
    let out = hunkblame(dir.path(), &logged(), &["--jobs", "4"]);
    fails_with(&out, "the new version does not run");
    assert_eq!(read_log(dir.path()).0.len(), 4);
}
