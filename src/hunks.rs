//! Splits the difference between two versions into numbered edits.

use similar::{Algorithm, DiffTag};
use std::ops::Range;

/// Most edits allowed; a set of edits is a `u64` with one bit each.
pub const MAX_HUNKS: usize = 64;

/// Most combinations of an old and a new line of a block that are compared.
const MAX_COMBINATIONS: usize = 10_000;

/// Lines without their newline.
type Lines = Vec<Vec<u8>>;

/// A file in both versions, `None` where it does not exist.
pub struct Versions {
    pub path: String,
    pub old: Option<Vec<u8>>,
    pub new: Option<Vec<u8>>,
}

/// One edit: old lines replaced by new lines. Line numbers start at 1.
pub struct Hunk {
    pub path: String,
    pub old_start: usize,
    pub old_lines: Lines,
    pub new_start: usize,
    pub new_lines: Lines,
    /// `new file`, `deleted file` or `binary file` when the edit is a whole file.
    pub note: Option<&'static str>,
}

/// A stretch of a file, in bytes, so that each line brings its own end along.
enum Segment {
    /// Lines that both versions share, taken from the old one.
    Same(Range<usize>),
    /// An edit by index, and its lines in the old and in the new version.
    Edit(usize, Range<usize>, Range<usize>),
}

/// How a file is put together from edits.
enum Parts {
    /// One edit that swaps the whole file.
    Whole(usize),
    /// Shared lines and edits.
    Lines(Vec<Segment>),
}

/// Both versions of the files that differ, as shared lines and edits.
#[derive(Default)]
pub struct Patch {
    pub hunks: Vec<Hunk>,
    files: Vec<(Versions, Parts)>,
}

/// Splits a file into lines.
fn lines(text: &[u8]) -> Lines {
    let mut lines: Lines = text.split(|b| *b == b'\n').map(<[u8]>::to_vec).collect();
    if lines.last().is_some_and(Vec::is_empty) {
        lines.pop();
    }
    lines
}

/// Where the lines of a text start, and where the last one ends.
fn starts(text: &[u8]) -> Vec<usize> {
    let mut starts = vec![0];
    for line in text.split_inclusive(|b| *b == b'\n') {
        starts.push(starts[starts.len() - 1] + line.len());
    }
    starts
}

/// A line without its carriage return, so that a file saved with other line
/// ends is not one big edit.
fn content(line: &[u8]) -> &[u8] {
    line.strip_suffix(b"\r").unwrap_or(line)
}

/// The words of a line: its longest runs of letters, digits and `_`.
fn words(line: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(line)
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The length of the longest common subsequence of the words of two lines, or
/// 0 if the lines are not alike: when that is less than half of the words of
/// the line that has more.
fn common_words(old: &[String], new: &[String]) -> usize {
    let mut most = vec![0; new.len() + 1];
    for a in old {
        let mut corner = 0;
        for (j, b) in new.iter().enumerate() {
            let above = most[j + 1];
            most[j + 1] = if a == b {
                corner + 1
            } else {
                above.max(most[j])
            };
            corner = above;
        }
    }
    let common = most[new.len()];
    if 2 * common < old.len().max(new.len()) {
        return 0;
    }
    common
}

/// Pairs alike lines of a block, by index. No two pairs cross, and all pairs
/// together have the most words in common. Of several such ways it takes the
/// one that pairs the first two lines, else one that skips the first old line,
/// else one that skips the first new line, and so on with the lines after them.
fn alike_pairs(old: &[Vec<u8>], new: &[Vec<u8>]) -> Vec<(usize, usize)> {
    let words = |lines: &[Vec<u8>]| lines.iter().map(|line| words(line)).collect::<Vec<_>>();
    let (old, new) = (words(old), words(new));
    let mut common = vec![vec![0; new.len()]; old.len()];
    let mut best = vec![vec![0; new.len() + 1]; old.len() + 1];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            common[i][j] = common_words(&old[i], &new[j]);
            let paired = common[i][j] + best[i + 1][j + 1];
            best[i][j] = paired.max(best[i + 1][j]).max(best[i][j + 1]);
        }
    }
    let mut pairs = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < old.len() && j < new.len() {
        if common[i][j] > 0 && common[i][j] + best[i + 1][j + 1] == best[i][j] {
            pairs.push((i, j));
            (i, j) = (i + 1, j + 1);
        } else if best[i + 1][j] == best[i][j] {
            i += 1;
        } else {
            j += 1;
        }
    }
    pairs
}

