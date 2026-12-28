//! End-to-end cases: each one runs the real binary against a small SQLite database.

mod common;

use common::{fails_with, hunkblame, report, workspace, RUN};
use serde_json::Value;

/// Writes a JSON scalar without quotes, and anything else as JSON.
fn plain(value: &Value) -> String {
    value.as_str().map_or(value.to_string(), str::to_owned)
}

/// Renders each change as `key kind column old>new cause hunks`, sorted.
fn changes(report: &Value) -> Vec<String> {
    let mut lines: Vec<String> = report["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            let column = c["column"].as_str().unwrap_or("-");
            let (old, new) = if c["kind"] == "rows" {
                let size = |v: &Value| v.as_array().unwrap().len().to_string();
                (size(&c["old"]), size(&c["new"]))
            } else {
                (plain(&c["old"]), plain(&c["new"]))
            };
            format!(
                "{} {} {column} {old}>{new} {} {}",
                plain(&c["key"]["id"]),
                plain(&c["kind"]),
                plain(&c["cause"]),
                c["hunks"]
            )
        })
        .collect();
    lines.sort();
    lines
}

/// Renders each masked entry as `hunks>key`, sorted.
fn masked(report: &Value) -> Vec<String> {
    let mut lines: Vec<String> = report["masked"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| format!("{}>{}", m["hunks"], plain(&m["key"]["id"])))
        .collect();
    lines.sort();
    lines
}

const CASE_1_OLD: &str = "select id, customer, amount
from orders
where status = 'paid'
  and amount >= 0
  and country <> 'XX'
  and id > 0
order by id;
";
const CASE_1_NEW: &str = "select id, customer, amount
from orders
where status in ('paid', 'settled')
  and amount >= 0
  and country <> 'TEST'
  and id > 0
  and customer <> 'em'
order by id;
";

#[test]
fn case_1_single_causes_and_a_masked_key() {
    let r = report(CASE_1_OLD, CASE_1_NEW);
    assert_eq!(
        changes(&r),
        ["3 added - 0>1 one [1]", "6 removed - 1>0 one [2]"]
    );
    assert_eq!(masked(&r), ["[1]>5", "[3]>5"]);
    assert_eq!(r["no_effect"], serde_json::json!([]));
    assert_eq!(r["runs"], 10);
}

#[test]
fn case_2_edits_that_only_work_together() {
    let r = report(
        "select id,
       amount
         + 10
         - 0 as total
from orders
where status = 'paid'
  and amount > 0
order by id;
",
        "select id,
       amount
         + 20
         - 5 as total
from orders
where status in ('paid', 'settled')
  and amount >= 0
order by id;
",
    );
    assert_eq!(
        changes(&r),
        [
            "1 cell total 110>115 together [1,2]",
            "2 added - 0>1 one [4]",
            "3 added - 0>1 one [3]",
            "5 added - 0>1 together [3,4]",
            "6 cell total 40>45 together [1,2]",
        ]
    );
    assert_eq!(r["runs"], 12);
}

#[test]
fn case_3_either_edit_is_enough() {
    let r = report(
        "select id, customer, amount
from orders
where country = 'VN'
  and status = 'paid'
order by id;
",
        "select id, customer, amount
from orders
where country = 'JP'
  and status = 'settled'
order by id;
",
    );
    assert_eq!(
        changes(&r),
        [
            "1 removed - 1>0 any [1,2]",
            "2 removed - 1>0 any [1,2]",
            "3 added - 0>1 together [1,2]",
        ]
    );
    assert_eq!(masked(&r), ["[1]>5", "[2]>5"]);
    assert_eq!(r["groups"], serde_json::json!([[1], [2]]));
    assert_eq!(r["runs"], 6);
}

#[test]
fn case_4_dependent_edits_are_grouped() {
    let r = report(
        "with base as (
  select id, customer, status, amount, country from orders
)
select b.id,
       b.customer as customer,
       b.status as status,
       b.amount as net
from base b
where b.id > 0
  and b.status <> 'refunded'
order by b.id;
",
        "with base as (
  select id, customer, status, amount, country from orders
), fee as (
  select 'VN' as country, 5 as fee
)
select b.id,
       upper(b.customer) as customer,
       b.status as status,
       b.amount - coalesce(f.fee, 0) as net
