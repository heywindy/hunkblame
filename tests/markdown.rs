//! The Markdown report: its layout, and data that GitHub would turn into links,
//! mentions, HTML or broken tables if it stood outside code.

mod common;

use common::{fails_with, hunkblame, workspace, RUN};
use std::path::Path;
use std::process::{Command, Output};

/// Prints the script, so that the script itself is the output.
const CAT: &str = "cat {file}";
const OLD: &str = "select id, customer, amount
from orders
where status = 'paid'
  and amount >= 0
  and country <> 'XX'
  and id > 0
order by id;
";
const NEW: &str = "select id, trim(customer) as customer, amount
from orders
where status in ('paid', 'settled')
  and amount >= 0
  and country <> 'TEST'
  and id > 0
  and customer <> 'em'
order by id;
";

/// Runs the binary in `dir` on two files and returns the Markdown report.
fn compare(dir: &Path, old: &str, new: &str, key: &str, run: &str) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_hunkblame"))
        .args([old, new, "--key", key, "--run", run, "--format", "md"])
        .current_dir(dir)
        .output()
        .unwrap();
    changed(out)
}

/// The report of a run that is expected to find changes.
fn changed(out: Output) -> String {
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "stderr: {stderr}");
    String::from_utf8(out.stdout).unwrap()
}

/// The Markdown report of two versions of a script.
fn markdown(old: &str, new: &str, run: &str) -> String {
    let dir = workspace(old, new);
    compare(dir.path(), "old.sql", "new.sql", "id", run)
}

/// How many backticks a text starts with.
fn ticks(text: &str) -> usize {
    text.len() - text.trim_start_matches('`').len()
}

/// Where the next run of exactly `count` backticks starts.
fn closing(text: &str, count: usize) -> Option<usize> {
    let mut at = 0;
    while let Some(next) = text[at..].find('`') {
        let run = ticks(&text[at + next..]);
        if run == count {
            return Some(at + next);
        }
        at += next + run;
    }
    None
}

/// What is left of a report without its code blocks and code spans.
fn outside_code(report: &str) -> String {
    let mut prose = String::new();
    let mut fence = 0;
    for line in report.lines() {
        let count = ticks(line);
        if fence > 0 {
            if count >= fence && line.len() == count {
                fence = 0;
            }
            continue;
        }
        if count >= 3 {
            fence = count;
            continue;
        }
        let mut rest = line;
        while let Some(start) = rest.find('`') {
            let count = ticks(&rest[start..]);
            let code = &rest[start + count..];
            let end = closing(code, count).unwrap_or_else(|| panic!("open code span: {line}"));
            prose.push_str(&rest[..start]);
            rest = &code[end + count..];
        }
        prose.push_str(rest);
        prose.push('\n');
    }
    assert_eq!(fence, 0, "open code block:\n{report}");
    prose
}

