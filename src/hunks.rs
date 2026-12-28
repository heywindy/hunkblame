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

/// A stretch of a file: lines both versions share, or an edit by index.
enum Segment {
    Same(Lines),
    Edit(usize),
}

/// How a file is put together from edits.
enum File {
    /// Shared lines and edits. The flags tell which version ends with a newline.
    Lines {
        segments: Vec<Segment>,
        old_newline: bool,
        new_newline: bool,
    },
    /// One edit that swaps the whole file.
    Whole { edit: usize, versions: Versions },
}

/// Both versions of the files that differ, as shared lines and edits.
#[derive(Default)]
pub struct Patch {
    pub hunks: Vec<Hunk>,
    files: Vec<File>,
}

/// Splits a file into lines.
fn lines(text: &[u8]) -> Lines {
    let mut lines: Lines = text.split(|b| *b == b'\n').map(<[u8]>::to_vec).collect();
    if lines.last().is_some_and(Vec::is_empty) {
        lines.pop();
    }
    lines
}

/// Finds the blocks of adjacent differing lines.
fn blocks(old: &[Vec<u8>], new: &[Vec<u8>]) -> Vec<(Range<usize>, Range<usize>)> {
    let mut blocks: Vec<(Range<usize>, Range<usize>)> = Vec::new();
    for op in similar::capture_diff_slices(Algorithm::Myers, old, new) {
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
        let file = match (&file.old, &file.new) {
            (old, new) if old == new => return,
            (Some(old), Some(new)) if !binary(&file.old) && !binary(&file.new) => {
                self.diff(&file.path, old, new)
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
                File::Whole {
                    edit: self.hunks.len() - 1,
                    versions: file,
                }
            }
        };
        self.files.push(file);
    }

    /// Diffs two texts by line. A block with as many old as new lines becomes
    /// one edit per line pair; any other block stays whole.
    fn diff(&mut self, path: &str, old_text: &[u8], new_text: &[u8]) -> File {
        let (old, new) = (lines(old_text), lines(new_text));
        let mut segments = Vec::new();
        let mut done = 0;
        for (o, n) in blocks(&old, &new) {
            segments.push(Segment::Same(old[done..o.start].to_vec()));
            done = o.end;
            let pairs: Vec<(Range<usize>, Range<usize>)> = if o.len() == n.len() {
                o.zip(n).map(|(i, j)| (i..i + 1, j..j + 1)).collect()
            } else {
                vec![(o, n)]
            };
            for (o, n) in pairs {
                if old[o.clone()] == new[n.clone()] {
                    segments.push(Segment::Same(old[o].to_vec()));
                    continue;
                }
                segments.push(Segment::Edit(self.hunks.len()));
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
        segments.push(Segment::Same(old[done..].to_vec()));
        File::Lines {
            segments,
            old_newline: old_text.ends_with(b"\n"),
            new_newline: new_text.ends_with(b"\n"),
        }
    }

    /// The set holding every edit.
    pub fn all(&self) -> u64 {
        (0..self.hunks.len()).fold(0, |set, i| set | 1 << i)
    }

    /// File number `file` with the edits in `set` applied, or `None` when it
    /// does not exist in that version. No edits gives the old file and all
    /// edits the new one, byte for byte.
    pub fn apply(&self, file: usize, set: u64) -> Option<Vec<u8>> {
        let (segments, newline) = match &self.files[file] {
            File::Whole { edit, versions } if set >> edit & 1 == 1 => return versions.new.clone(),
            File::Whole { versions, .. } => return versions.old.clone(),
            File::Lines {
                segments,
                new_newline,
                ..
            } if set != 0 && set == self.all() => (segments, *new_newline),
            File::Lines {
                segments,
                old_newline,
                ..
            } => (segments, *old_newline),
        };
        let mut text = Vec::new();
        for segment in segments {
            let lines = match segment {
                Segment::Same(lines) => lines,
                Segment::Edit(i) if set >> i & 1 == 1 => &self.hunks[*i].new_lines,
                Segment::Edit(i) => &self.hunks[*i].old_lines,
            };
            for line in lines {
                text.extend_from_slice(line);
                text.push(b'\n');
            }
        }
        if !newline {
            text.pop();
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
    fn only_equal_sized_blocks_are_split() {
        assert_eq!(patch(Some("a\nb\n"), Some("c\nd\n")).hunks.len(), 2);
        assert_eq!(patch(Some("a\nb\n"), Some("c\nd\ne\n")).hunks.len(), 1);
    }
}
