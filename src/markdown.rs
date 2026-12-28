//! Prints the analysis as GitHub Markdown, to paste into a pull request.
//!
//! All text from the script or its output stands in code spans or code blocks.
//! GitHub shows it there as it is: no links, no mentions, no HTML.

use crate::analyze::{Analysis, Change, Kind, Size};
use crate::hunks::{Hunk, Patch};
use crate::report::{self, Section};
use std::collections::BTreeSet;

/// What goes in front of the number of an edit. GitHub would turn `#3` into a
/// link to issue 3.
const MARK: &str = "edit ";
/// Most characters of the summary and the sections. A comment on GitHub holds
/// 65,536; the rest is for the line that says how much was left out.
const MAX_LENGTH: usize = 65_000;
/// Most characters printed of a line of code.
const MAX_LINE: usize = 500;
/// How much of what two lines share is printed before the first difference.
const SHARED: usize = 100;
/// Most backticks around a code span. Readers take a longer run for text.
const MAX_FENCE: usize = 80;

/// What the names of some groups mean.
const JOINED: &str = "Edits joined by + count as one: some of them do not run without the others.";
const NOT_MINIMAL: &str =
    "A group marked \"not minimal\" could be split: each part runs alone and can be left out.";
const NOT_CHECKED: &str =
    "Edits marked \"not checked\" are uncertain: the run limit was too low to check them.";

/// The length of the longest run of backticks.
fn backticks(text: &str) -> usize {
    let runs = text.split(|c| c != '`').map(str::len);
    runs.max().unwrap_or(0)
}

/// Text with control characters made visible. It is quoted when it is empty or
/// when its limits would be hard to see.
fn quoted(text: &str) -> String {
    let shown = report::visible(text);
    if shown.is_empty() || shown.trim() != shown {
        format!("\"{shown}\"")
    } else {
        shown
    }
}

/// Text as code in HTML, with every sign as a number. The comment before an `@`
/// keeps readers from making a link of an address.
fn html(text: &str) -> String {
    let number = |c: char| match c {
        '@' => "<!-- -->&#64;".to_owned(),
        _ if c.is_ascii_punctuation() => format!("&#{};", u32::from(c)),
        _ => c.to_string(),
    };
    let numbers: String = text.chars().map(number).collect();
    format!("<code>{numbers}</code>")
}

/// Text as a code span, or as HTML when it has too many backticks for one.
fn code(text: &str) -> String {
    let text = quoted(text);
    let fence = "`".repeat(backticks(&text) + 1);
    if fence.len() > MAX_FENCE {
        return html(&text);
    }
    let space = if text.starts_with('`') || text.ends_with('`') {
        " "
    } else {
        ""
    };
    format!("{fence}{space}{text}{space}{fence}")
}

/// Text as code inside a table, where a pipe needs a backslash even in a code
/// span. Readers disagree on a pipe that has a backslash in front already, so
/// such a text is written in HTML.
fn cell(text: &str) -> String {
    if text.contains("\\|") {
        html(&quoted(text))
    } else {
        code(text).replace('|', "\\|")
    }
}

/// Starts with a capital letter.
fn sentence(text: &str) -> String {
    let mut rest = text.chars();
    let first = rest.next().map(|c| c.to_ascii_uppercase());
    first.into_iter().chain(rest).collect()
}

/// The title of a section.
fn heading(title: &str) -> String {
    format!("\n### {}\n", sentence(title))
}

/// The lines of an edit before and after. Long lines are cut; when one line
/// replaces another, the place where they start to differ stays visible.
fn code_lines(hunk: &Hunk) -> Vec<String> {
    let lines = report::diff_lines(hunk);
    let texts: Vec<Vec<char>> = lines.iter().map(|l| l.chars().skip(2).collect()).collect();
    let start = match (hunk.old_lines.len(), hunk.new_lines.len()) {
        (1, 1) if texts.iter().any(|text| text.len() > MAX_LINE) => {
            let equal = texts[0].iter().zip(&texts[1]).take_while(|(a, b)| a == b);
            equal.count().saturating_sub(SHARED)
        }
        _ => 0,
    };
    let before = if start > 0 { "... " } else { "" };
    let cut = |(line, text): (&String, &Vec<char>)| {
        let part: String = text.iter().skip(start).take(MAX_LINE).collect();
        let after = if text.len() > start + MAX_LINE {
            " ..."
        } else {
            ""
        };
        format!("{}{before}{part}{after}", &line[..2])
    };
    lines.iter().zip(&texts).map(cut).collect()
}

