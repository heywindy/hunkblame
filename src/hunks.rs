//! Splits the difference between two versions into numbered edits.

use similar::{Algorithm, DiffTag};
use std::ops::Range;

/// Most edits allowed; a set of edits is a `u64` with one bit each.
pub const MAX_HUNKS: usize = 64;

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
    /// Numbers the edits of all files, in the order given.
    pub fn new(files: Vec<Versions>) -> Result<Patch, String> {
        let mut patch = Patch::default();
        for file in files {
            patch.add(file);
        }
        match patch.hunks.len() {
            0..=MAX_HUNKS => Ok(patch),
            count => Err(format!("{count} edits found, at most {MAX_HUNKS} allowed")),
        }
    }

    /// Adds one file. A file that exists on one side only, or that is binary,
    /// is a single edit.
    fn add(&mut self, file: Versions) {
        let binary = |side: &Option<Vec<u8>>| side.as_ref().is_some_and(|text| text.contains(&0));
        let parts = match (&file.old, &file.new) {
            (old, new) if old == new => return,
            (Some(old), Some(new)) if !binary(&file.old) && !binary(&file.new) => {
                Parts::Lines(self.diff(&file.path, old, new))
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

    /// Diffs two texts by line. A block with as many old as new lines becomes
    /// one edit per line pair; any other block stays whole.
    fn diff(&mut self, path: &str, old: &[u8], new: &[u8]) -> Vec<Segment> {
        let (old_starts, new_starts) = (starts(old), starts(new));
        let (old, new) = (lines(old), lines(new));
        let mut segments = Vec::new();
        let mut done = 0;
        for (o, n) in blocks(&old, &new) {
            segments.push(Segment::Same(old_starts[done]..old_starts[o.start]));
            done = o.end;
            let pairs: Vec<(Range<usize>, Range<usize>)> = if o.len() == n.len() {
                o.zip(n).map(|(i, j)| (i..i + 1, j..j + 1)).collect()
            } else {
                vec![(o, n)]
            };
            for (o, n) in pairs {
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

    #[test]
    fn only_equal_sized_blocks_are_split() {
        assert_eq!(patch(Some("a\nb\n"), Some("c\nd\n")).hunks.len(), 2);
        assert_eq!(patch(Some("a\nb\n"), Some("c\nd\ne\n")).hunks.len(), 1);
    }
}
