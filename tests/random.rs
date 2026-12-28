//! Random script pairs, checked against an answer worked out from every combination of hunks.
//!
//! The scripts use shell builtins only, and [`Shell`] is a small evaluator of that language. For
//! each pair it runs all 2^n versions. [`judge`] checks the groups that the real binary reports
//! against them, [`expect`] applies the rules to what they print, and the rest of the report has to
//! say the same. One pair in [`SAMPLE`] also checks the evaluator against `sh`, on every version.
//!
//! `HUNKBLAME_SEED=7 cargo test --test random -- --nocapture` runs one pair and prints it.

use serde_json::{json, Map, Value};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::Instant;

const PAIRS: u64 = 2000;
const SAMPLE: u64 = 40;
const AT_LEAST: usize = 20;
const RUN: &str = ". {file}";
const SHELL_DIR: &str = "/private/var/select";
const SWITCHES: [&str; 5] = ["a", "b", "c", "d", "e"];

/// Conditions on three switches: any two, one of them or both others, one of them and another one.
/// In the first no edit is enough or needed, in the next three one is enough and none is needed, and
/// in the last three it is the other way around.
const CONDITIONS: [&str; 7] = [
    "011|101|110|111",
    "100|011|101|110|111",
    "010|011|101|110|111",
    "001|011|101|110|111",
    "101|110|111",
    "011|110|111",
    "011|101|111",
];

/// Failing states of four switches that random ones rarely hit.
///
/// In the first four, leaving one edit out fails next to every single other one. In the next four
/// that edit has a partner to be left out with, but the two do not run alone. In the next two each
/// edit needs any other one, so that the four of them are two pairs, but the search finds one group.
/// In the next two an edit needs the next two, the second of them needs the third, and the fourth
/// edit is free. The last two are two independent pairs, one after the other and crossed.
const TRAPS: [&str; 14] = [
    "0011|0101|0110|0111",
    "0011|1001|1010|1011",
    "0101|1001|1100|1101",
    "0110|1010|1100|1110",
    "0111|1100",
    "1011|1100",
    "1101|0110",
    "1110|0011",
    "1000|0100|0010|0001",
    "1110|1101|1011|0111",
    "1000|1001|1010|1011|1100|1101|0100|0101",
    "0100|0101|0110|0010|1100|1101|1110|1010",
    "1000|1001|1010|1011|0010|0110|1110",
    "1000|1001|1100|1101|0100|0110|1110",
];

/// What the generator has to reach, each in at least [`AT_LEAST`] pairs.
const COVERAGE: &[&str] = &[
    "one",
    "any",
    "together",
    "mixed",
    "mixed: one is enough, none is needed",
    "mixed: none is enough, one is needed",
    "mixed: none is enough or needed",
    "mixed: some are enough, some are needed",
    "added",
    "removed",
    "count",
    "cell",
    "rows",
    "masked key",
    "no effect",
    "unchanged output",
    "two dependent pairs",
    "chain of three",
    "needed only in combination",
    "joined in step 1",
    "joined in a later pass of step 1",
    "joined in step 2",
    "joined in step 3",
    "no partner in step 3",
    "step 1 again",
    "all in one group",
    "minimal group",
    "group that is not minimal",
    "group that only splits into pairs",
    "composite key",
    "two value columns",
    "one column",
    "repeated key",
    "column only in OLD",
    "column only in NEW",
    "unstable column",
    "unstable key",
    "OLD or NEW prints nothing",
    "version that prints nothing",
    "version that exits with an error",
    "version with a broken row",
    "version that repeats a column",
    "version without the key",
    "version without a shared column",
    "other line ends",
    "alike lines paired in an unequal block",
    "exit 2",
];

/// Counted, but not required: the search of the program may take another order.
const OTHER_GROUPS: &str = "other groups than the search here finds";

/// The labels that a pair reached.
type Seen = BTreeSet<&'static str>;

fn note(seen: &mut Seen, label: &'static str, reached: bool) {
    assert!(
        COVERAGE.contains(&label) || label == OTHER_GROUPS,
        "unknown label {label}"
    );
    if reached {
        seen.insert(label);
    }
}

/// The splitmix64 generator.
struct Rng(u64);