/// Whether a `#` with a number after it stands in a text.
fn has_issue_number(text: &str) -> bool {
    let mut after = text.split('#').skip(1);
    after.any(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
}

#[test]
fn the_whole_report() {
    let expected = "**2 changes, 4 edits, 12 runs**

hunkblame ran the code with each edit applied alone and with each edit left out, to find which edit changed which row. Rows are matched by `id`.

### Because of edit 2 (1 key)

Edit 2, `new.sql:3`

```diff
- where status = 'paid'
+ where status in ('paid', 'settled')
```

| `id` | What changed | Before | After |
| --- | --- | --- | --- |
| `3` | added | 0 rows | 1 row |

### Because of edit 3 (1 key)

Edit 3, `new.sql:5`

```diff
-   and country <> 'XX'
+   and country <> 'TEST'
```

| `id` | What changed | Before | After |
| --- | --- | --- | --- |
| `6` | removed | 1 row | 0 rows |

### No effect on the compared rows and columns, applied alone or left out (row order is not compared)

Edit 1, `new.sql:1`

```diff
- select id, customer, amount
+ select id, trim(customer) as customer, amount
```

### Masked: these keys end up unchanged only because edits cancel out

- Edit 2: `id=5`
- Edit 4: `id=5`

Edit 4, `new.sql:7`

```diff
+   and customer <> 'em'
```
";
    assert_eq!(markdown(OLD, NEW, RUN), expected);
}

#[test]
fn format_and_json_options() {
    let dir = workspace(OLD, NEW);
    let run = |extra: &[&str]| hunkblame(dir.path(), RUN, extra);
    assert_eq!(run(&["--format", "json"]).stdout, run(&["--json"]).stdout);
    assert_eq!(run(&["--format", "text"]).stdout, run(&[]).stdout);
    assert!(String::from_utf8_lossy(&run(&[]).stdout).contains("because of #2"));
    fails_with(&run(&["--json", "--format", "md"]), "cannot be used with");
    fails_with(&run(&["--format", "json", "--json"]), "cannot be used with");
    fails_with(&run(&["--format", "html"]), "invalid value");
    let dir = workspace(OLD, &OLD.replace("id > 0", "id > -1"));
    let out = hunkblame(dir.path(), RUN, &["--format", "md"]);
    assert_eq!(out.status.code(), Some(0));
    let dir = workspace(OLD, OLD);
    let out = hunkblame(dir.path(), RUN, &["--format", "md"]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(out.stdout, b"**0 changes, 0 edits, 0 runs**\n");
}

/// Puts lines that no edit touches between the lines of a script, so that each
/// changed line is an edit of its own.
fn spaced(lines: &[&str]) -> String {
    lines.join("\n#\n") + "\n"
}

/// Turns a Markdown report of simple data back into the lines of the text
/// report. A line it does not know is an error.
fn as_text(report: &str) -> Vec<String> {
    let numbers = |line: String| {
        let marks = (1..=64).rev();
        marks.fold(line, |line, n| {
            line.replace(&format!("edit {n}"), &format!("#{n}"))
        })
    };
    let small = |line: &str| {
        let (first, rest) = line.split_at(1);
        numbers(first.to_lowercase() + rest)
    };
    let mut lines = Vec::new();
    let mut names = Vec::new();
    let (mut in_code, mut in_section) = (false, false);
    for line in report.lines().filter(|line| !line.is_empty()) {
        let bare = line.replace('`', "");
        if line.starts_with("```") {
            in_code = !in_code;
        } else if in_code {
            lines.push(format!("    {line}"));
        } else if let Some(title) = bare.strip_prefix("### ") {
            in_section = true;
            lines.push(small(title));
        } else if bare.starts_with("Edit ") {
            lines.push("  ".to_owned() + &small(&bare).replacen(", ", " ", 1));
        } else if let Some((kind, columns)) = bare
            .strip_prefix("Columns ")
            .and_then(|l| l.split_once(": "))
        {
            let columns = columns.split(", ");
            lines.extend(columns.map(|column| format!("  column {column}  {kind}")));
        } else if let Some(row) = bare.strip_prefix("| ") {
            let cells: Vec<&str> = row.trim_end_matches(" |").split(" | ").collect();
            let (key, change) = cells.split_at(cells.len() - 3);
            let change = match change {
                ["What changed", "Before", "After"] => {
                    names = key.iter().map(|name| name.to_string()).collect();
                    continue;
                }
                ["---", ..] => continue,
                ["added", "0 rows", new] => format!("added ({new})"),
                ["removed", old, "0 rows"] => format!("removed ({old})"),
                ["number of rows", old, new] => format!("{old} -> {new}"),
                [what, old, new] => format!("{what}: {old} -> {new}"),
                _ => panic!("{line}"),
            };
            let key = names
                .iter()
                .zip(key)
                .map(|(name, value)| format!("{name}={value}"));
            lines.push(format!(
                "  {}  {change}",
                key.collect::<Vec<_>>().join(", ")
            ));
        } else if let Some(item) = bare.strip_prefix("- ") {
            let item = small(item);
            lines.push(match in_section {
                true if item.starts_with('#') => format!("  {}", item.replacen(": ", "  ", 1)),
                true => format!("  {item}"),
                false => item,
            });
        } else if let Some(group) = bare.strip_prefix("Together: ") {
            lines.push(format!("  together: {}", small(group)));
        } else if bare.starts_with("and ") {
            lines.push(format!("  {bare}"));
        } else if let Some(summary) = bare.strip_prefix("**") {
            lines.push(summary.trim_end_matches("**").to_owned());
        } else {
            let known = [
                "hunkblame ran the code",
                "Edits joined by +",
                "Edits marked",
            ];
            assert!(known.iter().any(|start| bare.starts_with(start)), "{line}");
        }
    }
    lines
}

/// The lines of a text report. Under "masked" the Markdown report first lists
/// all keys and then the edits, so the lines there are put in that order.
fn text_lines(text: &str) -> Vec<&str> {
    let mut lines: Vec<&str> = text.lines().filter(|line| !line.is_empty()).collect();
    let mut sections = lines.split_mut(|line| !line.starts_with(' '));
    let has_keys = |section: &[&str]| section.first().is_some_and(|line| is_masked_key(line));
    if let Some(masked) = sections.find(|section| has_keys(section)) {
        masked.sort_by_key(|line| !is_masked_key(line));
    }
    lines
}

/// Whether a line of a text report is one such as `  #3  id=5`.
fn is_masked_key(line: &str) -> bool {
    line.starts_with("  #") && line[2..].contains("  ")
}

/// Checks that both reports say the same in the same order, and that `parts`
/// are among it. Returns the Markdown report.
fn same_as_text(old: &str, new: &str, key: &str, run: &str, limit: &str, parts: &[&str]) -> String {
    let dir = workspace(old, new);
    let report = |format: &str| {
        let _ = std::fs::remove_file(dir.path().join("n"));
        let out = Command::new(env!("CARGO_BIN_EXE_hunkblame"))
            .args(["old.sql", "new.sql", "--key", key, "--run", run])
            .args(["--max-runs", limit, "--format", format])
            .current_dir(dir.path())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.code() < Some(2), "stderr: {stderr}");
        String::from_utf8(out.stdout).unwrap()
    };
    let (text, markdown) = (report("text"), report("md"));
    for part in parts {
        assert!(text.contains(part), "no {part} in\n{text}");
    }
    assert_eq!(as_text(&markdown), text_lines(&text), "{markdown}");
    assert!(!has_issue_number(&markdown), "{markdown}");
    markdown
}

#[test]
fn says_what_the_text_report_says_about_causes() {
    let parts = ["because of #2 (1 key)", "no effect", "masked", "  #4  id=5"];
    same_as_text(OLD, NEW, "id", RUN, "300", &parts);
    let old = "select id, amount from orders\nwhere country = 'VN'\n  and status = 'paid';\n";
    let new = old.replace("VN", "JP").replace("'paid'", "'settled'");
    let parts = [
        "any one is enough: #1 or #2 (2 keys)",
        "needs all of: #1 and #2 (1 key)",
    ];
    same_as_text(old, &new, "id", RUN, "300", &parts);
    let old = "select id,\n  amount as net\nfrom orders\nwhere id < 3;\n";
    let new = "with fee as (select 5 as fee)\nselect id,\n  amount - fee as net\nfrom orders\njoin fee\nwhere id < 3;\n";
    let run = format!("{RUN} 2>/dev/null || {{ echo 'no such table: fee' >&2; exit 1; }}");
    let parts = [
        "because of #1+#2+#3 (2 keys)",
        "trial runs that failed\n  only #",
        ": no such table: fee",
    ];
    same_as_text(old, new, "id", &run, "300", &parts);
    let old = spaced(&["a=0", "b=0", "c=0", "echo id,v; echo 1,$((a+b+c >= 2))"]);
    let parts = ["mixed: no edit is enough alone, and none is needed (1 key)"];
    same_as_text(
        &old,
        &old.replace("=0\n", "=1\n"),
        "id",
        "sh {file}",
        "300",
        &parts,
    );
    let old = spaced(&[
        "a=0",
        "b=0",
        "c=0",
        "echo id,v; echo 1,$((a || b + c == 2))",
    ]);
    let parts = ["mixed: enough alone: #1; needed: none (1 key)"];
    same_as_text(
        &old,
        &old.replace("=0\n", "=1\n"),
        "id",
        "sh {file}",
        "300",
        &parts,
    );
    let old = spaced(&["x=10", "y=$x", "echo id,v; echo 1,$y"]);
    let new = old.replace("=10", "=20").replace("=$x", "=30");
    same_as_text(&old, &new, "id", "sh {file}", "300", &["overridden: "]);
}

#[test]
fn says_what_the_text_report_says_about_groups_and_masked_edits() {
    let old = "with a as (select 1 as id)\nselect id\nfrom a\n;\n";
    let new = old.replace("with a", "with b").replace("from a", "from b");
    let run = format!("{RUN} 2>/dev/null || {{ echo 'no such table' >&2; exit 1; }}");
    let parts = [
        "\nno effect",
        "\n  together: #1+#2\n  #1 ",
        "  only #1: no such table\n",
    ];
    same_as_text(old, &new, "id", &run, "300", &parts);
    let old = "select 1 as id, 5\n+ 0\nas v\n;\n";
    let new = "select 1 as id, 5\n+ 3\n+ 0\n- 3\nas v\n;\n";
    let parts = [
        "  #1  id=1\n  #1 new.sql:2\n    + + 3\n",
        "  #2  id=1\n  #2 new.sql:4\n",
    ];
    same_as_text(old, new, "id", RUN, "300", &parts);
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
    let run = "sh {file} 2>/dev/null || { echo 'not set' >&2; exit 2; }";
    let parts = ["because of #1+#2+#4 (not minimal) (1 key)"];
    same_as_text(&old, &new, "id", run, "300", &parts);
}

#[test]
fn says_what_the_text_report_says_about_columns_and_notes() {
    let old = spaced(&[
        "h=a",
        "v=1",
        "echo id,$h,c; echo 1,$(echo $h | tr a-z 5),$v",
    ]);
    let new = old.replace("=a", "=b,d").replace("=1", "=2");
    let parts = [
        "(3 columns)",
        "column a  removed",
        "column b  added",
        "column d  added",
    ];
    same_as_text(&old, &new, "id", "sh {file}", "300", &parts);
    let old = spaced(&[
        "v=5",
        "echo id,v,w; echo 1,$n,2; echo 2,1,$v; for i in 1 2 3 4 5 6 7; do echo $n$i,1,1; done",
    ]);
    let run = "n=$(cat n 2>/dev/null || echo 10); n=$((n + 1)); echo $n > n; export n; sh {file}";
    let parts = [
        "ignored columns, they differ between two runs of the same version: v\n",
        "ignored keys, ",
        "; and ",
    ];
    same_as_text(&old, &old.replace("v=5", "v=6"), "id", run, "300", &parts);
    let run = "sh {file} 2>/dev/null || { echo 'not set' >&2; exit 2; }";
    let pairs = |first: &str, second: &str| -> String {
        let pair = |i: usize| format!("{first}\n#\n{second}\n#\n").replace('N', &i.to_string());
        (1..=21).map(pair).collect::<String>() + "echo id; echo 1\n"
    };
    let (old, new) = (pairs("true", "true"), pairs("mN=1", ": ${mN?}"));
    same_as_text(
        &old,
        &new,
        "id",
        run,
        "300",
        &["trial runs that failed", "\n  and 1 more\n"],
    );
}

/// Four edits that each set a variable. The script fails for the combinations
/// in `bad`, and the limit of runs is the lowest possible one.
#[test]
fn says_what_the_text_report_says_when_the_run_limit_is_too_low() {
    let joined = "Edits joined by + count as one: some of them do not run without the others.";
    let split =
        " A group marked \"not minimal\" could be split: each part runs alone and can be left out.";
    let unchecked =
        "Edits marked \"not checked\" are uncertain: the run limit was too low to check them.";
    let each = "for v in $a $b $c $d; do echo $((i += 1)),$v; done";
    let cases = [
        (
            "1110|1011",
            each,
            "\nbecause of #1+#2+#3+#4 (not minimal) (4 keys)\n",
            format!("{joined}{split}"),
        ),
        (
            "1110",
            each,
            "\nmixed: enough alone: #1; needed: #1, #4 (not checked) (1 key)\n",
            unchecked.to_owned(),
        ),
        (
            "0100|1000|1100|1001",
            "echo 1,1",
            "\n  together: #1+#2 (not checked)\n  #1 ",
            format!("{joined} {unchecked}"),
        ),
        (
            "0001",
            "echo 1,1",
            " to find out why\n  #4 ",
            "- Run limit too low: ".to_owned(),
        ),
    ];
    for (bad, rows, part, meaning) in cases {
        let last =
            format!("case $a$b$c$d in {bad}) echo bad >&2; exit 3;; esac; echo id,v; {rows}");
        let old = spaced(&["a=0", "b=0", "c=0", "d=0", &last]);
        let new = old.replace("=0\n", "=1\n");
        let parts = ["\nrun limit too low: ", part];
        let report = same_as_text(&old, &new, "id", "sh {file}", "12", &parts);
        let line = report.lines().nth(4).unwrap();
        assert!(line.starts_with(&meaning), "{report}");
        assert_eq!(
            report.matches("\"not ").count(),
            meaning.matches("\"not ").count()
        );
    }
}

#[test]
fn says_what_the_text_report_says_about_rows() {
    let old = [
        "1,a,1,x", "2,a,1,x", "4,a,1,x", "5,a,1,x", "5,a,2,x", "6,a,1,x", "7,a,1,x",
    ];
    let new = [
        "1,a,2,y", "3,a,1,x", "4,a,1,x", "4,a,1,x", "5,a,1,x", "5,a,3,x", "6,a,2,x", "7,a,2,x",
    ];
    let script = |rows: &[&str], end: &str| {
        let rows = rows.iter().map(|row| format!("{row} {end}\n"));
        "k,l,v,w\n".to_owned() + &rows.collect::<String>()
    };
    let parts = [
        "  k=1, l=a  v: 1 -> 2\n  k=1, l=a  w: x -> y\n",
        "  k=2, l=a  removed (1 row)\n",
        "  k=3, l=a  added (1 row)\n",
        "  k=4, l=a  1 row -> 2 rows\n",
        "  k=5, l=a  v: (2) -> (3)\n",
        "  and 2 more keys\n",
    ];
    let (old, new) = (script(&old, "# old"), script(&new, "# new"));
    same_as_text(&old, &new, "k,l", "sed 's/ #.*//' {file}", "300", &parts);
    let old: String = (0..30).map(|i| format!("{i},a\n")).collect();
    let new = old.replace('a', "b") + "30,b\n31,b\n";
    let run = "echo id,v; cat {file}";
    let parts = [
        "    - ... 10 more lines\n",
        "    + ... 12 more lines\n",
        "  and 27 more keys\n",
    ];
    same_as_text(&old, &new, "id", run, "300", &parts);
    let old = "id,v\n1,a\n2,b\n";
    same_as_text(
        old,
        "id,v\n1,a\n",
        "id",
        CAT,
        "300",
        &["  #1 new.sql (old line 3)\n"],
    );
    same_as_text(old, old, "id", CAT, "300", &["0 changes, 0 edits, 0 runs"]);
}

#[test]
fn edits_are_never_called_by_a_bare_number_sign() {
    let report = markdown(OLD, NEW, RUN);
    assert!(!has_issue_number(&report), "{report}");
    let dir = workspace(OLD, NEW);
    let text = hunkblame(dir.path(), RUN, &[]).stdout;
    assert!(has_issue_number(&String::from_utf8(text).unwrap()));
}

#[test]
fn names_links_and_hashes_stay_in_code() {
    let bad = "@octocat #3 https://a.example www.a.example 6121302ff <b>x</b> *y* $z$";
    let head = format!("{bad},{bad} v,time {bad}");
    let old = format!("{head},gone {bad}\n1 {bad},{bad},PID,0\nPID {bad},0,0,0\n2 {bad},0,0,0\n");
    let new = format!("{head},born {bad}\n1 {bad},2 {bad},PID,0\nPID {bad},0,0,0\n");
    let dir = workspace("", "");
    let (before, after) = (
        "old @octocat #3.csv",
        "new @octocat #3 <b> www.a.example.csv",
    );
    std::fs::write(dir.path().join(before), old).unwrap();
    std::fs::write(dir.path().join(after), new).unwrap();
    let report = compare(dir.path(), before, after, bad, "sed \"s/PID/$$/\" {file}");
    for part in [
        "gone",
        "born",
        "time",
        "| `1 ",
        "| `2 ",
        "Ignored keys",
        "<b> www.a.example.csv",
    ] {
        assert!(report.contains(part), "no {part} in\n{report}");
    }
    let prose = outside_code(&report);
    for sign in [
        "@", "#3", "http", "www", "6121302", "<", "*y", "$", "octocat",
    ] {
        assert!(!prose.contains(sign), "{sign} in\n{prose}\nof\n{report}");
    }
}

#[test]
fn awkward_values_stay_in_their_cell() {
    let cases = [
        ("x|y", r"`x\|y`"),
        ("a`b", "``a`b``"),
        ("a`b``c", "```a`b``c```"),
        ("`", "`` ` ``"),
        ("`a|", r"`` `a\| ``"),
        ("<b>x</b>", "`<b>x</b>`"),
        ("</td>", "`</td>`"),
        (" x ", "`\" x \"`"),
        ("x ", "`\"x \"`"),
        ("   ", "`\"   \"`"),
        ("", "`\"\"`"),
        ("x\ny", r#"`"x\ny"`"#),
        ("x\r\ny", r#"`"x\r\ny"`"#),
        (r"C:\", r"`C:\`"),
        (r"a\|b", "<code>a&#92;&#124;b</code>"),
        (r"<i>\|", "<code>&#60;i&#62;&#92;&#124;</code>"),
        (r"a@b\|", "<code>a<!-- -->&#64;b&#92;&#124;</code>"),
    ];
    for (value, shown) in cases {
        let quoted = value.replace('"', "\"\"");
        let new = format!("id,v\n1,\"{quoted}\"\n");
        let report = markdown("id,v\n1,old\n", &new, CAT);
        let line = format!("\n| `1` | `v` | `old` | {shown} |\n");
        assert!(report.ends_with(&line), "no {line} in\n{report}");
        let old = format!("id,v\n\"{quoted}\",0\n");
        let report = markdown(&old, &old.replace(",0", ",1"), CAT);
        let line = format!("\n| {shown} | `v` | `0` | `1` |\n");
        assert!(report.ends_with(&line), "no {line} in\n{report}");
    }
}

#[test]
fn awkward_names_stay_visible_and_on_their_line() {
    let dir = workspace("", "");
    let old = "id,,\"x\ny\",\" z\"\n1,a,b,c\n";
    let new = "id,,\"v\nw\",\"z \"\n1,b,b,c\n2,b,b,c\n";
    std::fs::write(dir.path().join("old"), old).unwrap();
    std::fs::write(dir.path().join("new\n### x"), new).unwrap();
    let report = compare(dir.path(), "old", "new\n### x", "id", CAT);
    for line in [
        r"Edit 1, `new\n### x:1`",
        r#"Columns removed: `x\ny`, `" z"`"#,
        r#"Columns added: `v\nw`, `"z "`"#,
        r#"| `1` | `""` | `a` | `b` |"#,
    ] {
        assert!(
            report.contains(&format!("\n{line}\n")),
            "no {line} in\n{report}"
        );
    }
}

#[test]
fn the_errors_of_trial_runs_stay_in_code() {
    let old = spaced(&["true", "v=1", "echo id,v; echo 1,$v"]);
    let new = old.replace("true", "w=2").replace("v=1", "v=${w?}");
    let run = "sh {file} 2>/dev/null || { echo '@octocat: `w` | #3' >&2; exit 1; }";
    let report = markdown(&old, &new, run);
    let list = "\n### Trial runs that failed\n\n- Only edit 2: ``@octocat: `w` | #3``\n";
    assert!(report.contains(list), "{report}");
}

#[test]
fn too_many_backticks_for_a_code_span() {
    let head = |count: usize| format!("id,v{}|a@b\n1,2\n", "`".repeat(count));
    let report = markdown(&head(79), &head(80), CAT);
    let fence = "`".repeat(80);
    let short = format!("\nColumns removed: {fence}v{}|a@b{fence}\n", &fence[1..]);
    assert!(report.contains(&short), "{report}");
    let long = format!("v{}&#124;a<!-- -->&#64;b", "&#96;".repeat(80));
    let long = format!("\nColumns added: <code>{long}</code>\n");
    assert!(report.ends_with(&long), "{report}");
}

#[test]
fn a_pipe_has_no_backslash_outside_tables() {
    let dir = workspace("", "");
    std::fs::write(dir.path().join("a|b.csv"), "k|1,v|w\n1,a\n").unwrap();
    std::fs::write(dir.path().join("c|d.csv"), "k|1,v,n|m\n").unwrap();
    let report = compare(dir.path(), "a|b.csv", "c|d.csv", "k|1", CAT);
    assert!(report.contains("Rows are matched by `k|1`."), "{report}");
    assert!(report.contains("Edit 1, `c|d.csv:1`\n"), "{report}");
    assert!(report.contains("| `k\\|1` | What changed"), "{report}");
    for line in ["Columns removed: `v|w`", "Columns added: `v`, `n|m`"] {
        assert!(report.contains(&format!("\n{line}\n")), "{report}");
    }
}

#[test]
fn a_fence_is_longer_than_any_in_the_script() {
    for (inside, fence) in [("``", "```"), ("```", "````"), ("`````", "``````")] {
        let old = format!("select id, 1 as v -- {inside}sql\nfrom orders where id = 1;\n");
        let report = markdown(&old, &old.replace("1 as v", "2 as v"), RUN);
        let block = format!(
            "\n{fence}diff\n- select id, 1 as v -- {inside}sql\n+ select id, 2 as v -- {inside}sql\n{fence}\n"
        );
        assert!(report.contains(&block), "no {block} in\n{report}");
        outside_code(&report);
    }
}

#[test]
fn at_most_five_keys_and_how_many_more() {
    let rows = |v: usize, n: usize| -> String {
        let rows = (1..=n).map(|i| format!("{i},{v}\n"));
        "id,v\n".to_owned() + &rows.collect::<String>()
    };
    let run = "sed 's/^#.*//' {file} | tr -s '\\n'";
    for (n, more) in [
        (5, ""),
        (6, "\nand 1 more key\n"),
        (7, "\nand 2 more keys\n"),
    ] {
        let new = rows(2, n) + "3,3\n";
        let report = markdown(
            &(rows(1, n) + "3,3\n"),
            &new.replace("id,v\n", "id,v\n\n"),
            run,
        );
        let last = format!("| `5` | `v` | `1` | `2` |\n{more}");
        assert!(report.contains(&format!("({n} keys)")), "{report}");
        assert!(report.ends_with(&last), "no {last} in\n{report}");
    }
}

#[test]
fn a_long_report_fits_in_a_comment() {
    let script = |mark: &str, rows: usize| -> String {
        let block = |i: usize| {
            let row = |j: usize| format!("{i}-{j},{mark}{}\n", "é😀".repeat(100));
            (0..rows).map(row).collect::<String>() + &format!("same{i},0\n")
        };
        "id,v\n".to_owned() + &(1..=63).map(block).collect::<String>() + &format!("#{mark}\n")
    };
    let report = markdown(&script("a", 6), &script("b", 7), "grep -v '^#' {file}");
    let length = report.encode_utf16().count() + report.matches('\n').count();
    assert!((60_000..65_536).contains(&length), "{length}");
    outside_code(&report);
    let headings: Vec<&str> = report.lines().filter(|l| l.starts_with("###")).collect();
    let kept = headings.len();
    let edits = report.split(", ").nth(1).unwrap();
    let edits: usize = edits.trim_end_matches(" edits").parse().unwrap();
    let first = (1..=kept).map(|i| format!("### Because of edit {i} (7 keys)"));
    assert_eq!(headings, first.collect::<Vec<_>>());
    assert_eq!(report.matches("\nand 2 more keys\n").count(), kept);
    let last = format!(
        "\n**{} more sections left out**, because a comment on GitHub holds at most 65,536 characters. The report without `--format md` has everything.\n",
        edits - kept
    );
    assert!(report.ends_with(&last), "{kept} kept, no {last}");
    let run = "grep -v '^#' {file}";
    let short = markdown("id,v\n1,a\n#a\n", "id,v\n1,b\n#b\n", run);
    assert!(short.contains("\n### No effect") && !short.contains("left out*"));
}

#[test]
fn long_lines_of_code_are_cut_where_they_differ() {
    let old = format!(
        "select id, '{}' as v, 1 as w -- {}\nfrom orders;\n",
        "é".repeat(5_000),
        "x".repeat(100_000)
    );
    let report = markdown(&old, &old.replace("1 as w", "2 as w"), RUN);
    let line = |sign: &str, w: usize| {
        let shared = "é".repeat(100 - "' as v, ".len()) + "' as v, ";
        let rest = format!("{w} as w -- ");
        let rest = format!("{rest}{}", "x".repeat(400 - rest.len()));
        format!("\n{sign} ... {shared}{rest} ...\n")
    };
    assert!(report.contains(&line("-", 1)), "{report}");
    assert!(report.contains(&line("+", 2)), "{report}");
    let new = format!("-- one more line\n{}", old.replace("1 as w", "2 as w"));
    let report = markdown(&old, &new, RUN);
    let start = "select id, '";
    let start = format!("{start}{} ...\n", "é".repeat(500 - start.len()));
    let block = format!("\n- {start}+ -- one more line\n+ {start}```\n");
    assert!(report.contains(&block), "{report}");
    let old = "x".repeat(500);
    let new = format!("{}y", "x".repeat(499));
    let report = markdown(&old, &new, "echo id,v; grep -c y {file} | sed 's/^/1,/'");
    assert!(
        report.contains(&format!("\n- {old}\n+ {new}\n")),
        "{report}"
    );
}

#[test]
fn a_binary_file_has_no_lines_to_show() {
    let report = markdown("id,v\n1,a\n\0", "id,v\n1,b\n\0", "tr -d '\\0' < {file}");
    let edit = "\nEdit 1, `new.sql (binary file)`\n\n| `id` | What changed |";
    assert!(report.contains(edit), "{report}");
}

#[test]
fn a_script_from_a_pipe_has_no_name() {
    let dir = workspace(OLD, NEW);
    let command = format!(
        "{} old.sql <(cat new.sql) --key id --run '{RUN}' --format md",
        env!("CARGO_BIN_EXE_hunkblame")
    );
    let out = Command::new("bash")
        .args(["-c", &command])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let report = changed(out);
    assert!(report.contains("\nEdit 2, line 3\n\n```diff\n"), "{report}");
}
