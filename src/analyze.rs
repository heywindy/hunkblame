//! Works out which edits are enough, and which are needed, for each change.

use crate::run::Runner;
use crate::table::{Key, Table};
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashSet};
use std::rc::Rc;

/// What changed at a key.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Added,
    Removed,
    Count,
    Cell(String),
    Rows,
}

/// The value a change is about, in one output.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Count(usize),
    Cell(Option<String>),
    Rows(Vec<Vec<Option<String>>>),
}

/// Which groups of edits explain a change. Groups are given by index.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Cause {
    One(usize),
    Any(Vec<usize>),
    Together(Vec<usize>),
    Mixed {
        enough: Vec<usize>,
        needed: Vec<usize>,
    },
}

/// One change at one key, with its cause.
pub struct Change {
    pub key: Key,
    pub kind: Kind,
    pub old: Value,
    pub new: Value,
    pub cause: Cause,
}

/// Everything the report shows.
pub struct Analysis {
    pub key_columns: Vec<String>,
    pub shared_columns: Vec<String>,
    pub only_old: Vec<String>,
    pub only_new: Vec<String>,
    pub groups: Vec<Vec<usize>>,
    pub changes: Vec<Change>,
    pub no_effect: Vec<usize>,
    pub masked: Vec<(usize, Key)>,
    pub unstable_columns: Vec<String>,
    pub unstable_keys: Vec<Key>,
    pub runs: usize,
}

impl Analysis {
    /// Whether the output changed in rows or in columns.
    pub fn changed(&self) -> bool {
        !(self.changes.is_empty() && self.only_old.is_empty() && self.only_new.is_empty())
    }
}

/// The outputs with one group applied alone and with it taken out.
struct Trial {
    alone: Option<Rc<Table>>,
    without: Option<Rc<Table>>,
}

/// Orders key values as numbers when both are numbers, numbers first.
fn compare_keys(a: &Key, b: &Key) -> Ordering {
    let number = |s: &String| s.parse::<f64>().ok().filter(|n| n.is_finite());
    let one = |(a, b): (&String, &String)| match (number(a), number(b)) {
        (Some(x), Some(y)) => x.total_cmp(&y).then_with(|| a.cmp(b)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => a.cmp(b),
    };
    a.iter()
        .zip(b)
        .map(one)
        .find(|o| o.is_ne())
        .unwrap_or(Ordering::Equal)
}

/// Every key found in any of the tables, in order.
fn keys<'a>(tables: impl IntoIterator<Item = &'a Table>) -> Vec<Key> {
    let all: HashSet<&Key> = tables.into_iter().flat_map(|t| t.rows.keys()).collect();
    let mut all: Vec<Key> = all.into_iter().cloned().collect();
    all.sort_by(compare_keys);
    all
}

/// The columns of a table that are not in `except`.
fn columns_except(table: &Table, except: &BTreeSet<String>) -> Vec<String> {
    let columns = table.columns.iter().flatten();
    columns.filter(|c| !except.contains(*c)).cloned().collect()
}

/// The columns and keys that differ between two runs of the same version.
#[derive(Default)]
struct Unstable {
    columns: BTreeSet<String>,
    keys: HashSet<Key>,
}

impl Unstable {
    /// Adds what differs between `a` and `b`. A column goes before a key does:
    /// a key is unstable only if its row count differs, or if its rows still
    /// differ once the unstable columns are gone.
    fn add(&mut self, a: &Table, b: &Table) {
        if let (Some(x), Some(y)) = (&a.columns, &b.columns) {
            let lone = |c: &&String| !(x.contains(c) && y.contains(c));
            self.columns.extend(x.iter().chain(y).filter(lone).cloned());
        }
        let keys = keys([a, b]);
        for key in &keys {
            if a.count(key) != b.count(key) {
                self.keys.insert(key.clone());
                continue;
            }
            for column in columns_except(a, &self.columns) {
                let column = [column];
                if a.select(key, &column) != b.select(key, &column) {
                    self.columns.extend(column);
                }
            }
        }
        let stable = columns_except(a, &self.columns);
        for key in keys {
            if a.select(&key, &stable) != b.select(&key, &stable) {
                self.keys.insert(key);
            }
        }
    }