from base b
left join fee f on f.country = b.country
where b.id > 0
  and b.status = 'paid'
order by b.id;
",
    );
    assert_eq!(r["groups"], serde_json::json!([[1, 3, 4], [2], [5]]));
    assert_eq!(
        changes(&r),
        [
            "1 cell customer an>AN one [2]",
            "1 cell net 100>95 one [1,3,4]",
            "2 cell customer binh>BINH one [2]",
            "2 cell net 0>-5 one [1,3,4]",
            "3 removed - 1>0 one [5]",
            "5 removed - 1>0 one [5]",
            "6 cell customer giang>GIANG one [2]",
        ]
    );
    assert!(r["runs"].as_u64().unwrap() <= 20, "runs: {}", r["runs"]);
}

#[test]
fn case_5_duplicated_rows_and_an_unstable_column() {
    let r = report(
        "select o.id, o.amount, random() as token
from orders o
where o.amount > 0
order by o.id;
",
        "select o.id, o.amount, random() as token
from orders o
left join tags t on t.order_id = o.id
where o.amount > 0
  and o.country <> 'ZZ'
order by o.id;
",
    );
    assert_eq!(changes(&r), ["1 count - 1>2 one [1]"]);
    assert_eq!(r["no_effect"], serde_json::json!([2]));
    assert_eq!(r["unstable_columns"], serde_json::json!(["token"]));
    assert_eq!(r["runs"], 6);
}

#[test]
fn case_6_content_of_repeated_keys() {
    let r = report(
        "select o.id,
       t.tag as tag
from orders o
join tags t on t.order_id = o.id
where o.id > 0
order by o.id, t.tag;
",
        "select o.id,
       upper(t.tag) as tag
from orders o
join tags t on t.order_id = o.id
where o.id < 3
order by o.id, t.tag;
",
    );
    assert_eq!(
        changes(&r),
        ["1 rows - 2>2 one [1]", "3 removed - 1>0 one [2]"]
    );
    assert_eq!(masked(&r), [""; 0]);
    assert_eq!(r["no_effect"], serde_json::json!([]));
    assert_eq!(r["runs"], 6);
}

/// Two renames that have nothing to do with each other. By hand: 4 runs of both
/// ends, 4 single edits that all fail, #1 tried with #2 and #3, #2 tried with
/// #1+#3 and #4; the versions without a group are then already known.
#[test]
fn case_7_two_independent_renames() {
    let r = report(
        "with base as (
  select id,
         customer as c,
         status,
         amount as a
  from orders
)
select id,
       c as who,
       status,
       a as worth
from base
order by id;
",
        "with base as (
  select id,
         customer as name,
         status,
         amount as total
  from orders
)
select id,
       upper(name) as who,
       status,
       total + 1 as worth
from base
order by id;
",
    );
    assert_eq!(r["groups"], serde_json::json!([[1, 3], [2, 4]]));
    let changes = changes(&r);
    assert_eq!(changes.len(), 12);
    assert_eq!(changes[0], "1 cell who an>AN one [1,3]");
    assert_eq!(changes[1], "1 cell worth 100>101 one [2,4]");
    assert!(r["runs"].as_u64().unwrap() <= 12, "runs: {}", r["runs"]);
}

