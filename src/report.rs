//! Prints the analysis as text or as JSON.

use crate::analyze::{Analysis, Cause, Change, Column, Failure, Kind, Size, Value};
use crate::hunks::{Hunk, Patch};
use crate::table::Key;
use serde_json::{json, Map, Value as Json};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::io;

/// Most keys printed under one cause.
pub const MAX_KEYS: usize = 5;
/// Most lines of an edit printed per side.
pub const MAX_LINES: usize = 20;
/// Most characters printed of a cell.
const MAX_CELL: usize = 60;

/// The heading over edits that change nothing.
pub const NO_EFFECT: &str =
    "no effect on the compared rows and columns, applied alone or left out (row order is not compared)";
/// The heading over keys on which edits cancel out.
pub const MASKED: &str = "masked: these keys end up unchanged only because edits cancel out";
/// The heading over edits whose own effect is not in the final output.
pub const OVERRIDDEN: &str =
    "overridden: applied alone or left out these give other output, but no change above needs them";
/// The heading over edits that were not understood before the runs ran out.
pub const UNEXPLAINED: &str =
    "unexplained: applied alone or left out these do not run, and the run limit was too low to find out why";
/// The heading over the errors of trial runs.
pub const FAILED: &str = "trial runs that failed";

/// Whether a character cannot be seen, or only as a space. These are the control
/// characters, all spaces but the common one, and what Unicode calls "default
/// ignorable".
fn is_hidden(c: char) -> bool {
    let ignorable = matches!(c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
        | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}'
        | '\u{fff0}'..='\u{fff8}' | '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}'
        | '\u{e0000}'..='\u{e0fff}');
    ignorable || c.is_control() || c.is_whitespace() && c != ' '
}

/// Writes out the characters that cannot be seen, such as `\u{a0}` for a space
/// that does not break, except tabs.
pub fn visible(text: &str) -> String {
    let show = |c: char| match is_hidden(c) && c != '\t' {
        true => c.escape_default().to_string(),
        false => c.to_string(),
    };
    text.chars().map(show).collect()
}

/// Whether a character is a part of a letter that also exists in one piece.
fn is_part(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{3099}' | '\u{309a}' | '\u{1100}'..='\u{11ff}')
}

/// Two texts that belong together. When only one of them has letters made of
/// parts, these are written out, because the same letters in one piece would
/// look just like them.
fn apart(old: String, new: String) -> (String, String) {
    if old.contains(is_part) == new.contains(is_part) {
        return (old, new);
    }
    let show = |c: char| match is_part(c) {
        true => c.escape_unicode().to_string(),
        false => c.to_string(),
    };
    let write = |text: String| text.chars().map(show).collect();
    (write(old), write(new))
}

/// The lines of an edit with `-` or `+` in front.
pub fn diff_lines(hunk: &Hunk) -> Vec<String> {
    let mut shown = Vec::new();
    for (sign, lines) in [('-', &hunk.old_lines), ('+', &hunk.new_lines)] {
        for line in lines.iter().take(MAX_LINES) {
            let line = String::from_utf8_lossy(line.strip_suffix(b"\r").unwrap_or(line));
            shown.push(format!("{sign} {}", visible(&line)));
        }
        if lines.len() > MAX_LINES {
            let more = plural(lines.len() - MAX_LINES, "more line");
            shown.push(format!("{sign} ... {more}"));
        }
    }
    shown
}

/// Where an edit is: `q.sql:3`, or `line 3` when the file has no name.
pub fn location(hunk: &Hunk) -> String {
    let (word, line) = match hunk.new_lines.is_empty() {
        true => ("old line", hunk.old_start),
        false => ("line", hunk.new_start),
    };
    let path = visible(&hunk.path);
    match (hunk.note, path.as_str()) {
        (Some(note), path) => format!("{path} ({note})"),
        (None, "") => format!("{word} {line}"),
        (None, path) if word == "line" => format!("{path}:{line}"),
        (None, path) => format!("{path} ({word} {line})"),
    }
}

/// The numbers, from 1, of the edits in some groups.
pub fn numbers(a: &Analysis, groups: &[usize]) -> Vec<usize> {
    let mut all: Vec<usize> = groups
        .iter()
        .flat_map(|g| a.groups[*g].iter().map(|i| i + 1))
        .collect();
    all.sort_unstable();
    all.dedup();
    all
}