impl Rng {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % limit as u64) as usize
    }

    fn pick(&mut self, items: &[&'static str]) -> &'static str {
        items[self.below(items.len())]
    }
}

/// Writes random scripts of one shape.
///
/// Line 1 is `set -u`. Then come switches (`a=0`), a text variable (`p=x`), comments, assignments
/// and guards that may stop the script, sometimes a column name (`h=v`), the header and the rows.
/// Rows and guards depend on the switches. Each edit of a `turned` script turns one switch, and a
/// `trapped` one has a guard that decides which of these edits run together. A `restless` script
/// prints its process id, which is another one in each run. With `undone` the edits lead from NEW
/// to OLD.
struct Maker {
    rng: Rng,
    composite: bool,
    key_last: bool,
    width: usize,
    switches: usize,
    turned: bool,
    trapped: bool,
    restless: bool,
    undone: bool,
}

impl Maker {
    fn new(seed: u64) -> Self {
        let mut rng = Rng(seed);
        let shape = rng.below(100);
        let (turned, trapped) = (shape < 26, shape < 14);
        Maker {
            composite: rng.below(4) == 0,
            key_last: rng.below(4) == 0,
            width: [0, 1, 1, 1, 1, 2, 2, 2, 2][rng.below(9)],
            switches: match (turned, trapped) {
                (true, true) => [3, 4, 4, 4, 4, 5][rng.below(6)],
                (true, false) => [3, 3, 3, 4][rng.below(4)],
                _ => 2 + rng.below(4),
            },
            turned,
            trapped,
            restless: rng.below(12) == 0,
            undone: rng.below(2) == 0,
            rng,
        }
    }

    fn switch(&mut self) -> &'static str {
        SWITCHES[self.rng.below(self.switches)]
    }

    fn key(&mut self) -> &'static str {
        let restless = self.restless && self.rng.below(4) == 0;
        match (self.composite, restless) {
            (true, true) => "$$,x",
            (true, false) => self.rng.pick(&["1,x", "1,y", "2,x"]),
            (false, true) => "$$",
            (false, false) if self.width == 0 => self.rng.pick(&["1", "2", "3", ""]),
            (false, false) => self.rng.pick(&["1", "2", "3"]),
        }
    }

    fn value(&mut self) -> String {
        if self.restless && self.rng.below(4) == 0 {
            return "$$".to_owned();
        }
        match self.rng.below(8) {
            0..=2 => self.rng.pick(&["x", "y", "z"]).to_owned(),
            3..=4 => format!("${{{}}}", self.switch()),
            5 => format!("${{{}}}${{{}}}", self.switch(), self.switch()),
            _ => "${p}".to_owned(),
        }
    }

    /// Prints the key and the values of a row, or their names, in the order of this shape.
    fn echo(&self, key: &str, mut values: Vec<String>) -> String {
        let at = if self.key_last { values.len() } else { 0 };
        values.insert(at, key.to_owned());
        format!("echo {}", values.join(","))
    }

    fn header(&self) -> String {
        let key = if self.composite { "id,k" } else { "id" };
        let names = ["v", "w"][..self.width].iter();
        self.echo(key, names.map(|&n| n.to_owned()).collect())
    }

    /// Runs `command` in some `states` of the switches from number `first` on.
    fn case(first: usize, states: &str, command: &str) -> String {
        let size = states.split('|').next().unwrap().len();
        let switches = SWITCHES[first..first + size].iter();
        let word: String = switches.map(|s| format!("${{{s}}}")).collect();
        format!("case {word} in {states}) {command};; esac")
    }

    /// About one in `share` of the `states` of `size` switches, but at least one.
    fn states(&mut self, size: usize, states: Range<usize>, share: usize) -> String {
        let mut chosen: Vec<usize> = states.clone().collect();
        chosen.retain(|_| self.rng.below(share) == 0);
        if chosen.is_empty() {
            chosen.push(states.start + self.rng.below(states.len()));
        }
        let chosen: Vec<String> = chosen.iter().map(|s| format!("{s:0size$b}")).collect();
        chosen.join("|")
    }

    /// Makes `command` depend on one to four switches, in a `turned` script mostly on three.
    fn when(&mut self, command: &str) -> String {
        let size = if self.turned && self.rng.below(2) == 0 {
            3
        } else {
            2 + self.rng.below(self.switches.min(4) - 1)
        };
        let first = self.rng.below(self.switches - size + 1);
        let states = match (self.rng.below(8), size) {
            (0, _) => return format!("[ ${{{}}} = 1 ] && {command}", self.switch()),
            (1, _) => {
                let (left, right) = (self.switch(), self.switch());
                return format!("[ ${{{left}}} = ${{{right}}} ] || {command}");
            }
            (2..=4, 2) => self.rng.pick(&["11", "01|10|11"]).to_owned(),
            (2..=6, 3) => CONDITIONS[self.rng.below(10).saturating_sub(3)].to_owned(),
            _ => self.states(size, 0..1 << size, 2),
        };
        Self::case(first, &states, command)
    }

    /// A guard over the switches that stops neither OLD nor NEW when all of them are turned.
    fn trap(&mut self) -> String {
        if self.switches < 4 || self.rng.below(4) == 0 {
            let share = 2 + self.rng.below(6);
            let states = self.states(self.switches, 1..(1 << self.switches) - 1, share);
            return Self::case(0, &states, "exit 1");
        }
        let first = if self.rng.below(3) == 0 { 8 } else { 0 };
        let mut states = self.rng.pick(&TRAPS[first..]).to_owned();
        if self.undone {
            states = states.replace('0', "2").replace('1', "0").replace('2', "1");
        }
        Self::case(self.rng.below(self.switches - 3), &states, "exit 1")
    }

    fn row(&mut self) -> String {
        let values = (0..self.width).map(|_| self.value()).collect();
        if self.rng.below(4) == 0 {
            let keys: Vec<&str> = (0..1 + self.rng.below(3)).map(|_| self.key()).collect();
            let echo = self.echo("${i}", values);
            return format!("for i in {}; do {echo}; done", keys.join(" "));
        }
        let key = self.key();
        let echo = self.echo(key, values);
        if self.rng.below(3) == 0 {
            echo
        } else {
            self.when(&echo)
        }
    }

    /// A line that prints nothing: a comment, an assignment or a guard.
    fn quiet(&mut self) -> String {
        match self.rng.below(9) {
            0..=1 => format!("# note {}", self.rng.below(1000)),
            2 => format!("{}={}", self.switch(), self.rng.below(2)),
            3 => format!("p={}", self.rng.pick(&["x", "y", "z", "x,y", "${a}"])),
            4 => self.when("p=y"),
            5 => self.when("exit 0"),
            _ => self.when("exit 1"),
        }
    }

    fn script(&mut self) -> Vec<String> {
        let mut lines = vec!["set -u".to_owned()];
        lines.extend(
            SWITCHES[..self.switches]
                .iter()
                .map(|name| format!("{name}=0")),
        );
        lines.push("p=x".to_owned());
        lines.extend((0..self.rng.below(4)).map(|_| self.quiet()));
        if self.trapped {
            lines.push(self.trap());
        }
        let mut header = self.header();
        if self.rng.below(2) == 0 {
            let mut names: Vec<&str> = header["echo ".len()..].split(',').collect();
            let at = self.rng.below(names.len());
            lines.push(format!("h={}", names[at]));
            names[at] = "${h}";
            header = format!("echo {}", names.join(","));
        }
        lines.push(header);
        lines.extend((0..1 + self.rng.below(5)).map(|_| self.row()));
        lines.extend((0..self.rng.below(2)).map(|_| self.quiet()));
        lines
    }

    /// Puts `line` at a random place in `low..=high`, sometimes over a comment or a row.
    fn place(&mut self, script: &mut Vec<String>, low: usize, high: usize, line: String) {
        let at = low + self.rng.below(high - low + 1);
        let over = at < high && (script[at].starts_with('#') || script[at].contains("echo "));
        let end = at + usize::from(over && self.rng.below(3) > 0);
        script.splice(at..end, [line]);
    }

    /// Adds a variable and a row that prints it. The variable may copy one that was added before.
    fn define(&mut self, script: &mut Vec<String>, head: usize) {
        let defined = |name: &&str| script.iter().any(|l| l.starts_with(&format!("{name}=")));
        let (known, fresh): (Vec<&str>, Vec<&str>) = ["q", "r", "s"].into_iter().partition(defined);
        let Some(name) = fresh.first() else { return };
        let text = match known.last() {
            Some(known) if self.rng.below(2) == 0 => format!("${{{known}}}"),
            _ => self.rng.pick(&["x", "y", "z"]).to_owned(),
        };
        let key = self.key();
        let row = self.echo(key, vec![format!("${{{name}}}"); self.width]);
        self.place(script, head + 1, script.len(), row);
        self.place(script, 1, head, format!("{name}={text}"));
    }

    /// Changes `script` in one way, which can touch several lines.
    fn edit(&mut self, script: &mut Vec<String>) {
        let head = script.iter().position(|l| l.starts_with("echo ")).unwrap();
        match self.rng.below(23) {
            0..=7 => {
                let name = self.switch();
                for line in script.iter_mut().filter(|l| **l == format!("{name}=0")) {
                    *line = format!("{name}=1");
                }
            }
            8 => {
                for line in script.iter_mut() {
                    *line = line.replace("p=", "q=").replace("${p}", "${q}");
                }
            }
            9 => {
                for (at, line) in script.iter_mut().enumerate() {
                    let Some(start) = line.find("echo ") else {
                        continue;
                    };
                    let end = line[start..].find(';').map_or(line.len(), |n| start + n);
                    line.insert_str(end, if at == head { ",n" } else { ",x" });
                }
            }
            10..=14 => match script.iter().position(|l| l.starts_with("h=")) {
                Some(at) => {
                    let name = self.rng.pick(&["u", "u", "u", "v", "w", "id"]);
                    let was = std::mem::replace(&mut script[at], format!("h={name}"));
                    if self.rng.below(4) > 0 {
                        script[head] = script[head].replace("${h}", &was["h=".len()..]);
                    }
                }
                None => script[head] = script[head].replace('v', "u"),
            },
            15..=17 => self.define(script, head),
            _ => {
                let after = self.rng.below(3) > 0;
                let (low, high) = if after {
                    (head + 1, script.len())
                } else {
                    (1, head)
                };
                let start = low + self.rng.below(high - low + 1);
                let end = high.min(start + self.rng.below(3));
                let mut lines = Vec::new();
                for _ in 0..self.rng.below(3) {
                    let row = after && self.rng.below(3) > 0;
                    lines.push(if row { self.row() } else { self.quiet() });
                }
                script.splice(start..end, lines);
            }
        }
    }

    /// OLD and NEW.
    fn versions(&mut self) -> [Vec<String>; 2] {
        let old = self.script();
        let mut new = old.clone();
        if self.turned {
            for line in &mut new[1..=self.switches] {
                *line = line.replace('0', "1");
            }
        }
        let edits = if self.turned {
            self.rng.below(2)
        } else {
            1 + self.rng.below(3)
        };
        (0..edits).for_each(|_| self.edit(&mut new));
        if self.undone {
            [new, old]
        } else {
            [old, new]
        }
    }
}

