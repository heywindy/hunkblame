//! Works out which edits are enough, and which are needed, for each change.

use crate::run::Runner;
use crate::table::{Key, Table, View};
use std::collections::{BTreeSet, HashSet};

/// What changed at a key. A cell is given by its place in `shared_columns`.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Added,
    Removed,
    Count,
    Cell(usize),
    Rows,
}

/// The value a change is about, in one output.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Count(usize),
    Cell(String),
    Rows(Vec<Vec<String>>),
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

/// Everything the reports show.
#[derive(Default)]
pub struct Analysis {
    pub key_columns: Vec<String>,
    /// The columns that are compared: in both versions, stable, not in the key.
    pub shared_columns: Vec<String>,
    pub only_old: Vec<String>,
    pub only_new: Vec<String>,
    pub groups: Vec<Vec<usize>>,
    pub changes: Vec<Change>,
    /// Groups that change nothing, alone or with the others.
    pub no_effect: Vec<usize>,
    /// A group, and a key that ends up unchanged although the group acts on it.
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

/// A change before its cause is known, with the groups found so far.
struct Unit {
    key: Key,
    kind: Kind,
    old: Value,
    new: Value,
    enough: Vec<usize>,
    needed: Vec<usize>,
}

/// What key values are sorted by: numbers first, by size, then text.
fn order(key: &Key) -> Vec<(bool, i64, String)> {
    let rank = |s: &String| match s.parse::<f64>() {
        Ok(n) if n.is_finite() => {
            let bits = n.to_bits() as i64;
            (false, bits ^ (((bits >> 63) as u64) >> 1) as i64)
        }
        _ => (true, 0),
    };
    let ranked = key.iter().map(|s| (rank(s), s.clone()));
    ranked.map(|((text, n), s)| (text, n, s)).collect()
}

/// Copies keys out in order.
fn sorted<'a>(keys: impl IntoIterator<Item = &'a Key>) -> Vec<Key> {
    let mut keys: Vec<Key> = keys.into_iter().cloned().collect();
    keys.sort_by_cached_key(order);
    keys
}

/// Every key found in any of the tables.
fn keys<'a>(tables: impl IntoIterator<Item = &'a Table>) -> HashSet<&'a Key> {
    tables.into_iter().flat_map(Table::keys).collect()
}

/// The columns and keys that differ between two runs of the same version.
#[derive(Default)]
struct Unstable {
    columns: BTreeSet<String>,
    keys: HashSet<Key>,
}

impl Unstable {
    /// Compares pairs of runs. Columns go first: a key is unstable only if its
    /// row count differs, or if its rows still differ without those columns.
    fn find(pairs: &[(&Table, &Table)]) -> Unstable {
        let mut unstable = Unstable::default();
        for (a, b) in pairs {
            if let (Some(x), Some(y)) = (&a.columns, &b.columns) {
                let lone = |c: &&String| !(x.contains(c) && y.contains(c));
                let lone = x.iter().chain(y).filter(lone).cloned();
                unstable.columns.extend(lone);
            }
            let columns = unstable.stable_columns(a);
            let (x, y) = (a.view(&columns), b.view(&columns));
            for key in keys([*a, *b]) {
                if x.count(key) != y.count(key) {
                    unstable.keys.insert(key.clone());
                } else if !x.same(&y, key) {
                    let differs = |c: &&String| {
                        let column = std::slice::from_ref(*c);
                        !a.view(column).same(&b.view(column), key)
                    };
                    let found: Vec<String> = columns.iter().filter(differs).cloned().collect();
                    unstable.columns.extend(found);
                }
            }
        }
        for (a, b) in pairs {
            let columns = unstable.stable_columns(a);
            let (x, y) = (a.view(&columns), b.view(&columns));
            let differ = keys([*a, *b]).into_iter().filter(|k| !x.same(&y, k));
            unstable.keys.extend(differ.cloned());
        }
        unstable
    }