/// Everything that has the same cause.
pub struct Section<'a> {
    pub cause: &'a Cause,
    pub columns: Vec<&'a Column>,
    pub changes: Vec<&'a Change>,
}

/// The columns and changes under each cause, single causes first.
pub fn by_cause(a: &Analysis) -> Vec<Section<'_>> {
    let mut causes: BTreeMap<&Cause, (Vec<&Column>, Vec<&Change>)> = BTreeMap::new();
    for column in &a.columns {
        causes.entry(&column.cause).or_default().0.push(column);
    }
    for change in &a.changes {
        causes.entry(&change.cause).or_default().1.push(change);
    }
    let section = |(cause, (columns, changes))| Section {
        cause,
        columns,
        changes,
    };
    causes.into_iter().map(section).collect()
}

/// The first `MAX_KEYS` keys of some changes with their changes, and how many
/// keys there are in all.
pub fn first_keys<'a>(changes: &[&'a Change]) -> (Vec<&'a Change>, usize) {
    let mut keys = 0;
    let mut last = None;
    let mut shown = Vec::new();
    for change in changes {
        if last != Some(&change.key) {
            keys += 1;
            last = Some(&change.key);
        }
        if keys <= MAX_KEYS {
            shown.push(*change);
        }
    }
    (shown, keys)
}

/// The name of a change kind in JSON.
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

/// A cause as JSON fields. A mixed cause also lists `enough` and `needed`.
fn json_cause(a: &Analysis, cause: &Cause) -> Map<String, Json> {
    let name = match cause {
        Cause::One(_) => "one",
        Cause::Any(_) => "any",
        Cause::Together(_) => "together",
        Cause::Mixed { .. } => "mixed",
    };
    let mut fields = Map::new();
    fields.insert("cause".into(), json!(name));
    fields.insert("hunks".into(), json!(numbers(a, &cause.groups())));
    if let Cause::Mixed { enough, needed } = cause {
        fields.insert("enough".into(), json!(numbers(a, enough)));
        fields.insert("needed".into(), json!(numbers(a, needed)));
    }
    fields
}

/// One change as JSON.
fn json_change(a: &Analysis, change: &Change) -> Json {
    let column = match &change.kind {
        Kind::Cell(column) => Some(&a.shared_columns[*column]),
        _ => None,
    };
    let mut fields = json_cause(a, &change.cause);
    fields.insert("key".into(), json_key(a, &change.key));
    fields.insert("kind".into(), json!(kind_name(&change.kind)));
    fields.insert("column".into(), json!(column));
    fields.insert("old".into(), json_value(a, &change.old));
    fields.insert("new".into(), json_value(a, &change.new));
    Json::Object(fields)
}

/// One column that only one version prints, as JSON.
fn json_column(a: &Analysis, column: &Column) -> Json {
    let kind = if column.added { "added" } else { "removed" };
    let mut fields = json_cause(a, &column.cause);
    fields.insert("column".into(), json!(column.name));
    fields.insert("kind".into(), json!(kind));
    Json::Object(fields)
}

/// One edit as JSON.
fn json_hunk(number: usize, hunk: &Hunk) -> Json {
    let text = |lines: &[Vec<u8>]| -> Vec<String> {
        let lines = lines.iter().map(|line| String::from_utf8_lossy(line));
        lines.map(|line| line.into_owned()).collect()
    };
    json!({
        "id": number,
        "path": hunk.path,
        "note": hunk.note,
        "old_start": hunk.old_start,
        "old_lines": text(&hunk.old_lines),
        "new_start": hunk.new_start,
        "new_lines": text(&hunk.new_lines),
    })
}

/// Writes a list as a JSON field with one item per line.
fn write_list(
    out: &mut impl io::Write,
    name: &str,
    items: impl Iterator<Item = Json>,
) -> io::Result<()> {
    write!(out, "  \"{name}\": [")?;
    let mut before = "\n    ";
    let mut after = "";
    for item in items {
        write!(out, "{before}{item}")?;
        (before, after) = (",\n    ", "\n  ");
    }
    writeln!(out, "{after}],")
}