/// Finds the blocks of adjacent differing lines.
fn blocks(old: &Lines, new: &Lines) -> Vec<(Range<usize>, Range<usize>)> {
    let old: Vec<&[u8]> = old.iter().map(|line| content(line)).collect();
    let new: Vec<&[u8]> = new.iter().map(|line| content(line)).collect();
    let mut blocks: Vec<(Range<usize>, Range<usize>)> = Vec::new();
    for op in similar::capture_diff_slices(Algorithm::Myers, &old, &new) {
        let (tag, o, n) = op.as_tag_tuple();
        match blocks.last_mut() {
            _ if tag == DiffTag::Equal => {}
            Some((lo, ln)) if lo.end == o.start && ln.end == n.start => {
                lo.end = o.end;
                ln.end = n.end;
            }
            _ => blocks.push((o, n)),
        }
    }
    blocks
}

impl Patch {
    /// Numbers the edits of all files, in the order given. If pairing alike
    /// lines gives too many edits, it is not done in any file.
    pub fn new(files: Vec<Versions>) -> Result<Patch, String> {
        let mut patch = Patch::default();
        for file in files {
            patch.add(file, true);
        }
        if patch.hunks.len() > MAX_HUNKS {
            for (file, _) in std::mem::take(&mut patch).files {
                patch.add(file, false);
            }
        }
        match patch.hunks.len() {
            0..=MAX_HUNKS => Ok(patch),
            count => Err(format!("{count} edits found, at most {MAX_HUNKS} allowed")),
        }
    }

    /// Adds one file. A file that exists on one side only, or that is binary,
    /// is a single edit.
    fn add(&mut self, file: Versions, pair: bool) {
        let binary = |side: &Option<Vec<u8>>| side.as_ref().is_some_and(|text| text.contains(&0));
        let parts = match (&file.old, &file.new) {
            (old, new) if old == new => return,
            (Some(old), Some(new)) if !binary(&file.old) && !binary(&file.new) => {
                Parts::Lines(self.diff(&file.path, old, new, pair))
            }
            _ => {
                let note = match (&file.old, &file.new) {
                    _ if binary(&file.old) || binary(&file.new) => "binary file",
                    (None, _) => "new file",
                    _ => "deleted file",
                };
                let show = |side: &Option<Vec<u8>>| match side {
                    Some(text) if note != "binary file" => lines(text),
                    _ => Vec::new(),
                };
                self.hunks.push(Hunk {
                    path: file.path.clone(),
                    old_start: 1,
                    old_lines: show(&file.old),
                    new_start: 1,
                    new_lines: show(&file.new),
                    note: Some(note),
                });
                Parts::Whole(self.hunks.len() - 1)
            }
        };
        self.files.push((file, parts));
    }