    /// The columns of a table that are not unstable.
    fn stable_columns(&self, table: &Table) -> Vec<String> {
        let columns = table.columns.iter().flatten();
        let stable = columns.filter(|c| !self.columns.contains(*c));
        stable.cloned().collect()
    }

    /// Whether two outputs match in columns and rows, leaving out what is unstable.
    fn same(&self, a: &Table, b: &Table) -> bool {
        let (x, y) = (self.stable_columns(a), self.stable_columns(b));
        let set = |columns: &[String]| columns.iter().cloned().collect::<BTreeSet<_>>();
        if a.columns.is_some() && b.columns.is_some() && set(&x) != set(&y) {
            return false;
        }
        let (x, y) = (a.view(&x), b.view(&x));
        let mut keys = keys([a, b]).into_iter();
        keys.all(|key| self.keys.contains(key) || x.same(&y, key))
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
            if smaller != set && runner.works(smaller) {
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
    runner.fill(&groups);
    for i in 0..count {
        if runner.works(1 << i) {
            continue;
        }
        let set = needed_by(runner, i, count);
        let (joined, apart): (Vec<u64>, Vec<u64>) = groups.iter().partition(|g| *g & set != 0);
        groups = apart;
        groups.push(joined.iter().fold(0, |a, b| a | b));
    }
    let without: Vec<u64> = groups.iter().map(|g| all & !g).collect();
    runner.fill(&without);
    if without.iter().any(|set| !runner.works(*set)) {
        groups = vec![all];
    }
    groups.sort_by_key(|g| g.trailing_zeros());
    let members = |g: &u64| (0..count).filter(|i| g >> i & 1 == 1).collect();
    groups.iter().map(members).collect()
}

/// The changes at `key`, each with its old and new value.
fn units(old: &View, new: &View, key: &Key) -> Vec<(Kind, Value, Value)> {
    let owned = |row: &Vec<Option<&str>>| -> Vec<String> {
        let cells = row.iter().map(|c| c.unwrap_or_default().to_owned());
        cells.collect()
    };
    let (before, after) = (old.rows(key), new.rows(key));
    let count = |kind| vec![(kind, Value::Count(before.len()), Value::Count(after.len()))];
    match (before.as_slice(), after.as_slice()) {
        ([], _) => count(Kind::Added),
        (_, []) => count(Kind::Removed),
        ([x], [y]) => {
            let cells = owned(x).into_iter().zip(owned(y)).enumerate();
            cells
                .filter(|(_, (x, y))| x != y)
                .map(|(i, (x, y))| (Kind::Cell(i), Value::Cell(x), Value::Cell(y)))
                .collect()
        }
        (x, y) if x.len() != y.len() => count(Kind::Count),
        (x, y) if x == y => Vec::new(),
        (x, y) => {
            let rows = |rows: &[Vec<Option<&str>>]| Value::Rows(rows.iter().map(owned).collect());
            vec![(Kind::Rows, rows(x), rows(y))]
        }
    }
}

/// Whether an output has the new value of a change.
fn reached(output: &View, unit: &Unit) -> bool {
    match (&unit.kind, &unit.new) {
        (_, Value::Count(n)) => output.count(&unit.key) == *n,
        (Kind::Cell(column), Value::Cell(new)) => output.cell(&unit.key, *column) == Some(new),
        (_, Value::Rows(new)) => {
            let rows = output.rows(&unit.key).into_iter();
            let known = rows.map(|row| row.into_iter().collect::<Option<Vec<&str>>>());
            known.eq(new
                .iter()
                .map(|row| Some(row.iter().map(String::as_str).collect())))
        }
        _ => false,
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

/// The columns in `these` that are missing from `others`.
fn missing(these: &[String], others: &[String]) -> Vec<String> {
    let lone = these.iter().filter(|c| !others.contains(c));
    lone.cloned().collect()
}

/// Runs the script as often as needed and explains every change.
///
/// The old and the new version run first and once more at the very end. A
/// column that follows the clock then differs between the two runs whenever it
/// could have differed anywhere in between.
pub fn analyze(mut runner: Runner) -> Result<Analysis, String> {
    let all = runner.all();
    if all == 0 {
        return Ok(Analysis::default());
    }
    let failed = |name, e| format!("the {name} version does not run: {e}");
    runner.fill(&[0, all]);
    let old = runner.table(0).map_err(|e| failed("old", e))?;
    let new = runner.table(all).map_err(|e| failed("new", e))?;
    let groups = group(&mut runner);
    let again = runner.again(&[0, all]).into_iter().zip(["old", "new"]);
    let again = again.map(|(table, name)| {
        table.map_err(|e| format!("the {name} version ran once, then failed: {e}"))
    });
    let again: Vec<Table> = again.collect::<Result<_, _>>()?;
    let unstable = Unstable::find(&[(&old, &again[0]), (&new, &again[1])]);
    drop(again);

    let columns = |table: &Table, other: &Table| {
        let known = table.columns.clone().or(other.columns.clone());
        known.unwrap_or_default()
    };
    let (old_columns, new_columns) = (columns(&old, &new), columns(&new, &old));
    let compared: Vec<String> = old_columns
        .iter()
        .filter(|c| new_columns.contains(c))
        .filter(|c| !runner.key.contains(c) && !unstable.columns.contains(*c))
        .cloned()
        .collect();

    let (old_view, new_view) = (old.view(&compared), new.view(&compared));
    let mut changes = Vec::new();
    let mut changed = HashSet::new();
    for key in sorted(keys([&old, &new])) {
        if unstable.keys.contains(&key) {
            continue;
        }
        for (kind, old, new) in units(&old_view, &new_view, &key) {
            changed.insert(key.clone());
            changes.push(Unit {
                key: key.clone(),
                kind,
                old,
                new,
                enough: Vec::new(),
                needed: Vec::new(),
            });
        }
    }

    let mut no_effect = Vec::new();
    let mut masked = Vec::new();
    for (g, group) in groups.iter().enumerate() {
        let alone = runner.table(bits(group)).ok();
        let without = runner.table(all & !bits(group)).ok();
        let same =
            |t: &Option<Table>, end: &Table| t.as_ref().is_some_and(|t| unstable.same(t, end));
        if same(&alone, &old) && same(&without, &new) {
            no_effect.push(g);
        }
        let tables: Vec<&Table> = alone.iter().chain(&without).collect();
        let views: Vec<View> = tables.iter().map(|t| t.view(&compared)).collect();
        let hidden = keys(tables.iter().copied().chain([&new]))
            .into_iter()
            .filter(|key| !changed.contains(*key) && !unstable.keys.contains(*key))
            .filter(|key| views.iter().any(|view| !view.same(&new_view, key)));
        masked.extend(sorted(hidden).into_iter().map(|key| (g, key)));
        let alone = alone.as_ref().map(|t| t.view(&compared));
        let without = without.as_ref().map(|t| t.view(&compared));
        for unit in &mut changes {
            if alone.as_ref().is_some_and(|view| reached(view, unit)) {
                unit.enough.push(g);
            }
            if !without.as_ref().is_some_and(|view| reached(view, unit)) {
                unit.needed.push(g);
            }
        }
    }

    let explained = changes.into_iter().map(|unit| Change {
        key: unit.key,
        kind: unit.kind,
        old: unit.old,
        new: unit.new,
        cause: cause(unit.enough, unit.needed),
    });
    Ok(Analysis {
        changes: explained.collect(),
        only_old: missing(&old_columns, &new_columns),
        only_new: missing(&new_columns, &old_columns),
        shared_columns: compared,
        groups,
        no_effect,
        masked,
        unstable_columns: unstable.columns.iter().cloned().collect(),
        unstable_keys: sorted(&unstable.keys),
        runs: runner.runs,
        key_columns: runner.key,
    })
}