/// Writes the whole analysis as JSON, piece by piece, because there may be
/// very many changes.
pub fn json(out: &mut impl io::Write, patch: &Patch, a: &Analysis) -> io::Result<()> {
    let hunks = patch.hunks.iter().enumerate();
    let groups = 0..a.groups.len();
    let failures = a.failures.iter().map(|failure| {
        let hunks: Vec<usize> = failure.hunks.iter().map(|i| i + 1).collect();
        json!({"hunks": hunks, "alone": failure.alone, "error": failure.reason})
    });
    let masked = a.masked.iter();
    let masked =
        masked.map(|(g, key)| json!({"hunks": numbers(a, &[*g]), "key": json_key(a, key)}));
    let names = |added: bool| {
        let columns = a.columns.iter().filter(move |c| c.added == added);
        columns.map(|c| json!(c.name))
    };
    writeln!(out, "{{")?;
    write_list(out, "hunks", hunks.map(|(i, hunk)| json_hunk(i + 1, hunk)))?;
    write_list(out, "groups", groups.map(|g| json!(numbers(a, &[g]))))?;
    let states = a.sizes.iter().map(|size| json!(size_name(*size)));
    write_list(out, "group_state", states)?;
    write_list(out, "changes", a.changes.iter().map(|c| json_change(a, c)))?;
    write_list(out, "columns", a.columns.iter().map(|c| json_column(a, c)))?;
    write_list(out, "only_old_columns", names(false))?;
    write_list(out, "only_new_columns", names(true))?;
    write_list(
        out,
        "no_effect",
        numbers(a, &a.no_effect).into_iter().map(Json::from),
    )?;
    write_list(out, "masked", masked)?;
    write_list(
        out,
        "overridden",
        numbers(a, &a.overridden).into_iter().map(Json::from),
    )?;
    write_list(
        out,
        "unexplained",
        numbers(a, &a.unexplained).into_iter().map(Json::from),
    )?;
    write_list(out, "failed_runs", failures)?;
    write_list(
        out,
        "unstable_columns",
        a.unstable_columns.iter().map(|c| json!(c)),
    )?;
    write_list(
        out,
        "unstable_keys",
        a.unstable_keys.iter().map(|k| json_key(a, k)),
    )?;
    writeln!(
        out,
        "  \"capped\": {},\n  \"runs\": {}\n}}",
        a.capped, a.runs
    )
}

/// `1 row`, `2 rows`.
pub fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// The first line of a report. An added or removed column counts as a change.
pub fn summary(patch: &Patch, a: &Analysis) -> String {
    let changes = plural(a.changes.len() + a.columns.len(), "change");
    let edits = plural(patch.hunks.len(), "edit");
    format!("{changes}, {edits}, {}", plural(a.runs, "run"))
}

/// The word for a group that may be larger than necessary.
fn size_name(size: Size) -> &'static str {
    match size {
        Size::Minimal => "minimal",
        Size::Splittable => "not minimal",
        Size::Unchecked => "not checked",
    }
}

/// A group as `#2`, or `#1+#3` when its edits only run together. `mark` goes
/// in front of each number.
pub fn group_name(a: &Analysis, group: usize, mark: &str) -> String {
    let names = a.groups[group].iter().map(|i| format!("{mark}{}", i + 1));
    let name = names.collect::<Vec<_>>().join("+");
    match a.sizes[group] {
        Size::Minimal => name,
        size => format!("{name} ({})", size_name(size)),
    }
}

/// The heading of a cause.
pub fn heading(a: &Analysis, cause: &Cause, mark: &str) -> String {
    let names = |groups: &[usize], word: &str| {
        let names: Vec<String> = groups.iter().map(|g| group_name(a, *g, mark)).collect();
        if names.is_empty() {
            "none".to_owned()
        } else {
            names.join(word)
        }
    };
    match cause {
        Cause::One(group) => format!("because of {}", names(&[*group], "")),
        Cause::Any(groups) => format!("any one is enough: {}", names(groups, " or ")),
        Cause::Together(groups) => format!("needs all of: {}", names(groups, " and ")),
        Cause::Mixed { enough, needed } if enough.is_empty() && needed.is_empty() => {
            "mixed: no edit is enough alone, and none is needed".to_owned()
        }
        Cause::Mixed { enough, needed } => format!(
            "mixed: enough alone: {}; needed: {}",
            names(enough, ", "),
            names(needed, ", ")
        ),
    }
}