/// Runs the scripts of [`Maker`] the way `sh` does.
struct Shell {
    variables: BTreeMap<String, String>,
    process: String,
    printed: String,
    status: u8,
}

impl Shell {
    /// Replaces each `$$` and `${name}`. An unset name stops the script, because of `set -u`.
    fn expand(&self, word: &str) -> Result<String, u8> {
        let word = word.replace("$$", &self.process);
        let mut parts = word.split("${");
        let mut text = parts.next().unwrap().to_owned();
        for part in parts {
            let (name, rest) = part.split_once('}').unwrap();
            text += self.variables.get(name).ok_or(1)?;
            text += rest;
        }
        Ok(text)
    }

    /// Runs one command. `Err` holds the exit code when the script stops here.
    fn run(&mut self, command: &str) -> Result<(), u8> {
        let mut status = 0;
        if command.starts_with('#') {
            status = self.status;
        } else if let Some(rest) = command.strip_prefix("case ") {
            let (word, rest) = rest.split_once(" in ").unwrap();
            let (states, rest) = rest.split_once(") ").unwrap();
            let word = self.expand(word)?;
            if states.split('|').any(|state| state == word) {
                return self.run(rest.strip_suffix(";; esac").unwrap());
            }
        } else if let Some(rest) = command.strip_prefix("[ ") {
            let (left, rest) = rest.split_once(" = ").unwrap();
            let (right, rest) = rest.split_once(" ] ").unwrap();
            let (operator, inner) = rest.split_once(' ').unwrap();
            let equal = self.expand(left)? == self.expand(right)?;
            if equal == (operator == "&&") {
                return self.run(inner);
            }
            status = u8::from(!equal);
        } else if let Some(rest) = command.strip_prefix("for i in ") {
            let (words, rest) = rest.split_once("; do ").unwrap();
            for word in self.expand(words)?.split_whitespace() {
                self.variables.insert("i".to_owned(), word.to_owned());
                self.run(rest.strip_suffix("; done").unwrap())?;
            }
        } else if let Some(word) = command.strip_prefix("echo ") {
            self.printed += &self.expand(word)?;
            self.printed.push('\n');
        } else if let Some(code) = command.strip_prefix("exit ") {
            return Err(code.parse().unwrap());
        } else if let Some((name, word)) = command.split_once('=') {
            let text = self.expand(word)?;
            self.variables.insert(name.to_owned(), text);
        } else {
            assert_eq!(command, "set -u");
        }
        self.status = status;
        Ok(())
    }
}

/// What a version prints in run number `run`, or `None` when its exit code is not 0.
fn evaluate(version: &[&str], run: usize) -> Option<String> {
    let mut shell = Shell {
        variables: BTreeMap::new(),
        process: (10_000 + run).to_string(),
        printed: String::new(),
        status: 0,
    };
    let stopped = version.iter().try_for_each(|line| shell.run(line));
    let code = stopped.err().unwrap_or(shell.status);
    (code == 0).then_some(shell.printed)
}

/// True for the process ids that `$$` prints. All other numbers in the outputs are shorter.
fn is_process(text: &str) -> bool {
    text.len() > 2 && text.bytes().all(|b| b.is_ascii_digit())
}

type Row = BTreeMap<String, String>;

/// An output: its columns, none when it is empty, and the rows of each key without the key itself.
struct Table {
    columns: BTreeSet<String>,
    keys: BTreeMap<Row, Vec<Row>>,
}

impl Table {
    /// The rows of `key`, cut down to the columns that `keep` accepts, in sorted order.
    fn rows(&self, key: &Row, keep: impl Fn(&String) -> bool) -> Vec<Row> {
        let mut rows = self.keys.get(key).cloned().unwrap_or_default();
        rows.iter_mut()
            .for_each(|row| row.retain(|column, _| keep(column)));
        rows.sort();
        rows
    }
}

/// Reads CSV without quotes, or says why the version counts as one that does not run.
fn parse(text: &str, key: &[&str]) -> Result<Table, &'static str> {
    let mut lines = text
        .lines()
        .map(|l| l.split(',').map(str::to_owned).collect());
    let header: Vec<String> = lines.next().unwrap_or_default();
    let lines: Vec<Vec<String>> = lines.collect();
    let columns: BTreeSet<String> = header.iter().cloned().collect();
    if columns.len() < header.len() {
        return Err("version that repeats a column");
    }
    if !header.is_empty() && !key.iter().all(|&name| columns.contains(name)) {
        return Err("version without the key");
    }
    if lines.iter().any(|fields| fields.len() != header.len()) {
        return Err("version with a broken row");
    }
    let mut keys: BTreeMap<Row, Vec<Row>> = BTreeMap::new();
    for fields in lines {
        let cells = header.iter().cloned().zip(fields);
        let (key, row) = cells.partition(|(name, _)| key.contains(&name.as_str()));
        keys.entry(key).or_default().push(row);
    }
    Ok(Table { columns, keys })
}

/// One edit: the lines of OLD at `at` become `lines`.
struct Hunk {
    at: Range<usize>,
    lines: Vec<String>,
    /// Whether these are two alike lines of a block with more lines on one side.
    alike: bool,
}