/// Where an edit is, and its lines in a block. The fence is longer than any
/// run of backticks in the lines. A binary file has no lines to show.
fn edit(patch: &Patch, number: usize) -> String {
    let hunk = &patch.hunks[number - 1];
    let place = match hunk.path.as_str() {
        "" => report::location(hunk),
        _ => code(&report::location(hunk)),
    };
    let title = format!("\nEdit {number}, {place}\n");
    let lines = code_lines(hunk).join("\n");
    if lines.is_empty() {
        return title;
    }
    let fence = "`".repeat(backticks(&lines).max(2) + 1);
    format!("{title}\n{fence}diff\n{lines}\n{fence}\n")
}

/// One row of a table.
fn row(cells: impl Iterator<Item = String>) -> String {
    cells.fold("|".to_owned(), |row, cell| format!("{row} {cell} |")) + "\n"
}

/// The changes as a table, with one column for each key column.
fn table(a: &Analysis, changes: &[&Change]) -> String {
    let words = ["What changed", "Before", "After"].map(str::to_owned);
    let names = a.key_columns.iter().map(|name| cell(name));
    let rule = std::iter::repeat_n("---".to_owned(), a.key_columns.len() + words.len());
    let mut out = format!("\n{}{}", row(names.chain(words)), row(rule));
    for change in changes {
        let (what, old, new) = report::change_parts(a, change);
        let key = change.key.iter().map(|v| cell(&report::key_cell(v)));
        let parts = match change.kind {
            Kind::Added => ["added".to_owned(), old, new],
            Kind::Removed => ["removed".to_owned(), old, new],
            Kind::Count => ["number of rows".to_owned(), old, new],
            Kind::Cell(_) | Kind::Rows => [cell(&what), cell(&old), cell(&new)],
        };
        out += &row(key.chain(parts));
    }
    out
}

/// Several edits, one after the other.
fn edits(patch: &Patch, numbers: impl IntoIterator<Item = usize>) -> String {
    let edits = numbers.into_iter().map(|number| edit(patch, number));
    edits.collect()
}

/// A title and the edits of some groups. A group of several edits is named,
/// because what the title says holds for all of them together.
fn groups(patch: &Patch, a: &Analysis, title: &str, groups: &[usize]) -> String {
    let mut out = heading(title);
    for group in groups {
        if a.groups[*group].len() > 1 {
            out += &format!("\nTogether: {}\n", report::group_name(a, *group, MARK));
        }
        out += &edits(patch, report::numbers(a, &[*group]));
    }
    out
}

/// One cause: its edits, the columns it removed or added, and the first keys it
/// changed.
fn cause(patch: &Patch, a: &Analysis, section: &Section) -> String {
    let (shown, keys) = report::first_keys(&section.changes);
    let title = report::heading(a, section.cause, MARK);
    let size = report::section_size(section.columns.len(), keys);
    let mut out = heading(&format!("{title} ({size})"));
    out += &edits(patch, report::numbers(a, &section.cause.groups()));
    for (title, added) in [("Columns removed", false), ("Columns added", true)] {
        let columns = section.columns.iter().filter(|c| c.added == added);
        let names: Vec<String> = columns.map(|c| code(&c.name)).collect();
        if !names.is_empty() {
            out += &format!("\n{title}: {}\n", names.join(", "));
        }
    }
    if keys > 0 {
        out += &table(a, &shown);
    }
    if keys > report::MAX_KEYS {
        let more = report::plural(keys - report::MAX_KEYS, "more key");
        out += &format!("\nand {more}\n");
    }
    out
}

/// A list with a bullet before each item, or nothing without items.
fn bullets(items: impl Iterator<Item = String>) -> String {
    let items: String = items
        .map(|item| format!("- {}\n", sentence(&item)))
        .collect();
    if items.is_empty() {
        items
    } else {
        format!("\n{items}")
    }
}

