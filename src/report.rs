//! Prints the analysis as text or as JSON.

use crate::analyze::{Analysis, Cause, Change, Kind, Value};
use crate::hunks::{Hunk, Script};
use crate::table::Key;
use serde_json::{json, Map, Value as Json};
use std::collections::BTreeMap;
use std::fmt::Write;

/// Most keys printed under one cause in the text report.
const MAX_KEYS: usize = 5;

/// Decodes script lines for display.
fn decode(lines: &[Vec<u8>]) -> Vec<String> {
    let text = lines.iter().map(|l| String::from_utf8_lossy(l));
    text.map(|l| l.trim_end_matches('\r').to_owned()).collect()
}

/// The numbers, from 1, of the edits in some groups.
fn numbers(a: &Analysis, groups: &[usize]) -> Vec<usize> {
    let mut all: Vec<usize> = groups
        .iter()
        .flat_map(|g| a.groups[*g].iter().map(|i| i + 1))
        .collect();
    all.sort_unstable();
    all.dedup();
    all
}

/// The groups a cause mentions.
fn mentioned(cause: &Cause) -> Vec<usize> {
    match cause {
        Cause::One(g) => vec![*g],
        Cause::Any(groups) | Cause::Together(groups) => groups.clone(),
        Cause::Mixed { enough, needed } => [enough.as_slice(), needed].concat(),
    }
}

/// The name of a change kind in both reports.
fn kind_name(kind: &Kind) -> &'static str {
    match kind {
        Kind::Added => "added",
        Kind::Removed => "removed",
        Kind::Count => "count",
        Kind::Cell(_) => "cell",
        Kind::Rows => "rows",
    }
}

/// A key as an object from column to value.
fn json_key(a: &Analysis, key: &Key) -> Json {
    let pairs = a.key_columns.iter().cloned();
    Json::Object(pairs.zip(key.iter().map(|v| json!(v))).collect())
}

/// A value as a number, a string, or a list of row objects.
fn json_value(a: &Analysis, value: &Value) -> Json {
    match value {
        Value::Count(n) => json!(n),
        Value::Cell(cell) => json!(cell),
        Value::Rows(rows) => rows
            .iter()
            .map(|row| {
                let columns = a.shared_columns.iter().cloned();
                Json::Object(columns.zip(row.iter().map(|c| json!(c))).collect())
            })
            .collect(),
    }
}

/// One change as JSON. A mixed cause also lists `enough` and `needed`.
fn json_change(a: &Analysis, change: &Change) -> Json {
    let column = match &change.kind {
        Kind::Cell(column) => Some(column),
        _ => None,
    };
    let cause = match &change.cause {
        Cause::One(_) => "one",
        Cause::Any(_) => "any",
        Cause::Together(_) => "together",
        Cause::Mixed { .. } => "mixed",
    };
    let mut object = Map::new();
    object.insert("key".into(), json_key(a, &change.key));
    object.insert("kind".into(), json!(kind_name(&change.kind)));
    object.insert("column".into(), json!(column));
    object.insert("old".into(), json_value(a, &change.old));
    object.insert("new".into(), json_value(a, &change.new));
    object.insert("cause".into(), json!(cause));
    object.insert("hunks".into(), json!(numbers(a, &mentioned(&change.cause))));
    if let Cause::Mixed { enough, needed } = &change.cause {
        object.insert("enough".into(), json!(numbers(a, enough)));
        object.insert("needed".into(), json!(numbers(a, needed)));
    }
    Json::Object(object)
}

/// The whole analysis as JSON.
pub fn json(script: &Script, a: &Analysis) -> String {
    let hunk = |(i, h): (usize, &Hunk)| {
        json!({
            "id": i + 1,
            "old_start": h.old_start,
            "old_lines": decode(&h.old_lines),
            "new_start": h.new_start,
            "new_lines": decode(&h.new_lines),
        })
    };
    let groups = 0..a.groups.len();
    let masked = a.masked.iter();
    let report = json!({
        "hunks": script.hunks.iter().enumerate().map(hunk).collect::<Vec<_>>(),
        "groups": groups.map(|g| numbers(a, &[g])).collect::<Vec<_>>(),
        "changes": a.changes.iter().map(|c| json_change(a, c)).collect::<Vec<_>>(),
        "no_effect": numbers(a, &a.no_effect),
        "masked": masked
            .map(|(g, key)| json!({"hunks": numbers(a, &[*g]), "key": json_key(a, key)}))
            .collect::<Vec<_>>(),
        "unstable_columns": a.unstable_columns,
        "unstable_keys": a.unstable_keys.iter().map(|k| json_key(a, k)).collect::<Vec<_>>(),
        "only_old_columns": a.only_old,
        "only_new_columns": a.only_new,
        "runs": a.runs,
    });
    format!("{report:#}\n")
}

/// `1 row`, `2 rows`.
fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// A group as `#2`, or `#1+#3` when its edits only run together.
fn group_name(a: &Analysis, group: usize) -> String {
    let names = a.groups[group].iter().map(|i| format!("#{}", i + 1));
    names.collect::<Vec<_>>().join("+")
}

/// Several groups joined by a word.
fn group_names(a: &Analysis, groups: &[usize], word: &str) -> String {
    let names: Vec<String> = groups.iter().map(|g| group_name(a, *g)).collect();
    if names.is_empty() {
        "none".to_owned()
    } else {
        names.join(word)
    }
}