/// How many words two lines have in common in the same order, or `None` when they are not alike.
///
/// Words are runs of letters, digits and `_`. Alike lines have a word in common, and at least half
/// as many as there are in the line with more words. `ends[n]` is the first place in `new` where
/// n + 1 common words can end.
fn likeness(old: &str, new: &str) -> Option<usize> {
    let [old, new] = [old, new].map(|line| -> Vec<&str> {
        let words = line.split(|c: char| !(c == '_' || c.is_alphanumeric()));
        words.filter(|word| !word.is_empty()).collect()
    });
    let mut ends: Vec<usize> = Vec::new();
    for word in &old {
        for at in (0..new.len()).rev().filter(|&at| new[at] == *word) {
            let shorter = ends.iter().take_while(|&&end| end < at).count();
            ends.splice(shorter..ends.len().min(shorter + 1), [at]);
        }
    }
    let half = old.len().max(new.len()).div_ceil(2);
    (ends.len() >= half.max(1)).then_some(ends.len())
}

/// The pairs of alike lines in a block, as places in `old` and `new`.
///
/// For the lines from each pair of places on, `best` holds the most words in common and the pairs
/// that reach it. Of equal ways the first counts: to pair the two lines at these places, to skip
/// the old one, to skip the new one.
fn alike(old: &[String], new: &[String]) -> Vec<(usize, usize)> {
    type Way = (usize, Vec<(usize, usize)>);
    let mut best: BTreeMap<(usize, usize), Way> = BTreeMap::new();
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            let rest = |i, j| best.get(&(i, j)).cloned().unwrap_or_default();
            let pair = likeness(&old[i], &new[j]).map(|words| {
                let (total, pairs) = rest(i + 1, j + 1);
                (total + words, [vec![(i, j)], pairs].concat())
            });
            let ways: Vec<Way> = pair
                .into_iter()
                .chain([rest(i + 1, j), rest(i, j + 1)])
                .collect();
            let most = ways.iter().map(|way| way.0).max();
            let first = ways.into_iter().find(|way| Some(way.0) == most);
            best.insert((i, j), first.unwrap());
        }
    }
    best.remove(&(0, 0)).unwrap_or_default().1
}

/// The hunks between two scripts that pass [`has_one_diff`].
///
/// Differing lines next to each other form a block. A block with as many old as new lines is split
/// into pairs of lines. In any other block the pairs that [`alike`] finds are hunks, and so are the
/// lines before, between and after them. The limits for large blocks and many hunks are left out,
/// because no script here comes near them.
fn hunks(old: &[String], new: &[String]) -> Vec<Hunk> {
    let mut hunks = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < old.len() || j < new.len() {
        let removed = old[i..].iter().take_while(|l| !new.contains(l)).count();
        let added = new[j..].iter().take_while(|l| !old.contains(l)).count();
        if removed == added {
            hunks.extend((0..added).map(|n| Hunk {
                at: i + n..i + n + 1,
                lines: vec![new[j + n].clone()],
                alike: false,
            }));
        } else {
            let (mut a, mut b) = (0, 0);
            let end = (removed, added);
            for (x, y) in alike(&old[i..i + removed], &new[j..j + added])
                .into_iter()
                .chain([end])
            {
                if (a, b) != (x, y) {
                    hunks.push(Hunk {
                        at: i + a..i + x,
                        lines: new[j + b..j + y].to_vec(),
                        alike: false,
                    });
                }
                if (x, y) != end {
                    hunks.push(Hunk {
                        at: i + x..i + x + 1,
                        lines: vec![new[j + y].clone()],
                        alike: true,
                    });
                }
                (a, b) = (x + 1, y + 1);
            }
        }
        i += removed + 1;
        j += added + 1;
    }
    hunks
}

/// True when no line repeats and the common lines keep their order: only one diff is possible.
fn has_one_diff(old: &[String], new: &[String]) -> bool {
    let unique = |s: &[String]| s.iter().collect::<BTreeSet<_>>().len() == s.len();
    let common = old.iter().filter(|l| new.contains(l));
    unique(old) && unique(new) && common.eq(new.iter().filter(|l| old.contains(l)))
}

/// OLD with the hunks in the bit set `on`.
fn version<'a>(old: &'a [String], hunks: &'a [Hunk], on: usize) -> Vec<&'a str> {
    let mut lines: Vec<&String> = Vec::new();
    let mut next = 0;
    for (i, hunk) in hunks.iter().enumerate() {
        lines.extend(&old[next..hunk.at.start]);
        if on >> i & 1 == 1 {
            lines.extend(&hunk.lines);
        } else {
            lines.extend(&old[hunk.at.clone()]);
        }
        next = hunk.at.end;
    }
    lines.extend(&old[next..]);
    lines.into_iter().map(String::as_str).collect()
}

/// Two scripts and the outputs of all their versions, indexed by the bit set of applied hunks.
struct Pair {
    name: String,
    key: &'static [&'static str],
    old: Vec<String>,
    new: Vec<String>,
    hunks: Vec<Hunk>,
    prints: Vec<Option<String>>,
    tables: Vec<Result<Table, &'static str>>,
    again: [Result<Table, &'static str>; 2],
    returns: [bool; 2],
}

impl Pair {
    /// Runs all versions, and OLD and NEW a second time. `None` when a limit is broken: one to six
    /// hunks, and at most six rows in OLD's and in NEW's output.
    fn of(key: &'static [&'static str], [old, new]: [Vec<String>; 2]) -> Option<Self> {
        if !has_one_diff(&old, &new) {
            return None;
        }
        let hunks = hunks(&old, &new);
        if !(1..=6).contains(&hunks.len()) {
            return None;
        }
        let all = (1 << hunks.len()) - 1;
        let run = |on: usize, run: usize| evaluate(&version(&old, &hunks, on), run);
        let read = |text: &Option<String>| match text {
            Some(text) => parse(text, key),
            None => Err("version that exits with an error"),
        };
        let prints: Vec<Option<String>> = (0..=all).map(|on| run(on, on)).collect();
        let tables: Vec<_> = prints.iter().map(read).collect();
        let again = [read(&run(0, all + 1)), read(&run(all, all + 2))];
        let small = |t: &Table| t.keys.values().map(Vec::len).sum::<usize>() <= 6;
        let fits = [0, all]
            .iter()
            .all(|&on| tables[on].as_ref().map_or(true, small));
        fits.then_some(Pair {
            name: "a fixed case".to_owned(),
            key,
            old,
            new,
            hunks,
            prints,
            tables,
            again,
            returns: [false; 2],
        })
    }

    /// Draws scripts until a pair fits. Few of those that end with exit code 2 are kept, and few of
    /// those with many hunks and no `turned` switches, which take most of the time.
    fn new(seed: u64) -> Self {
        let mut maker = Maker::new(seed);
        let key: &[&str] = if maker.composite {
            &["id", "k"]
        } else {
            &["id"]
        };
        loop {
            let Some(pair) = Pair::of(key, maker.versions()) else {
                continue;
            };
            let works = pair.again.iter().all(Result::is_ok);
            let light = maker.turned || pair.hunks.len() < 3;
            if (works || maker.rng.below(20) == 0) && (light || maker.rng.below(3) == 0) {
                let returns = [0; 2].map(|_| maker.rng.below(12) == 0);
                return Pair {
                    name: format!("seed {seed}"),
                    returns,
                    ..pair
                };
            }
        }
    }

    /// The bit set of all hunks.
    fn all(&self) -> usize {
        self.tables.len() - 1
    }
}