/// The keys on which edits cancel out, then the lines of those edits that no
/// cause above has shown.
fn masked(patch: &Patch, a: &Analysis) -> String {
    let keys = report::masked_keys(a, code);
    let line = |(g, keys): &(usize, String)| format!("{}: {keys}", report::group_name(a, *g, MARK));
    let causes = report::by_cause(a).into_iter();
    let shown: BTreeSet<usize> = causes
        .flat_map(|section| report::numbers(a, &section.cause.groups()))
        .collect();
    let groups: Vec<usize> = keys.iter().map(|(g, _)| *g).collect();
    let hidden = report::numbers(a, &groups).into_iter();
    let hidden = hidden.filter(|number| !shown.contains(number));
    heading(report::MASKED) + &bullets(keys.iter().map(line)) + &edits(patch, hidden)
}

/// The trial runs that failed, with their errors.
fn failed(a: &Analysis) -> String {
    let mut lines = report::failed_runs(a, MARK, code);
    if lines.len() > report::MAX_LINES {
        let more = lines.split_off(report::MAX_LINES).len();
        lines.push(format!("and {more} more"));
    }
    heading(report::FAILED) + &bullets(lines.into_iter())
}

/// Whether the report names a group of this size, and so has the words that go
/// with it. Of a single edit that is unexplained it only gives the number.
fn is_named(a: &Analysis, size: Size) -> bool {
    let mut groups = (0..a.groups.len()).filter(|g| a.sizes[*g] == size);
    groups.any(|g| a.groups[g].len() > 1 || !a.unexplained.contains(&g))
}

/// The summary, and what a reader who does not know the tool needs.
fn intro(patch: &Patch, a: &Analysis) -> String {
    let mut out = format!("**{}**\n", report::summary(patch, a));
    if a.runs > 0 {
        let names: Vec<String> = a.key_columns.iter().map(|name| code(name)).collect();
        out += "\nhunkblame ran the code with each edit applied alone and with each edit left ";
        out += "out, to find which edit changed which row. ";
        out += &format!("Rows are matched by {}.\n", names.join(", "));
    }
    let joined = a.groups.iter().any(|group| group.len() > 1);
    let signs = [
        (joined, JOINED),
        (is_named(a, Size::Splittable), NOT_MINIMAL),
        (is_named(a, Size::Unchecked), NOT_CHECKED),
    ];
    let signs = signs.into_iter().filter(|(used, _)| *used);
    let signs: Vec<&str> = signs.map(|(_, meaning)| meaning).collect();
    if !signs.is_empty() {
        out += &format!("\n{}\n", signs.join(" "));
    }
    out
}

/// How long GitHub may find a text: a pasted line break can count twice, and a
/// character outside the basic plane too.
fn length(text: &str) -> usize {
    text.encode_utf16().count() + text.matches('\n').count()
}

/// Puts the report together. The first section that no longer fits is left out
/// with all that follow, which matter less, and their number is given.
fn join(intro: String, sections: impl Iterator<Item = String>) -> String {
    let mut used = length(&intro);
    let mut out = intro;
    let mut left_out = 0;
    for section in sections {
        used += length(&section);
        if used <= MAX_LENGTH {
            out += &section;
        } else {
            left_out += 1;
        }
    }
    if left_out > 0 {
        let sections = report::plural(left_out, "more section");
        out += &format!("\n**{sections} left out**, because a comment on GitHub holds at most ");
        out += "65,536 characters. The report without `--format md` has everything.\n";
    }
    out
}

/// The whole analysis as Markdown, in the order of the text report. Further
/// lists have their place at the end.
pub fn markdown(patch: &Patch, a: &Analysis) -> String {
    let notes = report::notes(a, code).into_iter();
    let notes = bullets(notes.map(|(title, text)| format!("{title}: {text}")));
    let causes = report::by_cause(a).into_iter();
    let causes = causes.map(|section| cause(patch, a, &section));
    let others = [
        (!a.no_effect.is_empty()).then(|| groups(patch, a, report::NO_EFFECT, &a.no_effect)),
        (!a.overridden.is_empty()).then(|| groups(patch, a, report::OVERRIDDEN, &a.overridden)),
        (!a.unexplained.is_empty()).then(|| groups(patch, a, report::UNEXPLAINED, &a.unexplained)),
        (!a.masked.is_empty()).then(|| masked(patch, a)),
        (!a.failures.is_empty()).then(|| failed(a)),
    ];
    let sections = std::iter::once(notes).chain(causes);
    join(
        intro(patch, a),
        sections.chain(others.into_iter().flatten()),
    )
}