    /// Whether two outputs match in columns and rows, leaving out what is unstable.
    fn same(&self, a: &Table, b: &Table) -> bool {
        let columns = columns_except(a, &self.columns);
        if a.columns.is_some() && b.columns.is_some() {
            let set = |c: &[String]| c.iter().cloned().collect::<BTreeSet<_>>();
            if set(&columns) != set(&columns_except(b, &self.columns)) {
                return false;
            }
        }
        keys([a, b])
            .iter()
            .filter(|key| !self.keys.contains(*key))
            .all(|key| a.select(key, &columns) == b.select(key, &columns))
    }
}

/// The bit set of the edits in a group.
fn bits(group: &[usize]) -> u64 {
    group.iter().fold(0, |set, i| set | 1 << i)
}

/// The smallest set around edit `i` that still runs, found by dropping other
/// edits, farthest first and then lowest first, until none can be dropped.
fn needed_by(runner: &mut Runner, i: usize, count: usize) -> u64 {
    let mut order: Vec<usize> = (0..count).filter(|j| *j != i).collect();
    order.sort_by_key(|j| std::cmp::Reverse(j.abs_diff(i)));
    let mut set = runner.all();
    loop {
        let before = set;
        for j in &order {
            let smaller = set & !(1 << j);
            if smaller != set && runner.get(smaller).is_some() {
                set = smaller;
            }
        }
        if set == before {
            return set;
        }
    }
}

/// Puts edits that cannot run without each other in one group.
fn group(runner: &mut Runner) -> Vec<Vec<usize>> {
    let all = runner.all();
    let count = all.count_ones() as usize;
    let mut groups: Vec<u64> = (0..count).map(|i| 1 << i).collect();
    for i in 0..count {
        if runner.get(1 << i).is_some() {
            continue;
        }
        let set = needed_by(runner, i, count);
        let (joined, apart): (Vec<u64>, Vec<u64>) = groups.iter().partition(|g| *g & set != 0);
        groups = apart;
        groups.push(joined.iter().fold(0, |a, b| a | b));
    }
    if groups.iter().any(|g| runner.get(all & !g).is_none()) {
        groups = vec![all];
    }
    groups.sort_by_key(|g| g.trailing_zeros());
    let members = |g: &u64| (0..count).filter(|i| g >> i & 1 == 1).collect();
    groups.iter().map(members).collect()
}

/// The changes at `key`, each with its old and new value.
fn units(old: &Table, new: &Table, key: &Key, columns: &[String]) -> Vec<(Kind, Value, Value)> {
    let kinds = match (old.count(key), new.count(key)) {
        (0, _) => vec![Kind::Added],
        (_, 0) => vec![Kind::Removed],
        (1, 1) => columns.iter().cloned().map(Kind::Cell).collect(),
        (n, m) if n == m => vec![Kind::Rows],
        _ => vec![Kind::Count],
    };
    kinds
        .into_iter()
        .filter_map(|kind| {
            let before = value(old, key, &kind, columns);
            let after = value(new, key, &kind, columns);
            (before != after).then_some((kind, before, after))
        })
        .collect()
}

/// The value that a change of this kind is about. A cell has one only when the
/// key has a single row; otherwise the rows themselves stand in for it, which
/// never equals a cell.
fn value(table: &Table, key: &Key, kind: &Kind, columns: &[String]) -> Value {
    let owned = |columns: &[String]| {
        let rows = table.select(key, columns).into_iter();
        rows.map(|row| row.into_iter().map(|c| c.map(str::to_owned)).collect())
            .collect::<Vec<Vec<Option<String>>>>()
    };
    match kind {
        Kind::Added | Kind::Removed | Kind::Count => Value::Count(table.count(key)),
        Kind::Rows => Value::Rows(owned(columns)),
        Kind::Cell(column) => {
            let mut rows = owned(std::slice::from_ref(column));
            if rows.len() == 1 {
                Value::Cell(rows.remove(0).remove(0))
            } else {
                Value::Rows(rows)
            }
        }
    }
}