/// The heading of a cause.
fn heading(a: &Analysis, cause: &Cause) -> String {
    match cause {
        Cause::One(g) => format!("because of {}", group_name(a, *g)),
        Cause::Any(groups) => format!("any one is enough: {}", group_names(a, groups, " or ")),
        Cause::Together(groups) => format!("needs all of: {}", group_names(a, groups, " and ")),
        Cause::Mixed { enough, needed } => format!(
            "mixed: enough alone: {}; needed: {}",
            group_names(a, enough, ", "),
            group_names(a, needed, ", ")
        ),
    }
}

/// A key as `id=3` or `id=3, day=2`.
fn key_text(a: &Analysis, key: &Key) -> String {
    let pairs = a.key_columns.iter().zip(key);
    let pairs: Vec<String> = pairs.map(|(c, v)| format!("{c}={v}")).collect();
    pairs.join(", ")
}

/// Up to `MAX_KEYS` keys on one line, then how many are left.
fn key_list<'a>(a: &Analysis, keys: impl ExactSizeIterator<Item = &'a Key>) -> String {
    let more = keys.len().saturating_sub(MAX_KEYS);
    let shown: Vec<String> = keys.take(MAX_KEYS).map(|k| key_text(a, k)).collect();
    let rest = if more > 0 {
        format!("; and {more} more")
    } else {
        String::new()
    };
    shown.join("; ") + &rest
}

/// Writes the lines of an edit, before and after.
fn write_hunk(out: &mut String, script: &Script, i: usize) {
    let hunk = &script.hunks[i];
    let name = format!("#{}", i + 1);
    let old = decode(&hunk.old_lines).into_iter().map(|l| ('-', l));
    let new = decode(&hunk.new_lines).into_iter().map(|l| ('+', l));
    for (n, (sign, line)) in old.chain(new).enumerate() {
        let label = if n == 0 { name.as_str() } else { "" };
        let _ = writeln!(out, "  {label:<4}{sign} {line}");
    }
}

/// Describes a change without its key.
fn change_text(a: &Analysis, change: &Change) -> String {
    let show = |value: &Value| match value {
        Value::Count(n) => plural(*n, "row"),
        Value::Cell(cell) => format!("{:?}", cell.as_deref().unwrap_or_default()),
        Value::Rows(rows) => {
            let row = |row: &Vec<Option<String>>| {
                let cells: Vec<&str> = row.iter().map(|c| c.as_deref().unwrap_or("")).collect();
                format!("({})", cells.join(", "))
            };
            let shown: Vec<String> = rows.iter().take(MAX_KEYS).map(row).collect();
            let dots = if rows.len() > MAX_KEYS { " ..." } else { "" };
            shown.join(" ") + dots
        }
    };
    let (old, new) = (show(&change.old), show(&change.new));
    match &change.kind {
        Kind::Cell(column) => format!("{column}: {old} -> {new}"),
        Kind::Rows => format!("({}): {old} -> {new}", a.shared_columns.join(", ")),
        kind => format!("{}: {old} -> {new}", kind_name(kind)),
    }
}

/// The whole analysis as text, grouped by cause.
pub fn text(script: &Script, a: &Analysis) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{}, {}, {}",
        plural(a.changes.len(), "change"),
        plural(script.hunks.len(), "edit"),
        plural(a.runs, "run")
    );
    let mut by_cause: BTreeMap<&Cause, Vec<&Change>> = BTreeMap::new();
    for change in &a.changes {
        by_cause.entry(&change.cause).or_default().push(change);
    }
    for (cause, changes) in by_cause {
        let mut keys: Vec<&Key> = changes.iter().map(|c| &c.key).collect();
        keys.dedup();
        let _ = writeln!(
            out,
            "\n{} ({})",
            heading(a, cause),
            plural(keys.len(), "key")
        );
        for i in numbers(a, &mentioned(cause)) {
            write_hunk(&mut out, script, i - 1);
        }
        let last = keys[keys.len().min(MAX_KEYS) - 1];
        let shown = changes.iter().rposition(|c| c.key == *last).unwrap_or(0);
        for change in &changes[..=shown] {
            let key = key_text(a, &change.key);
            let _ = writeln!(out, "    {key}  {}", change_text(a, change));
        }
        if keys.len() > MAX_KEYS {
            let _ = writeln!(out, "    and {} more", keys.len() - MAX_KEYS);
        }
    }
    if !a.no_effect.is_empty() {
        let _ = writeln!(out, "\nno effect on this data");
        for i in numbers(a, &a.no_effect) {
            write_hunk(&mut out, script, i - 1);
        }
    }
    if !a.masked.is_empty() {
        let _ = writeln!(
            out,
            "\nmasked: these keys end up unchanged, but not without help"
        );
        for g in 0..a.groups.len() {
            let keys: Vec<&Key> = a.masked.iter().filter(|m| m.0 == g).map(|m| &m.1).collect();
            if !keys.is_empty() {
                let name = group_name(a, g);
                let _ = writeln!(out, "  {name}  {}", key_list(a, keys.into_iter()));
            }
        }
    }
    let notes = [
        ("columns only in the old output", a.only_old.join(", ")),
        ("columns only in the new output", a.only_new.join(", ")),
        (
            "ignored, differs between two identical runs: columns",
            a.unstable_columns.join(", "),
        ),
        (
            "ignored, differs between two identical runs: keys",
            key_list(a, a.unstable_keys.iter()),
        ),
    ];
    for (label, list) in notes.iter().filter(|n| !n.1.is_empty()) {
        let _ = writeln!(out, "\n{label}: {list}");
    }
    out
}