/// `worth` in the filter means the sum in the select list, which is not allowed
/// there, unless #2 supplies a column of that name. So #1 and #3 each run, but
/// together only with #2.
#[test]
fn case_8_two_edits_that_need_a_third() {
    let r = report(
        "select id,
       amount as worth
from orders
where amount >= 0
  and id > 0
  and country <> 'XX'
group by id
order by id;
",
        "select id,
       sum(amount) * 2 as worth
from (select *, amount as worth from orders)
where worth > 0
  and id > 0
  and country <> 'TEST'
group by id
order by id;
",
    );
    assert_eq!(r["groups"], serde_json::json!([[1, 2], [3], [4]]));
    assert_eq!(
        changes(&r),
        [
            "1 cell worth 100>200 one [1,2]",
            "2 removed - 1>0 one [3]",
            "3 cell worth 50>100 one [1,2]",
            "4 cell worth 70>140 one [1,2]",
            "5 removed - 1>0 one [3]",
            "6 removed - 1>0 one [4]",
        ]
    );
    assert!(r["runs"].as_u64().unwrap() <= 14, "runs: {}", r["runs"]);
}

#[test]
fn same_script_exits_0() {
    let dir = workspace(CASE_1_OLD, CASE_1_OLD);
    assert_eq!(hunkblame(dir.path(), RUN, &[]).status.code(), Some(0));
}

#[test]
fn edits_without_effect_exit_0() {
    let dir = workspace(CASE_1_OLD, &CASE_1_OLD.replace("id > 0", "id > -1"));
    let out = hunkblame(dir.path(), RUN, &["--json"]);
    assert_eq!(out.status.code(), Some(0));
    let r: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r["no_effect"], serde_json::json!([1]));
    assert_eq!(r["runs"], 4);
}

#[test]
fn text_report_shows_cause_code_and_key() {
    let dir = workspace(CASE_1_OLD, CASE_1_NEW);
    let out = hunkblame(dir.path(), RUN, &[]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains(
            "because of #1 (1 key)
  #1 new.sql:3
    - where status = 'paid'
    + where status in ('paid', 'settled')
  id=3  added (1 row)
"
        ),
        "{text}"
    );
    assert!(text.contains("  #3  id=5\n"), "{text}");
}

#[test]
fn new_column_is_reported_and_is_not_no_effect() {
    let new = CASE_1_OLD.replace("id, customer, amount", "id, customer, amount, country");
    let r = report(CASE_1_OLD, &new);
    assert_eq!(r["only_new_columns"], serde_json::json!(["country"]));
    assert_eq!(r["no_effect"], serde_json::json!([]));
    assert_eq!(changes(&r), [""; 0]);
}

#[test]
fn broken_new_version_exits_2_with_its_stderr() {
    let dir = workspace(CASE_1_OLD, &CASE_1_OLD.replace("orders", "nowhere"));
    let out = hunkblame(dir.path(), RUN, &[]);
    fails_with(&out, "the new version failed");
    fails_with(&out, "no such table: nowhere");
}

#[test]
fn duplicate_column_exits_2() {
    let dir = workspace(
        CASE_1_OLD,
        &CASE_1_OLD.replace("customer, amount", "customer, id"),
    );
    fails_with(&hunkblame(dir.path(), RUN, &[]), "\"id\" appears twice");
}

#[test]
fn missing_key_column_exits_2() {
    let dir = workspace(
        CASE_1_OLD,
        &CASE_1_OLD.replace("select id,", "select id as k,"),
    );
    fails_with(&hunkblame(dir.path(), RUN, &[]), "no column \"id\"");
}

#[test]
fn more_than_64_edits_exit_2() {
    let old: String = (0..65).map(|i| format!("a{i}\n")).collect();
    let dir = workspace(&old, &old.replace('a', "b"));
    fails_with(
        &hunkblame(dir.path(), RUN, &[]),
        "65 edits found, at most 64 allowed; compare in two steps",
    );
    let old: String = (0..64).map(|i| format!("a{i}\n")).collect();
    let dir = workspace(&old, &old.replace('a', "b"));
    let out = hunkblame(dir.path(), "cat {file} >/dev/null", &["--json"]);
    assert_eq!(out.status.code(), Some(0));
}

#[test]
fn script_keeps_its_extension() {
    let dir = workspace(CASE_1_OLD, CASE_1_NEW);
    let run =
        "case {file} in *.sql) /usr/bin/sqlite3 -csv -header shop.db < {file};; *) exit 9;; esac";
    assert_eq!(hunkblame(dir.path(), run, &[]).status.code(), Some(1));
}