    /// Diffs two texts by line. A block with as many old as new lines is split
    /// into line pairs by position. In any other block alike lines are paired
    /// if `pair` is set and there are not too many to compare. Each pair is an
    /// edit, and so is what is left before, between or after pairs.
    fn diff(&mut self, path: &str, old: &[u8], new: &[u8], pair: bool) -> Vec<Segment> {
        let (old_starts, new_starts) = (starts(old), starts(new));
        let (old, new) = (lines(old), lines(new));
        let mut segments = Vec::new();
        let mut done = 0;
        for (o, n) in blocks(&old, &new) {
            segments.push(Segment::Same(old_starts[done]..old_starts[o.start]));
            done = o.end;
            let few = self.hunks.len() <= MAX_HUNKS && o.len() * n.len() <= MAX_COMBINATIONS;
            let pairs: Vec<(usize, usize)> = if o.len() == n.len() {
                o.clone().zip(n.clone()).collect()
            } else if pair && few {
                let pairs = alike_pairs(&old[o.clone()], &new[n.clone()]).into_iter();
                pairs.map(|(i, j)| (o.start + i, n.start + j)).collect()
            } else {
                Vec::new()
            };
            let mut parts = Vec::new();
            let (mut i, mut j) = (o.start, n.start);
            for (a, b) in pairs {
                parts.extend([(i..a, j..b), (a..a + 1, b..b + 1)]);
                (i, j) = (a + 1, b + 1);
            }
            parts.push((i..o.end, j..n.end));
            for (o, n) in parts {
                let old_bytes = old_starts[o.start]..old_starts[o.end];
                let new_bytes = new_starts[n.start]..new_starts[n.end];
                let same = |(a, b): (&Vec<u8>, &Vec<u8>)| content(a) == content(b);
                if o.len() == n.len() && old[o.clone()].iter().zip(&new[n.clone()]).all(same) {
                    segments.push(Segment::Same(old_bytes));
                    continue;
                }
                segments.push(Segment::Edit(self.hunks.len(), old_bytes, new_bytes));
                self.hunks.push(Hunk {
                    path: path.to_owned(),
                    old_start: o.start + 1,
                    old_lines: old[o].to_vec(),
                    new_start: n.start + 1,
                    new_lines: new[n].to_vec(),
                    note: None,
                });
            }
        }
        segments.push(Segment::Same(old_starts[done]..old_starts[old.len()]));
        segments
    }