/// A key as `id=3` or `id=3, day=2`.
fn key_text(a: &Analysis, key: &Key) -> String {
    let pairs = a.key_columns.iter().zip(key);
    let pairs: Vec<String> = pairs
        .map(|(c, v)| format!("{}={}", visible(c), key_cell(v)))
        .collect();
    pairs.join(", ")
}

/// Up to `MAX_KEYS` keys on one line, then how many are left. `show` is how a
/// key is printed.
fn key_list(a: &Analysis, keys: &[&Key], show: fn(&str) -> String) -> String {
    let first = keys.iter().take(MAX_KEYS);
    let shown: Vec<String> = first.map(|k| show(&key_text(a, k))).collect();
    let more = keys.len().saturating_sub(MAX_KEYS);
    let rest = if more > 0 {
        format!("; and {more} more")
    } else {
        String::new()
    };
    shown.join("; ") + &rest
}

/// A cell from character `start` on, cut to `MAX_CELL` characters. It is quoted
/// when it is empty or when its limits would be hard to see.
pub fn cell_text(cell: &str, start: usize) -> String {
    let part: String = cell.chars().skip(start).take(MAX_CELL).collect();
    let shown = visible(&part).replace('\t', "\\t");
    let before = if start > 0 { "..." } else { "" };
    let after = if cell.chars().nth(start + MAX_CELL).is_some() {
        "..."
    } else {
        ""
    };
    if part.is_empty() || part.trim() != part || shown != part || part.contains(['"', ';', ',']) {
        format!("{before}\"{}\"{after}", shown.replace('"', "\\\""))
    } else {
        format!("{before}{shown}{after}")
    }
}

/// A cell of a key for display. Of a long one the start and the end are shown,
/// because keys such as paths often differ only at the end.
pub fn key_cell(cell: &str) -> String {
    let length = cell.chars().count();
    if length <= MAX_CELL {
        return cell_text(cell, 0);
    }
    let half = (MAX_CELL - 3) / 2;
    let start: String = cell.chars().take(half).collect();
    let end: String = cell.chars().skip(length - half).collect();
    cell_text(&format!("{start}...{end}"), 0)
}

/// The character to print some cells from. Long cells are cut, and the place
/// where they start to differ has to be visible.
fn first_shown(cells: &[&String]) -> usize {
    if cells.iter().all(|cell| cell.chars().count() <= MAX_CELL) {
        return 0;
    }
    let equal = |cell: &&String| {
        let pairs = cells[0].chars().zip(cell.chars());
        pairs.take_while(|(a, b)| a == b).count()
    };
    let equal = cells.iter().map(equal).min();
    equal.map_or(0, |equal| equal.saturating_sub(20))
}

/// The rows of each list that the other lacks. Both lists are sorted.
fn differing_rows<'a>(
    old: &'a [Vec<String>],
    new: &'a [Vec<String>],
) -> (Vec<&'a Vec<String>>, Vec<&'a Vec<String>>) {
    let (mut left, mut right) = (old.iter().peekable(), new.iter().peekable());
    let (mut lost, mut gained) = (Vec::new(), Vec::new());
    loop {
        let order = match (left.peek(), right.peek()) {
            (None, None) => return (lost, gained),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (Some(a), Some(b)) => a.cmp(b),
        };
        match order {
            Ordering::Less => lost.extend(left.next()),
            Ordering::Greater => gained.extend(right.next()),
            Ordering::Equal => {
                left.next();
                right.next();
            }
        }
    }
}

/// The columns in which two lists of rows differ, or all of them when only the
/// combination of values differs.
fn differing_columns(old: &[&Vec<String>], new: &[&Vec<String>]) -> Vec<usize> {
    let column = |rows: &[&Vec<String>], i: usize| {
        let mut cells: Vec<String> = rows.iter().map(|row| row[i].clone()).collect();
        cells.sort_unstable();
        cells
    };
    let all: Vec<usize> = (0..old.first().map_or(0, |row| row.len())).collect();
    let differing = all.iter().filter(|i| column(old, **i) != column(new, **i));
    let differing: Vec<usize> = differing.copied().collect();
    if differing.is_empty() {
        all
    } else {
        differing
    }
}