/// Names the cause from the groups that are enough and those that are needed.
fn cause(enough: Vec<usize>, needed: Vec<usize>) -> Cause {
    match (enough.as_slice(), needed.as_slice()) {
        ([a], [b]) if a == b => Cause::One(*a),
        ([_, _, ..], []) => Cause::Any(enough),
        ([], [_, _, ..]) => Cause::Together(needed),
        _ => Cause::Mixed { enough, needed },
    }
}

/// Runs the script as often as needed and explains every change.
pub fn analyze(mut runner: Runner) -> Result<Analysis, String> {
    let all = runner.all();
    let mut unstable = Unstable::default();
    let mut ends = Vec::new();
    if all != 0 {
        for (name, set) in [("old", 0), ("new", all)] {
            let failed = |e| format!("the {name} version does not run: {e}");
            let first = runner.fresh(set).map_err(failed)?;
            let second = runner.fresh(set).map_err(failed)?;
            unstable.add(&first, &second);
            ends.push(runner.remember(set, first));
        }
    } else {
        ends = vec![Rc::default(), Rc::default()];
    }
    let (old, new) = (ends[0].clone(), ends[1].clone());

    let groups = group(&mut runner);
    let trials: Vec<Trial> = groups
        .iter()
        .map(|g| Trial {
            alone: runner.get(bits(g)),
            without: runner.get(all & !bits(g)),
        })
        .collect();

    let old_columns = old.columns.clone().or(new.columns.clone());
    let new_columns = new.columns.clone().or(old.columns.clone());
    let (old_columns, new_columns) = (
        old_columns.unwrap_or_default(),
        new_columns.unwrap_or_default(),
    );
    let missing = |from: &[String], columns: &[String]| -> Vec<String> {
        let lone = columns.iter().filter(|c| !from.contains(c));
        lone.cloned().collect()
    };
    let compared: Vec<String> = old_columns
        .iter()
        .filter(|c| new_columns.contains(c))
        .filter(|c| !runner.key.contains(c) && !unstable.columns.contains(*c))
        .cloned()
        .collect();

    let tried = trials.iter().flat_map(|t| [&t.alone, &t.without]);
    let tables = tried.flatten().chain([&old, &new]).map(Rc::as_ref);
    let mut changes = Vec::new();
    let mut masked = Vec::new();
    for key in keys(tables) {
        if unstable.keys.contains(&key) {
            continue;
        }
        let units = units(&old, &new, &key, &compared);
        if units.is_empty() {
            let end = new.select(&key, &compared);
            let differs = |t: &Option<Rc<Table>>| {
                t.as_ref().is_some_and(|t| t.select(&key, &compared) != end)
            };
            let hidden = trials.iter().enumerate();
            let hidden = hidden.filter(|(_, t)| differs(&t.alone) || differs(&t.without));
            masked.extend(hidden.map(|(g, _)| (g, key.clone())));
        }
        for (kind, before, after) in units {
            let reached = |t: &Option<Rc<Table>>| {
                t.as_ref()
                    .is_some_and(|t| value(t, &key, &kind, &compared) == after)
            };
            let which = |test: &dyn Fn(&Trial) -> bool| -> Vec<usize> {
                (0..trials.len()).filter(|g| test(&trials[*g])).collect()
            };
            let enough = which(&|t| reached(&t.alone));
            let needed = which(&|t| !reached(&t.without));
            changes.push(Change {
                key: key.clone(),
                kind,
                old: before,
                new: after,
                cause: cause(enough, needed),
            });
        }
    }
    masked.sort_by_key(|(g, _)| *g);

    let same =
        |t: &Option<Rc<Table>>, end: &Table| t.as_ref().is_some_and(|t| unstable.same(t, end));
    let no_effect = (0..trials.len())
        .filter(|g| same(&trials[*g].alone, &old) && same(&trials[*g].without, &new))
        .collect();
    let mut unstable_keys: Vec<Key> = unstable.keys.iter().cloned().collect();
    unstable_keys.sort_by(compare_keys);
    Ok(Analysis {
        only_old: missing(&new_columns, &old_columns),
        only_new: missing(&old_columns, &new_columns),
        shared_columns: compared,
        groups,
        changes,
        no_effect,
        masked,
        unstable_columns: unstable.columns.into_iter().collect(),
        unstable_keys,
        runs: runner.runs,
        key_columns: runner.key,
    })
}