    /// The paths of the files that differ, in the order of the file numbers.
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.files
            .iter()
            .map(|(versions, _)| versions.path.as_str())
    }

    /// The set holding every edit.
    pub fn all(&self) -> u64 {
        (0..self.hunks.len()).fold(0, |set, i| set | 1 << i)
    }

    /// File number `file` with the edits in `set` applied, or `None` when it
    /// does not exist in that version. No edits gives the old file and all
    /// edits the new one, byte for byte. A last line without a line feed gets
    /// one when another line follows it.
    pub fn apply(&self, file: usize, set: u64) -> Option<Vec<u8>> {
        let (versions, parts) = &self.files[file];
        let segments = match parts {
            _ if set == 0 => return versions.old.clone(),
            _ if set == self.all() => return versions.new.clone(),
            Parts::Whole(edit) if set >> edit & 1 == 1 => return versions.new.clone(),
            Parts::Whole(_) => return versions.old.clone(),
            Parts::Lines(segments) => segments,
        };
        let (old, new) = (versions.old.as_ref()?, versions.new.as_ref()?);
        let mut text = Vec::new();
        for segment in segments {
            let lines = match segment {
                Segment::Edit(i, _, lines) if set >> i & 1 == 1 => &new[lines.clone()],
                Segment::Same(lines) | Segment::Edit(_, lines, _) => &old[lines.clone()],
            };
            if !lines.is_empty() && text.last().is_some_and(|end| *end != b'\n') {
                text.push(b'\n');
            }
            text.extend_from_slice(lines);
        }
        Some(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A patch of one file.
    fn patch(old: Option<&str>, new: Option<&str>) -> Patch {
        let bytes = |text: &str| text.as_bytes().to_vec();
        Patch::new(vec![Versions {
            path: "f".to_owned(),
            old: old.map(bytes),
            new: new.map(bytes),
        }])
        .unwrap()
    }

    #[test]
    fn no_edits_and_all_edits_give_the_files_back() {
        let texts = [
            None,
            Some(""),
            Some("a"),
            Some("a\n"),
            Some("a\n\n"),
            Some("\n"),
            Some("a\r\nb"),
            Some("x\ny\nz\n"),
            Some("x\nz\ny"),
            Some("bin\0ary"),
        ];
        for old in texts {
            for new in texts.iter().filter(|new| **new != old) {
                let patch = patch(old, *new);
                let text = |set| patch.apply(0, set).map(|t| String::from_utf8(t).unwrap());
                assert_eq!(text(0).as_deref(), old, "{old:?} {new:?}");
                if patch.all() != 0 {
                    assert_eq!(text(patch.all()).as_deref(), *new, "{old:?} {new:?}");
                }
            }
        }
    }

    /// Edit 1 is in the first line and edit 2 at the end of the file, except for
    /// a last line that both versions share, which ends as in the old one.
    #[test]
    fn the_last_line_ends_as_where_it_comes_from() {
        for (o, n) in [("", ""), ("", "\n"), ("\n", ""), ("\n", "\n")] {
            let cases = [
                (
                    "added",
                    format!("a\nb{o}"),
                    format!("x\nb\nc{n}"),
                    [format!("x\nb{o}"), format!("a\nb\nc{n}")],
                ),
                (
                    "deleted",
                    format!("a\nb\nc{o}"),
                    format!("x\nb{n}"),
                    [format!("x\nb\nc{o}"), "a\nb\n".to_owned()],
                ),
                (
                    "changed",
                    format!("a\nb\nc{o}"),
                    format!("x\nb\nd{n}"),
                    [format!("x\nb\nc{o}"), format!("a\nb\nd{n}")],
                ),
                (
                    "shared",
                    format!("a\nb\nc{o}"),
                    format!("x\ny\nc{n}"),
                    [format!("x\nb\nc{o}"), format!("a\ny\nc{o}")],
                ),
                (
                    "blank and added",
                    format!("a\nb{o}"),
                    "x\nb\n\n".to_owned(),
                    [format!("x\nb{o}"), "a\nb\n\n".to_owned()],
                ),
                (
                    "blank and deleted",
                    "a\nb\n\n".to_owned(),
                    format!("x\nb{n}"),
                    ["x\nb\n\n".to_owned(), "a\nb\n".to_owned()],
                ),
            ];
            for (what, old, new, alone) in cases {
                let patch = patch(Some(&old), Some(&new));
                let text = |set| String::from_utf8(patch.apply(0, set).unwrap()).unwrap();
                assert_eq!(patch.hunks.len(), 2, "{what}: {old:?} {new:?}");
                assert_eq!([text(1), text(2)], alone, "{what}: {old:?} {new:?}");
                assert_eq!([text(0), text(3)], [old, new], "{what}");
            }
        }
    }

    #[test]
    fn a_file_on_one_side_only_is_one_edit() {
        let added = patch(None, Some("a\nb\n"));
        assert_eq!(added.hunks.len(), 1);
        assert_eq!(added.hunks[0].note, Some("new file"));
        assert_eq!(added.hunks[0].new_lines.len(), 2);
        let deleted = patch(Some("a\nb\n"), None);
        assert_eq!(deleted.hunks[0].note, Some("deleted file"));
    }

    #[test]
    fn other_line_ends_are_not_an_edit() {
        assert_eq!(patch(Some("a\nb\n"), Some("a\r\nb\r\n")).hunks.len(), 0);
        let mixed = patch(Some("a\nb\nc\n"), Some("a\r\nx\r\nc\r\n"));
        assert_eq!(mixed.hunks.len(), 1);
        assert_eq!(mixed.hunks[0].old_start, 2);
    }

    /// The edits between two texts whose lines are separated by `|`, written as
    /// `old|lines>new|lines`.
    fn edits(old: &str, new: &str) -> Vec<String> {
        let text = |lines: &str| lines.replace('|', "\n") + "\n";
        let join = |lines: &Lines| String::from_utf8(lines.join(&b'|')).unwrap();
        let patch = patch(Some(&text(old)), Some(&text(new)));
        let edits = patch.hunks.iter();
        edits
            .map(|hunk| format!("{}>{}", join(&hunk.old_lines), join(&hunk.new_lines)))
            .collect()
    }

    #[test]
    fn only_alike_lines_of_unequal_blocks_are_paired() {
        assert_eq!(edits("a|b", "c|d"), ["a>c", "b>d"]);
        assert_eq!(edits("a|b", "c|d|e"), ["a|b>c|d|e"]);
        assert_eq!(edits(")", "(|)("), [")>(|)("]);
    }

    #[test]
    fn a_changed_line_is_told_from_its_new_neighbours() {
        let (paid, both) = (
            "where status = 'paid'",
            "where status in ('paid', 'settled')",
        );
        let amount = "  and amount > 0";
        let changed = format!("{paid}>{both}");
        let added = format!(">{amount}");
        assert_eq!(
            edits(paid, &format!("{both}|{amount}")),
            [changed.clone(), added.clone()]
        );
        assert_eq!(
            edits(paid, &format!("{amount}|{both}")),
            [added, changed.clone()]
        );
        assert_eq!(
            edits(&format!("{paid}|{amount}"), both),
            [changed, format!("{amount}>")]
        );
        assert_eq!(edits("a 1|b 1", "a 2|x|b 2"), ["a 1>a 2", ">x", "b 1>b 2"]);
    }

    #[test]
    fn of_equal_ways_the_first_one_counts() {
        assert_eq!(edits("a 1", "a 2|a 3"), ["a 1>a 2", ">a 3"]);
        assert_eq!(edits("a 1|a 2", "a 3"), ["a 1>a 3", "a 2>"]);
        assert_eq!(edits("a 1|b 1", "b 2|a 2|c"), ["a 1>", "b 1>b 2", ">a 2|c"]);
    }

    #[test]
    fn blocks_of_more_than_10000_combinations_stay_whole() {
        let count = |o: usize, n: usize| {
            let side = |first: &str, letter: &str, lines: usize| {
                let rest = (1..lines).map(|i| format!("|{letter}{i}"));
                first.to_owned() + &rest.collect::<String>()
            };
            edits(&side("a 1", "b", o), &side("a 2", "c", n)).len()
        };
        assert_eq!([count(125, 80), count(101, 99), count(101, 100)], [2, 2, 1]);
    }

    #[test]
    fn lines_are_not_paired_when_that_gives_too_many_edits() {
        let file = |blocks: usize| {
            let text = |block: fn(usize) -> String| {
                let blocks = (0..blocks).map(|i| format!("{}\nsame{i}\n", block(i)));
                Some(blocks.collect::<String>().into_bytes())
            };
            Versions {
                path: "f".to_owned(),
                old: text(|i| format!("a{i} 1")),
                new: text(|i| format!("a{i} 2\nb{i}")),
            }
        };
        let count = |one, two| {
            let patch = Patch::new(vec![file(one), file(two)]);
            patch.map(|patch| patch.hunks.len())
        };
        assert_eq!(count(16, 16), Ok(64));
        assert_eq!(count(16, 17), Ok(33));
        assert_eq!(count(32, 32), Ok(64));
        let message = "65 edits found, at most 64 allowed";
        assert_eq!(count(32, 33), Err(message.to_owned()));
    }

    #[test]
    fn bytes_that_are_not_utf8_are_kept() {
        let file = Versions {
            path: "f".to_owned(),
            old: Some(b"caf\xe9 1\n".to_vec()),
            new: Some(b"x\ncaf\xe9 2\n".to_vec()),
        };
        let patch = Patch::new(vec![file]).unwrap();
        let texts = [0, 1, 2, 3].map(|set| patch.apply(0, set).unwrap());
        let expected: [&[u8]; 4] = [
            b"caf\xe9 1\n",
            b"x\ncaf\xe9 1\n",
            b"caf\xe9 2\n",
            b"x\ncaf\xe9 2\n",
        ];
        assert_eq!(texts, expected);
    }

    /// Makes the edits of each set in the old lines, from the last one up.
    #[test]
    fn every_set_of_edits_keeps_the_lines_in_order() {
        let cases = [
            ("s|a 1|b 1|c|t", "s|x|a 2|b 2|y|z|t", 4),
            ("a 1|c|d|b 1", "a 2|b 2", 3),
            ("a 1|s|b 1|c 1", "a 2|x|s|y|c 2|b 2|z", 5),
        ];
        for (old, new, count) in cases {
            let text = |lines: &str| lines.replace('|', "\n") + "\n";
            let patch = patch(Some(&text(old)), Some(&text(new)));
            assert_eq!(patch.hunks.len(), count, "{old} {new}");
            for set in 0..=patch.all() {
                let mut lines = super::lines(text(old).as_bytes());
                let hunks = patch.hunks.iter().enumerate().rev();
                for (_, hunk) in hunks.filter(|(i, _)| set >> i & 1 == 1) {
                    let start = hunk.old_start - 1;
                    let end = start + hunk.old_lines.len();
                    lines.splice(start..end, hunk.new_lines.clone());
                }
                let expected = String::from_utf8(lines.join(&b'\n')).unwrap() + "\n";
                let actual = String::from_utf8(patch.apply(0, set).unwrap()).unwrap();
                assert_eq!(actual, expected, "{old} {new} {set:b}");
            }
        }
    }
}
