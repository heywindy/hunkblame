//! Splits the difference between two scripts into numbered edits.

use similar::{Algorithm, DiffTag};
use std::ops::Range;

/// Most edits a script may have; a set of edits is a `u64` with one bit each.
pub const MAX_HUNKS: usize = 64;

/// One edit: old lines replaced by new lines. Line numbers start at 1.
pub struct Hunk {
    pub old_start: usize,
    pub old_lines: Vec<Vec<u8>>,
    pub new_start: usize,
    pub new_lines: Vec<Vec<u8>>,
}

/// A stretch of the script: lines both versions share, or an edit by index.
enum Segment {
    Same(Vec<Vec<u8>>),
    Edit(usize),
}

/// Both versions of a script, as shared lines and edits.
pub struct Script {
    pub hunks: Vec<Hunk>,
    segments: Vec<Segment>,
}

/// Splits a file into lines without their newline.
fn lines(text: &[u8]) -> Vec<Vec<u8>> {
    let mut lines: Vec<Vec<u8>> = text.split(|b| *b == b'\n').map(<[u8]>::to_vec).collect();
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

impl Script {
    /// Diffs two versions by line. A block with as many old as new lines
    /// becomes one edit per line pair; any other block stays whole.
    pub fn diff(old: &[u8], new: &[u8]) -> Result<Script, String> {
        let (old, new) = (lines(old), lines(new));
        let mut script = Script {
            hunks: Vec::new(),
            segments: Vec::new(),
        };
        let mut done = 0;
        for (o, n) in blocks(&old, &new) {
            script.same(&old[done..o.start]);
            done = o.end;
            if o.len() == n.len() {
                for (i, j) in o.zip(n) {
                    script.edit(&old, i..i + 1, &new, j..j + 1);
                }
            } else {
                script.edit(&old, o, &new, n);
            }
        }
        script.same(&old[done..]);
        if script.hunks.len() > MAX_HUNKS {
            let count = script.hunks.len();
            return Err(format!("{count} edits found, at most {MAX_HUNKS} allowed"));
        }
        Ok(script)
    }

    /// Appends lines both versions share.
    fn same(&mut self, lines: &[Vec<u8>]) {
        self.segments.push(Segment::Same(lines.to_vec()));
    }

    /// Appends an edit, or shared lines when both sides turn out equal.
    fn edit(&mut self, old: &[Vec<u8>], o: Range<usize>, new: &[Vec<u8>], n: Range<usize>) {
        if old[o.clone()] == new[n.clone()] {
            return self.same(&old[o]);
        }
        self.segments.push(Segment::Edit(self.hunks.len()));
        self.hunks.push(Hunk {
            old_start: o.start + 1,
            old_lines: old[o].to_vec(),
            new_start: n.start + 1,
            new_lines: new[n].to_vec(),
        });
    }

    /// The set holding every edit.
    pub fn all(&self) -> u64 {
        (0..self.hunks.len()).fold(0, |set, i| set | 1 << i)
    }

    /// The old version with the edits in `set` applied.
    pub fn apply(&self, set: u64) -> Vec<u8> {
        let mut text = Vec::new();
        for segment in &self.segments {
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
        text
    }
}