/// The numbers of the hunks in a bit set.
fn numbers(set: usize) -> Vec<usize> {
    (0..6)
        .filter(|i| set >> i & 1 == 1)
        .map(|i| i + 1)
        .collect()
}

/// The smallest distance between a hunk of `a` and a hunk of `b`.
fn distance(a: usize, b: usize) -> usize {
    (0..6).find(|d| a << d & b != 0 || b << d & a != 0).unwrap()
}

/// The groups other than `g`, nearest first. At equal distance the one with the lowest hunk leads.
fn nearest(groups: &[usize], g: usize) -> Vec<usize> {
    let mut others: Vec<usize> = groups.iter().copied().filter(|&h| h != g).collect();
    others.sort_by_key(|&h| (distance(g, h), h.trailing_zeros()));
    others
}

/// Replaces the groups inside `whole` by `whole`, and keeps the order of the lowest hunks.
fn join(groups: &mut Vec<usize>, whole: usize) {
    groups.retain(|g| g & whole == 0);
    groups.push(whole);
    groups.sort_by_key(|g| g.trailing_zeros());
}

/// The hunks that have to stay with `g`, out of `rest`.
///
/// Each pass tries to take away every other group, the farthest first, and takes it when the
/// remaining hunks still run with `g`. The last pass takes nothing.
fn shrink(groups: &[usize], g: usize, mut rest: usize, runs: impl Fn(usize) -> bool) -> usize {
    let mut others = nearest(groups, g);
    others.sort_by_key(|&h| (Reverse(distance(g, h)), h.trailing_zeros()));
    loop {
        let before = rest;
        for h in &others {
            if rest & h != 0 && runs(g | rest & !h) {
                rest &= !h;
            }
        }
        if rest == before {
            return rest;
        }
    }
}

/// The groups of edits that only work together, as bit sets. At first every hunk is a group.
///
/// 1. A group that does not run alone joins the nearest group it runs with. A pass visits the
///    groups there were at its start, and passes follow until one joins nothing.
/// 2. If a group still does not run, it joins what [`shrink`] leaves of all others.
/// 3. While all hunks but one group do not run, that group joins the nearest one that can be left
///    out with it, or everything becomes one group. If then a group does not run, back to step 1.
fn search(count: usize, runs: impl Fn(usize) -> bool, seen: &mut Seen) -> Vec<usize> {
    let all = (1 << count) - 1;
    let mut groups: Vec<usize> = (0..count).map(|i| 1 << i).collect();
    loop {
        for pass in 0.. {
            let before = groups.len();
            for g in groups.clone() {
                if groups.contains(&g) && !runs(g) {
                    if let Some(h) = nearest(&groups, g).iter().find(|&h| runs(g | h)) {
                        join(&mut groups, g | h);
                        note(seen, "joined in step 1", true);
                        note(seen, "joined in a later pass of step 1", pass > 0);
                    }
                }
            }
            if groups.len() == before {
                break;
            }
        }
        while let Some(&g) = groups.iter().find(|&&g| !runs(g)) {
            let kept = shrink(&groups, g, all & !g, &runs);
            join(&mut groups, g | kept);
            note(seen, "joined in step 2", true);
        }
        while let Some(&g) = groups.iter().find(|&&g| !runs(all & !g)) {
            let mut others = nearest(&groups, g).into_iter();
            let partner = others.find(|h| runs(all & !g & !h));
            join(&mut groups, partner.map_or(all, |h| g | h));
            note(seen, "joined in step 3", partner.is_some());
            note(seen, "no partner in step 3", partner.is_none());
        }
        if groups.iter().all(|&g| runs(g)) {
            return groups;
        }
        note(seen, "step 1 again", true);
    }
}

/// Notes the shapes of dependence between the hunks of a pair.
fn note_shapes(count: usize, groups: &[usize], runs: impl Fn(usize) -> bool, seen: &mut Seen) {
    let pairs = groups.iter().filter(|g| g.count_ones() == 2).count();
    note(seen, "two dependent pairs", pairs > 1);
    note(seen, "all in one group", count > 1 && groups.len() == 1);
    for number in 0..count * count * count {
        let [x, y, z] = [1, count, count * count].map(|n| 1 << (number / n % count));
        if usize::count_ones(x | y | z) == 3 && runs(x | y | z) {
            let chain = runs(x) && runs(x | y) && ![y, z, x | z, y | z].into_iter().any(&runs);
            note(seen, "chain of three", chain);
            let apart = [x, y, z].into_iter().all(&runs) && !runs(x | z);
            note(seen, "needed only in combination", apart);
        }
    }
}

/// Whether a single hunk can be split off group `g`, and whether a pair can if it has four hunks.
///
/// A part can be split off when it and what remains of `g` both run alone and can both be left out.
fn splits(g: usize, all: usize, runs: impl Fn(usize) -> bool) -> (bool, bool) {
    let apart = |part: usize| runs(part) && runs(all & !part);
    let split = |part: usize| part != g && apart(part) && apart(g & !part);
    let hunks: Vec<usize> = (0..6)
        .map(|i| 1 << i)
        .filter(|hunk| g & hunk != 0)
        .collect();
    let pairs = hunks.iter().skip(1).map(|hunk| hunks[0] | hunk);
    let paired = hunks.len() == 4 && pairs.into_iter().any(split);
    (hunks.into_iter().any(split), paired)
}

/// Checks the groups in a report against the outcomes of all versions, and returns them.
///
/// Every hunk is in one group, and every group runs alone and can be left out. It is `minimal` when
/// [`splits`] finds no part to split off, else `not minimal`. The groups are those of [`search`], or
/// all of them are minimal.
fn judge(pair: &Pair, report: &Value, seen: &mut Seen) -> Result<Vec<usize>, String> {
    let all = pair.all();
    let runs = |on: usize| pair.tables[on].is_ok();
    let list = |field: &str| report[field].as_array().cloned().unwrap_or_default();
    let (groups, states) = (list("groups"), list("group_state"));
    let read = |group: &Value| (1..=all).find(|&g| json!(numbers(g)) == *group);
    let mut sets: Vec<usize> = groups.iter().filter_map(read).collect();
    let mut hunks: Vec<usize> = sets.iter().flat_map(|&g| numbers(g)).collect();
    hunks.sort();
    if sets.len() != groups.len() || states.len() != groups.len() || hunks != numbers(all) {
        return Err("groups and group_state do not hold every hunk once".to_owned());
    }
    let mut minimal = true;
    for (&g, state) in sets.iter().zip(states) {
        let name = numbers(g);
        if !runs(g) || !runs(all & !g) {
            return Err(format!(
                "group {name:?} does not run alone or cannot be left out"
            ));
        }
        let (single, paired) = splits(g, all, runs);
        let truth = if single || paired {
            "not minimal"
        } else {
            "minimal"
        };
        if state != truth {
            return Err(format!(
                "group {name:?} is called {state}, but it is {truth}"
            ));
        }
        minimal &= !single && !paired;
        note(seen, "minimal group", name.len() > 1 && !single && !paired);
        note(seen, "group that is not minimal", single || paired);
        note(seen, "group that only splits into pairs", paired && !single);
    }
    let found = search(pair.hunks.len(), runs, seen);
    note_shapes(pair.hunks.len(), &found, runs, seen);
    let other = found.iter().any(|g| !sets.contains(g));
    note(seen, OTHER_GROUPS, other);
    if other && !minimal {
        let found: Vec<Vec<usize>> = found.into_iter().map(numbers).collect();
        return Err(format!(
            "a group is not minimal, and the search here finds {found:?}"
        ));
    }
    sets.sort_by_key(|g| g.trailing_zeros());
    Ok(sets)
}