/// What a change is about, and its old and new value, for display. Of several
/// rows with one key only those that differ are shown.
pub fn change_parts(a: &Analysis, change: &Change) -> (String, String, String) {
    match (&change.kind, &change.old, &change.new) {
        (Kind::Cell(column), Value::Cell(old), Value::Cell(new)) => {
            let start = first_shown(&[old, new]);
            let (old, new) = apart(cell_text(old, start), cell_text(new, start));
            (visible(&a.shared_columns[*column]), old, new)
        }
        (_, Value::Rows(old), Value::Rows(new)) => {
            let (old, new) = differing_rows(old, new);
            let columns = differing_columns(&old, &new);
            let start = |i: &usize| {
                let rows = old.iter().chain(&new);
                first_shown(&rows.map(|row| &row[*i]).collect::<Vec<_>>())
            };
            let starts: Vec<usize> = columns.iter().map(start).collect();
            let row = |row: &&Vec<String>| {
                let cells = columns.iter().zip(&starts);
                let cells = cells.map(|(i, start)| cell_text(&row[*i], *start));
                format!("({})", cells.collect::<Vec<_>>().join(", "))
            };
            let list = |rows: &[&Vec<String>]| {
                let shown: Vec<String> = rows.iter().take(MAX_KEYS).map(row).collect();
                let dots = if rows.len() > MAX_KEYS { " ..." } else { "" };
                shown.join(" ") + dots
            };
            let names = columns.iter().map(|i| visible(&a.shared_columns[*i]));
            let names = names.collect::<Vec<_>>().join(", ");
            let (old, new) = apart(list(&old), list(&new));
            (names, old, new)
        }
        (_, old, new) => {
            let rows = |value: &Value| match value {
                Value::Count(n) => plural(*n, "row"),
                _ => String::new(),
            };
            (kind_name(&change.kind).to_owned(), rows(old), rows(new))
        }
    }
}

/// Writes where an edit is and its lines, before and after.
fn write_hunk(out: &mut String, patch: &Patch, number: usize) {
    let hunk = &patch.hunks[number - 1];
    let _ = writeln!(out, "  #{number} {}", location(hunk));
    for line in diff_lines(hunk) {
        let _ = writeln!(out, "    {line}");
    }
}

/// Writes a heading and the edits of some groups. A group of several edits
/// gets a line of its own, because what is said holds for all of them together.
fn write_groups(out: &mut String, patch: &Patch, a: &Analysis, title: &str, groups: &[usize]) {
    if groups.is_empty() {
        return;
    }
    let _ = writeln!(out, "\n{title}");
    for group in groups {
        if a.groups[*group].len() > 1 {
            let _ = writeln!(out, "  together: {}", group_name(a, *group, "#"));
        }
        for number in numbers(a, &[*group]) {
            write_hunk(out, patch, number);
        }
    }
}

/// What a reader must know before the changes: what was not compared, and
/// whether the groups are only a guess. Each note has a title and a text.
/// `show` is how a column or a key is printed.
pub fn notes(a: &Analysis, show: fn(&str) -> String) -> Vec<(&'static str, String)> {
    let keys: Vec<&Key> = a.unstable_keys.iter().collect();
    let columns: Vec<String> = a.unstable_columns.iter().map(|c| show(c)).collect();
    let mut notes = Vec::new();
    if !columns.is_empty() {
        let title = "ignored columns, they differ between two runs of the same version";
        let others = match a.passing_columns {
            true => "; and every column that neither version prints",
            false => "",
        };
        notes.push((title, columns.join(", ") + others));
    }
    if !keys.is_empty() {
        let title = "ignored keys, they differ between two runs of the same version";
        let others = "; and every key that neither version prints";
        notes.push((title, key_list(a, &keys, show) + others));
    }
    if a.capped {
        let text = "the search for edits that only run together was cut short, so groups may be too large or incomplete; allow more with --max-runs";
        notes.push(("run limit too low", text.to_owned()));
    }
    notes
}