/// The exit code and the described part of the report, by the rules, for the `groups` it has.
///
/// - OLD and NEW run twice. A column whose cells differ between the two runs is left out, and so is
///   a key whose rows differ otherwise. If one of the runs fails, the exit code is 2.
/// - Only the other columns that both outputs have are compared. For each key the change is its
///   number of rows (`added`, `removed`, `count`), its set of rows when it has as many as before
///   (`rows`), or each of its cells when it has one row (`cell`).
/// - A group is enough when it alone gives the new value, and needed when NEW without it does not
///   have the new value. This decides the cause.
/// - A group has no effect when OLD with it prints what OLD prints, and NEW without it what NEW
///   prints. It is masked at an unchanged key when one of the two differs there. Both skip keys that
///   neither OLD nor NEW prints if there are unstable keys.
fn expect(pair: &Pair, groups: &[usize], seen: &mut Seen) -> (i32, Value) {
    let all = pair.all();
    let ends = [
        (&pair.tables[0], &pair.again[0]),
        (&pair.tables[all], &pair.again[1]),
    ];
    let [(Ok(old), Ok(old_again)), (Ok(new), Ok(new_again))] = ends else {
        note(seen, "exit 2", true);
        return (2, Value::Null);
    };
    let table = |on: usize| pair.tables[on].as_ref().unwrap();

    let ends = [(old, old_again), (new, new_again)];
    let mut unstable_columns: BTreeSet<&String> = BTreeSet::new();
    for (first, second) in ends {
        for key in first.keys.keys() {
            let differs = |column: &&String| {
                let [a, b] = [first, second].map(|t| t.rows(key, |c| c == *column));
                a.len() == b.len() && a != b
            };
            unstable_columns.extend(first.columns.iter().filter(differs));
        }
    }
    let stable = |column: &String| !unstable_columns.contains(column);
    let mut unstable_keys: BTreeSet<&Row> = BTreeSet::new();
    for (first, second) in ends {
        let keys = first.keys.keys().chain(second.keys.keys());
        unstable_keys
            .extend(keys.filter(|key| first.rows(key, stable) != second.rows(key, stable)));
    }

    let known = |key: &Row| {
        unstable_keys.is_empty() || old.keys.contains_key(key) || new.keys.contains_key(key)
    };

    let compared = |c: &String| {
        let shared = old.columns.contains(c) && new.columns.contains(c);
        shared && stable(c) && !pair.key.contains(&c.as_str())
    };
    let mut changes = Vec::new();
    let mut masked = Vec::new();
    let tables = || pair.tables.iter().flatten();
    let keys: BTreeSet<&Row> = tables().flat_map(|t| t.keys.keys()).collect();
    for key in keys.difference(&unstable_keys) {
        let rows = |on: usize| table(on).rows(key, compared);
        let (was, is) = (rows(0), rows(all));
        let units: Vec<(&'static str, Option<&String>)> = match (was.len(), is.len()) {
            (0, 0) => vec![],
            (0, _) => vec![("added", None)],
            (_, 0) => vec![("removed", None)],
            (n, m) if n != m => vec![("count", None)],
            (1, _) => {
                let differs = |c: &&String| was[0].get(*c) != is[0].get(*c);
                was[0]
                    .keys()
                    .filter(differs)
                    .map(|c| ("cell", Some(c)))
                    .collect()
            }
            _ if was != is => vec![("rows", None)],
            _ => vec![],
        };
        for g in groups.iter().filter(|_| units.is_empty() && known(key)) {
            if rows(*g) != was || rows(all & !g) != is {
                masked.push(json!({"hunks": numbers(*g), "key": key}));
            }
        }
        for (kind, column) in units {
            let value = |on: usize| match (column, rows(on)) {
                (Some(column), rows) if rows.len() == 1 => json!(rows[0].get(column)),
                (Some(_), _) => Value::Null,
                (None, rows) if kind == "rows" => json!(rows),
                (None, rows) => json!(rows.len()),
            };
            let goal = value(all);
            let enough: Vec<usize> = groups
                .iter()
                .copied()
                .filter(|&g| value(g) == goal)
                .collect();
            let without = |g: &usize| value(all & !g) != goal;
            let needed: Vec<usize> = groups.iter().copied().filter(without).collect();
            let cause = match (enough.len(), needed.len()) {
                (1, 1) if enough == needed => "one",
                (2.., 0) => "any",
                (0, 2..) => "together",
                _ => "mixed",
            };
            note(seen, kind, true);
            note(seen, cause, true);
            let union = |sets: &[usize]| numbers(sets.iter().fold(0, |a, b| a | b));
            let mut change = json!({
                "key": key, "kind": kind, "column": column, "old": value(0), "new": goal,
                "cause": cause, "hunks": union(&[&enough[..], &needed[..]].concat()),
            });
            if cause == "mixed" {
                change["enough"] = json!(union(&enough));
                change["needed"] = json!(union(&needed));
                let label = match (enough.is_empty(), needed.is_empty()) {
                    (false, true) => "mixed: one is enough, none is needed",
                    (true, false) => "mixed: none is enough, one is needed",
                    (true, true) => "mixed: none is enough or needed",
                    (false, false) => "mixed: some are enough, some are needed",
                };
                note(seen, label, true);
            }
            changes.push(change);
        }
    }

    let same = |a: usize, b: usize| {
        let (a, b) = (table(a), table(b));
        let keys: BTreeSet<&Row> = a.keys.keys().chain(b.keys.keys()).collect();
        let mut keys = keys.difference(&unstable_keys).filter(|key| known(key));
        let headless = a.columns.is_empty() || b.columns.is_empty();
        (headless || a.columns == b.columns)
            && keys.all(|key| a.rows(key, stable) == b.rows(key, stable))
    };
    let idle = groups
        .iter()
        .filter(|&&g| same(g, 0) && same(all & !g, all));
    let idle = numbers(idle.fold(0, |a, b| a | b));
    let headless = old.columns.is_empty() || new.columns.is_empty();
    let one_sided = |a: &Table, b: &Table| -> Vec<String> {
        let only = a.columns.difference(&b.columns);
        only.filter(|_| !headless).cloned().collect()
    };
    let (only_old, only_new) = (one_sided(old, new), one_sided(new, old));
    let changed = !(changes.is_empty() && only_old.is_empty() && only_new.is_empty());

    let ends = [old, new];
    let repeats = |t: &&Table| t.keys.values().any(|rows| rows.len() > 1);
    let shares = |t: &Table| {
        old.columns
            .intersection(&new.columns)
            .all(|c| t.columns.contains(c))
    };
    note(seen, "masked key", !masked.is_empty());
    note(seen, "no effect", !idle.is_empty());
    note(seen, "unchanged output", !changed);
    note(seen, "composite key", pair.key.len() == 2);
    note(
        seen,
        "two value columns",
        old.columns.len() == pair.key.len() + 2,
    );
    note(seen, "one column", old.columns.len() == 1);
    note(seen, "repeated key", ends.iter().any(repeats));
    note(seen, "column only in OLD", !only_old.is_empty());
    note(seen, "column only in NEW", !only_new.is_empty());
    note(seen, "unstable column", !unstable_columns.is_empty());
    note(seen, "unstable key", !unstable_keys.is_empty());
    note(seen, "OLD or NEW prints nothing", headless);
    note(
        seen,
        "version that prints nothing",
        tables().any(|t| t.columns.is_empty()),
    );
    let lacks = |t: &Table| !t.columns.is_empty() && !shares(t);
    note(seen, "version without a shared column", tables().any(lacks));
    for reason in pair.tables.iter().filter_map(|t| t.as_ref().err()) {
        note(seen, reason, true);
    }
    let groups: Vec<Vec<usize>> = groups.iter().copied().map(numbers).collect();
    let report = json!({
        "groups": groups, "changes": changes, "no_effect": idle, "masked": masked,
        "unstable_columns": unstable_columns, "unstable_keys": unstable_keys,
        "only_old_columns": only_old, "only_new_columns": only_new, "capped": false,
    });
    (i32::from(changed), sorted(&report))
}

/// Sorts every list whose order is left open, which is all but `hunks`, and hides process ids.
fn sorted(value: &Value) -> Value {
    match value {
        Value::Array(items) => {
            let mut items: Vec<Value> = items.iter().map(sorted).collect();
            items.sort_by_key(Value::to_string);
            items.into()
        }
        Value::Object(map) => {
            let field = |(k, v): (&String, &Value)| {
                (k.clone(), if k == "hunks" { v.clone() } else { sorted(v) })
            };
            Value::Object(map.iter().map(field).collect())
        }
        Value::String(text) if is_process(text) => "process id".into(),
        other => other.clone(),
    }
}

/// Keeps the fields that the rules describe.
fn described(report: &Value) -> Value {
    let keep = |value: &Value, fields: &[&str]| -> Value {
        let field = |&f: &&str| Some((f.to_owned(), value.get(f)?.clone()));
        Value::Object(fields.iter().filter_map(field).collect::<Map<_, _>>())
    };
    let each = |list: &str, fields: &[&str]| -> Vec<Value> {
        let items = report[list].as_array().into_iter().flatten();
        items.map(|item| keep(item, fields)).collect()
    };
    let lists = [
        "groups",
        "no_effect",
        "unstable_columns",
        "unstable_keys",
        "only_old_columns",
        "only_new_columns",
        "capped",
    ];
    let fields = [
        "key", "kind", "column", "old", "new", "cause", "hunks", "enough", "needed",
    ];
    let mut kept = keep(report, &lists);
    kept["changes"] = each("changes", &fields).into();
    kept["masked"] = each("masked", &["hunks", "key"]).into();
    sorted(&kept)
}

/// Runs `command` in `dir`. On macOS `sh` only starts the shell that [`SHELL_DIR`] names, so looking
/// there first saves a process for each run. Elsewhere the directory does not exist.
fn output(command: &mut Command, dir: &Path) -> Output {
    let path = std::env::var("PATH").unwrap_or_default();
    command
        .env("PATH", format!("{SHELL_DIR}:{path}"))
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// Compares the evaluator with `sh` on every version of a pair.
fn check_evaluator(pair: &Pair, dir: &Path) -> Result<(), String> {
    let settle = |text: &str| -> String {
        let fields = text.split_inclusive([',', '\n']).map(|field| {
            let (cell, end) = field.split_at(field.len() - 1);
            let cell = if is_process(cell) { "process id" } else { cell };
            format!("{cell}{end}")
        });
        fields.collect()
    };
    for (on, expected) in pair.prints.iter().enumerate() {
        let text = version(&pair.old, &pair.hunks, on).join("\n") + "\n";
        std::fs::write(dir.join("version.sh"), &text).unwrap();
        let out = output(Command::new("sh").args(["-c", ". ./version.sh"]), dir);
        let printed = String::from_utf8(out.stdout).unwrap();
        let actual = out.status.success().then_some(printed);
        if actual.as_deref().map(settle) != expected.as_deref().map(settle) {
            return Err(format!(
                "{}: the evaluator is wrong\n{text}\nevaluator: {expected:?}\nsh: {actual:?}",
                pair.name
            ));
        }
    }
    Ok(())
}

/// A script as a file. With `returns`, comments and rows end with a carriage return as well, which
/// neither the shell nor CSV minds and which is no edit.
fn file(lines: &[String], returns: bool) -> String {
    let end = |line: &String| match line.starts_with('#') || line.starts_with("echo ") {
        true if returns && line != "echo " => "\r\n",
        _ => "\n",
    };
    lines
        .iter()
        .map(|line| format!("{line}{}", end(line)))
        .collect()
}

/// Runs the binary on a pair and compares its report with the rules. Both results describe the pair,
/// and a good one starts with the groups.
fn check_program(pair: &Pair, dir: &Path, seen: &mut Seen) -> Result<(Vec<usize>, String), String> {
    let old = file(&pair.old, pair.returns[0]);
    let new = file(&pair.new, pair.returns[1]);
    note(
        seen,
        "other line ends",
        old.contains('\r') != new.contains('\r'),
    );
    note(
        seen,
        "alike lines paired in an unequal block",
        pair.hunks.iter().any(|hunk| hunk.alike),
    );
    std::fs::write(dir.join("old.sh"), &old).unwrap();
    std::fs::write(dir.join("new.sh"), &new).unwrap();
    let key = pair.key.join(",");
    let args = ["old.sh", "new.sh", "--key", &key, "--run", RUN, "--json"];
    let out = output(
        Command::new(env!("CARGO_BIN_EXE_hunkblame")).args(args),
        dir,
    );
    let [printed, errors] = [&out.stdout, &out.stderr].map(|bytes| String::from_utf8_lossy(bytes));
    let report: Value = match out.status.code() {
        Some(0 | 1) => serde_json::from_str(&printed).unwrap_or_else(|_| json!(printed)),
        _ => Value::Null,
    };
    let runs = |on: usize| pair.tables[on].is_ok();
    let judged = if runs(0) && runs(pair.all()) {
        judge(pair, &report, seen)
    } else {
        Ok(Vec::new())
    };
    let own = |_| search(pair.hunks.len(), runs, &mut Seen::new());
    let groups = judged.clone().unwrap_or_else(own);
    let (code, expected) = expect(pair, &groups, seen);
    let actual = if report.is_object() {
        described(&report)
    } else {
        report
    };
    let text = format!(
        "{}, --key {key}\n--- old.sh\n{old}--- new.sh\n{new}--- expected, exit {code}\n\
         {expected:#}\n--- actual, {}\n{actual:#}\n{errors}",
        pair.name, out.status
    );
    judged.map_err(|reason| format!("{reason}\n{text}"))?;
    if out.status.code() == Some(code) && actual == expected {
        Ok((groups, text))
    } else {
        Err(format!("the report breaks the rules\n{text}"))
    }
}

/// Checks pairs until none is left or one fails, and counts what they reached.
fn work(next: &AtomicU64, failed: &AtomicBool) -> Result<BTreeMap<&'static str, usize>, String> {
    let dir = tempfile::tempdir().unwrap();
    let mut counts = BTreeMap::new();
    while !failed.load(Relaxed) {
        let seed = next.fetch_add(1, Relaxed);
        if seed > PAIRS {
            break;
        }
        let pair = Pair::new(seed);
        let mut seen = Seen::new();
        let sampled = if seed.is_multiple_of(SAMPLE) {
            check_evaluator(&pair, dir.path())
        } else {
            Ok(())
        };
        let checked = sampled.and_then(|()| check_program(&pair, dir.path(), &mut seen));
        if let Err(message) = checked {
            failed.store(true, Relaxed);
            return Err(format!(
                "{message}\nrun only this pair with\n\
                 HUNKBLAME_SEED={seed} cargo test --test random -- --nocapture"
            ));
        }
        for label in seen {
            *counts.entry(label).or_default() += 1;
        }
    }
    Ok(counts)
}