/// The trial runs that failed, as `only #3: ...` or `without #3: ...`. `show` is
/// how an error is printed.
pub fn failed_runs(a: &Analysis, mark: &str, show: fn(&str) -> String) -> Vec<String> {
    let line = |failure: &Failure| {
        let word = if failure.alone { "only" } else { "without" };
        let names = failure.hunks.iter().map(|i| format!("{mark}{}", i + 1));
        let names: Vec<String> = names.collect();
        format!("{word} {}: {}", names.join("+"), show(&failure.reason))
    };
    a.failures.iter().map(line).collect()
}

/// How much a section holds, as `1 column, 2 keys`.
pub fn section_size(columns: usize, keys: usize) -> String {
    let parts = [(columns, "column"), (keys, "key")];
    let parts = parts.into_iter().filter(|(n, _)| *n > 0);
    let parts: Vec<String> = parts.map(|(n, word)| plural(n, word)).collect();
    parts.join(", ")
}

/// The keys that each group acts on although they end up unchanged. `show` is
/// how a key is printed.
pub fn masked_keys(a: &Analysis, show: fn(&str) -> String) -> Vec<(usize, String)> {
    let of = |g: usize| -> Vec<&Key> {
        let entries = a.masked.iter().filter(|m| m.0 == g);
        entries.map(|m| &m.1).collect()
    };
    let groups = (0..a.groups.len()).map(|g| (g, of(g)));
    let groups = groups.filter(|(_, keys)| !keys.is_empty());
    let lists = groups.map(|(g, keys)| (g, key_list(a, &keys, show)));
    lists.collect()
}

/// The whole analysis as text, grouped by cause.
pub fn text(patch: &Patch, a: &Analysis) -> String {
    let mut out = summary(patch, a) + "\n";
    for (title, note) in notes(a, visible) {
        let _ = writeln!(out, "{title}: {note}");
    }
    let mut shown = BTreeSet::new();
    for section in by_cause(a) {
        let (first, keys) = first_keys(&section.changes);
        let title = heading(a, section.cause, "#");
        let size = section_size(section.columns.len(), keys);
        let _ = writeln!(out, "\n{title} ({size})");
        for number in numbers(a, &section.cause.groups()) {
            write_hunk(&mut out, patch, number);
            shown.insert(number);
        }
        for column in section.columns {
            let what = if column.added { "added" } else { "removed" };
            let _ = writeln!(out, "  column {}  {what}", visible(&column.name));
        }
        for change in first {
            let (what, old, new) = change_parts(a, change);
            let key = key_text(a, &change.key);
            let _ = match change.kind {
                Kind::Added => writeln!(out, "  {key}  added ({new})"),
                Kind::Removed => writeln!(out, "  {key}  removed ({old})"),
                Kind::Count => writeln!(out, "  {key}  {old} -> {new}"),
                _ => writeln!(out, "  {key}  {what}: {old} -> {new}"),
            };
        }
        if keys > MAX_KEYS {
            let _ = writeln!(out, "  and {}", plural(keys - MAX_KEYS, "more key"));
        }
    }
    write_groups(&mut out, patch, a, NO_EFFECT, &a.no_effect);
    write_groups(&mut out, patch, a, OVERRIDDEN, &a.overridden);
    write_groups(&mut out, patch, a, UNEXPLAINED, &a.unexplained);
    let masked = masked_keys(a, visible);
    if !masked.is_empty() {
        let _ = writeln!(out, "\n{MASKED}");
    }
    for (g, keys) in masked {
        let _ = writeln!(out, "  {}  {keys}", group_name(a, g, "#"));
        for number in numbers(a, &[g]) {
            if shown.insert(number) {
                write_hunk(&mut out, patch, number);
            }
        }
    }
    let failed = failed_runs(a, "#", visible);
    if !failed.is_empty() {
        let _ = writeln!(out, "\n{FAILED}");
        for line in failed.iter().take(MAX_LINES) {
            let _ = writeln!(out, "  {line}");
        }
        if failed.len() > MAX_LINES {
            let _ = writeln!(out, "  and {} more", failed.len() - MAX_LINES);
        }
    }
    out
}