#[test]
fn random_pairs_follow_the_rules() {
    if let Ok(seed) = std::env::var("HUNKBLAME_SEED") {
        let pair = Pair::new(seed.parse().expect("HUNKBLAME_SEED is a number"));
        let dir = tempfile::tempdir().unwrap();
        let checked = check_evaluator(&pair, dir.path())
            .and_then(|()| check_program(&pair, dir.path(), &mut Seen::new()));
        return println!(
            "{}",
            checked.unwrap_or_else(|message| panic!("{message}")).1
        );
    }
    let (next, failed, start) = (AtomicU64::new(1), AtomicBool::new(false), Instant::now());
    let cores = std::thread::available_parallelism().map_or(4, usize::from);
    let threads = cores.div_ceil(2);
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    std::thread::scope(|scope| {
        let start = |_| scope.spawn(|| work(&next, &failed));
        let workers: Vec<_> = (0..threads).map(start).collect();
        for worker in workers {
            match worker.join().unwrap() {
                Ok(part) => part
                    .into_iter()
                    .for_each(|(l, n)| *counts.entry(l).or_default() += n),
                Err(message) => panic!("{message}"),
            }
        }
    });
    let count = |label: &str| counts.get(label).copied().unwrap_or_default();
    for label in COVERAGE.iter().chain(&[OTHER_GROUPS]) {
        println!("{:5} {label}", count(label));
    }
    println!("{PAIRS} pairs in {:.1} s", start.elapsed().as_secs_f64());
    let rare: Vec<&&str> = COVERAGE.iter().filter(|l| count(l) < AT_LEAST).collect();
    assert!(
        rare.is_empty(),
        "fewer than {AT_LEAST} pairs reach {rare:?}"
    );
}

/// The groups that the program finds for a pair, which has to follow the rules.
fn groups_of(key: &'static [&'static str], versions: [Vec<String>; 2]) -> Vec<Vec<usize>> {
    let pair = Pair::of(key, versions).unwrap();
    let dir = tempfile::tempdir().unwrap();
    match check_program(&pair, dir.path(), &mut Seen::new()) {
        Ok((groups, _)) => groups.into_iter().map(numbers).collect(),
        Err(message) => panic!("{message}"),
    }
}

/// The smallest failing sets on which another reading of the search for groups finds other groups.
///
/// Both have five hunks, and a guard that stops the script when just the edits of one set are made.
/// In the first case, going back to step 1 inside step 3 would give `[[1, 2, 3, 4], [5]]`. In the
/// second, starting a pass of [`shrink`] over after each group it takes away would give
/// `[[1, 2, 3], [4, 5]]`.
#[test]
fn groups_keep_the_chosen_reading() {
    let cases: [(&str, &[&[usize]]); 2] = [
        ("01100|11101|11011", &[&[1], &[2, 3, 4], &[5]]),
        (
            "10000|11000|10100|10010|10001|11110",
            &[&[1, 2, 5], &[3], &[4]],
        ),
    ];
    for (failing, expected) in cases {
        let script = |state: usize| {
            let mut lines: Vec<String> = SWITCHES.iter().map(|s| format!("{s}={state}")).collect();
            lines.push(Maker::case(0, failing, "exit 1"));
            lines.extend([
                "echo id,v".to_owned(),
                "echo 1,${a}${b}-${c}${d}-${e}".to_owned(),
            ]);
            lines
        };
        assert_eq!(
            groups_of(&["id"], [script(0), script(1)]),
            expected,
            "{failing}"
        );
    }
}

/// Two variables that are defined and used apart from each other are two groups, never one,
/// whichever way the lines are ordered and the edits go.
#[test]
fn independent_pairs_stay_apart() {
    let one_by_one = [
        "# q",
        "echo 1,x",
        "# r",
        "echo 2,x",
        "q=y",
        "echo 1,${q}",
        "r=z",
        "echo 2,${r}",
    ];
    let crossed = [
        "# q",
        "# r",
        "echo 1,x",
        "echo 2,x",
        "q=y",
        "r=z",
        "echo 1,${q}",
        "echo 2,${r}",
    ];
    let cases = [(one_by_one, [[1, 2], [3, 4]]), (crossed, [[1, 3], [2, 4]])];
    for (lines, expected) in cases {
        let script = |own: &[&str]| -> Vec<String> {
            ["set -u", "echo id,v"]
                .iter()
                .chain(own)
                .map(|&line| line.to_owned())
                .collect()
        };
        let (old, new) = (script(&lines[..4]), script(&lines[4..]));
        assert_eq!(
            groups_of(&["id"], [old.clone(), new.clone()]),
            expected,
            "{new:?}"
        );
        assert_eq!(groups_of(&["id"], [new, old]), expected, "undone");
    }
}
