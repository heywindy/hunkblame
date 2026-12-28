//! Works out which edits are enough, and which are needed, for each change.

use crate::run::Runner;
use crate::table::{Key, Table, View};
use std::cmp::Reverse;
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

/// A column that only one of the two versions prints, with its cause.
pub struct Column {
    pub name: String,
    pub added: bool,
    pub cause: Cause,
}

/// Whether a group of edits could be split.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Size {
    /// A single edit, or no part of the kinds tried can be split off.
    Minimal,
    /// A part can be split off: both parts run alone and can be left out.
    Splittable,
    /// The run limit did not allow the check.
    Unchecked,
}

/// A trial run that failed: some edits applied alone, or left out.
pub struct Failure {
    pub hunks: Vec<usize>,
    pub alone: bool,
    pub reason: String,
}

/// Everything the reports show.
#[derive(Default)]
pub struct Analysis {
    pub key_columns: Vec<String>,
    /// The columns that are compared: in both versions, stable, not in the key.
    pub shared_columns: Vec<String>,
    pub columns: Vec<Column>,
    pub groups: Vec<Vec<usize>>,
    /// For each group, whether it is as small as it can be.
    pub sizes: Vec<Size>,
    pub changes: Vec<Change>,
    /// Groups that change nothing when applied alone and when left out.
    pub no_effect: Vec<usize>,
    /// A group, and a key that ends up unchanged although the group acts on it.
    pub masked: Vec<(usize, Key)>,
    /// Groups that do act on the output, but that nothing above depends on.
    pub overridden: Vec<usize>,
    /// Groups that nothing above depends on and that do not run alone or cannot
    /// be left out, because the search was cut short.
    pub unexplained: Vec<usize>,
    pub failures: Vec<Failure>,
    /// Whether the run limit cut the search for groups short, and the check of
    /// the groups could not make up for it.
    pub capped: bool,
    pub unstable_columns: Vec<String>,
    /// Whether some of them have another name in each run. Then no column that
    /// neither version prints counts as an effect.
    pub passing_columns: bool,
    pub unstable_keys: Vec<Key>,
    pub runs: usize,
}

impl Analysis {
    /// Whether the output changed in rows or in columns.
    pub fn changed(&self) -> bool {
        !(self.changes.is_empty() && self.columns.is_empty())
    }
}

impl Cause {
    /// The groups it mentions.
    pub fn groups(&self) -> Vec<usize> {
        match self {
            Cause::One(g) => vec![*g],
            Cause::Any(groups) | Cause::Together(groups) => groups.clone(),
            Cause::Mixed { enough, needed } => [enough.as_slice(), needed].concat(),
        }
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
    /// Those of the columns that only one of the two runs has, such as a
    /// column named after the time.
    passing: BTreeSet<String>,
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
                unstable
                    .passing
                    .extend(x.iter().chain(y).filter(lone).cloned());
            }
            unstable.columns.extend(unstable.passing.iter().cloned());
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

    /// Whether a column that comes and goes is no reason to call outputs
    /// different. If there are such columns, that also holds for every column
    /// that neither version prints.
    fn passes(&self, name: &String, versions: &[&[String]]) -> bool {
        let known = versions.iter().any(|columns| columns.contains(name));
        self.passing.contains(name) || !self.passing.is_empty() && !known
    }

    /// The same for a key and unstable keys.
    fn ignores(&self, key: &Key, versions: &HashSet<&Key>) -> bool {
        self.keys.contains(key) || !self.keys.is_empty() && !versions.contains(key)
    }
}

/// The smallest distance between an edit of one set and an edit of another.
fn distance(a: u64, b: u64) -> u32 {
    let near = |d: &u32| (a << d | a >> d) & b != 0;
    (0..64).find(near).unwrap_or(64)
}

/// Makes one group of all groups that have an edit in `set`.
fn joined(groups: &[u64], set: u64) -> Vec<u64> {
    let (touched, mut groups): (Vec<u64>, Vec<u64>) = groups.iter().partition(|g| *g & set != 0);
    if !touched.is_empty() {
        groups.push(touched.iter().fold(0, |a, b| a | b));
    }
    groups.sort_by_key(|g| g.trailing_zeros());
    groups
}

/// The search for edits that only run together.
struct Grouping<'r, 'p> {
    runner: &'r mut Runner<'p>,
    /// Bit sets, in the order of their lowest edit.
    groups: Vec<u64>,
    max_runs: usize,
    failures: Vec<Failure>,
}

impl Grouping<'_, '_> {
    /// The groups other than `group`, nearest first.
    fn others(&self, group: u64) -> Vec<u64> {
        let others = self.groups.iter().filter(|g| **g != group);
        let mut others: Vec<u64> = others.copied().collect();
        others.sort_by_key(|g| distance(group, *g));
        others
    }

    /// Makes one group of all groups that have an edit in `set`.
    fn join(&mut self, set: u64) {
        self.groups = joined(&self.groups, set);
    }

    /// Whether a version runs. `None` when trying it would use up the runs that
    /// are needed `later`.
    fn attempt(&mut self, set: u64, later: usize) -> Option<bool> {
        let left = self.max_runs.saturating_sub(self.runner.runs);
        let possible = self.runner.knows(set) || left > later;
        possible.then(|| self.runner.works(set))
    }

    /// The runs that these groups still need: each group alone and left out,
    /// and both ends once more.
    fn pending(&self, groups: &[u64]) -> usize {
        let all = self.runner.all();
        let needed: BTreeSet<u64> = groups.iter().flat_map(|g| [*g, all & !g]).collect();
        needed
            .iter()
            .filter(|set| !self.runner.knows(**set))
            .count()
            + 2
    }

    /// The groups with all those joined that are known to fail, alone or when
    /// left out.
    fn failing_joined(&self) -> Vec<u64> {
        let all = self.runner.all();
        let error = |set: u64| self.runner.error(set);
        let fails = |g: &u64| error(*g).or(error(all & !g)).is_some();
        let failing = self.groups.iter().filter(|g| fails(g));
        joined(&self.groups, failing.fold(0, |a, b| a | b))
    }

    /// Whether a version runs, while groups are still being searched. Enough
    /// runs are kept back to explain the groups if the search has to stop: a
    /// successful run joins two groups, and that can need two runs more.
    fn search_run(&mut self, set: u64) -> Option<bool> {
        let later = self.pending(&self.failing_joined()) + 2;
        self.attempt(set, later)
    }

    /// The versions with one group left out.
    fn without(&self) -> Vec<u64> {
        let all = self.runner.all();
        self.groups.iter().map(|g| all & !g).collect()
    }

    /// Remembers why some of these versions failed. They hold one group each if
    /// `alone`, and otherwise leave one group out.
    fn note(&mut self, sets: &[u64], alone: bool) {
        for set in sets {
            let hunks = members(if alone {
                *set
            } else {
                self.runner.all() & !set
            });
            let mut known = self.failures.iter();
            if known.any(|f| f.alone == alone && f.hunks == hunks) {
                continue;
            }
            self.failures
                .extend(self.runner.error(*set).map(|error| Failure {
                    hunks,
                    alone,
                    reason: reason(error).to_owned(),
                }));
        }
    }

    /// Runs each group alone, and each version without one group. `None` when
    /// the run limit does not allow it.
    fn finish(&mut self) -> Option<()> {
        if self.runner.runs + self.pending(&self.groups) > self.max_runs {
            return None;
        }
        let (alone, without) = (self.groups.clone(), self.without());
        self.runner.fill(&[alone.as_slice(), &without].concat());
        self.note(&alone, true);
        self.note(&without, false);
        Some(())
    }

    /// Step 1: joins each group that fails alone with the nearest group that
    /// makes it run, until a whole pass joins nothing.
    fn join_pairs(&mut self) -> Option<()> {
        loop {
            let before = self.groups.clone();
            for group in &before {
                if !self.groups.contains(group) || self.runner.works(*group) {
                    continue;
                }
                for other in self.others(*group) {
                    if self.search_run(group | other)? {
                        self.join(group | other);
                        break;
                    }
                }
            }
            if self.groups == before {
                return Some(());
            }
        }
    }

    /// Step 2: joins each group that still fails with the smallest set of
    /// others that makes it run. The set is found by dropping groups from the
    /// new version, farthest first, until none can be dropped.
    fn join_needed(&mut self) -> Option<()> {
        while let Some(group) = self.first(|g| g) {
            let mut others = self.others(group);
            others.sort_by_key(|g| Reverse(distance(group, *g)));
            let mut set = self.runner.all();
            loop {
                let before = set;
                for other in &others {
                    let smaller = set & !other;
                    if smaller != set && self.search_run(smaller)? {
                        set = smaller;
                    }
                }
                if set == before {
                    break;
                }
            }
            self.join(set);
        }
        Some(())
    }

    /// Step 3: joins each group that cannot be left out with the nearest group
    /// that can be left out together with it, or everything if there is none.
    fn join_inseparable(&mut self) -> Option<()> {
        let all = self.runner.all();
        self.finish()?;
        while let Some(group) = self.first(|g| all & !g) {
            let mut set = all;
            for other in self.others(group) {
                if self.search_run(all & !group & !other)? {
                    set = group | other;
                    break;
                }
            }
            self.join(set);
        }
        Some(())
    }

    /// The first group for which the version named by `version` does not run.
    fn first(&mut self, version: impl Fn(u64) -> u64) -> Option<u64> {
        let runner = &mut *self.runner;
        let mut groups = self.groups.iter().copied();
        groups.find(|g| !runner.works(version(*g)))
    }

    /// Repeats the three steps until every group runs alone and can be left
    /// out. `None` when the run limit is reached first.
    fn search(&mut self) -> Option<()> {
        self.runner.fill(&self.groups);
        self.note(&self.groups.clone(), true);
        loop {
            self.join_pairs()?;
            self.join_needed()?;
            self.join_inseparable()?;
            self.finish()?;
            if self.first(|g| g).is_none() {
                return Some(());
            }
        }
    }

    /// Whether a part can be split off a group: whether the part and the rest
    /// each run alone and can each be left out. Versions that are known to fail
    /// settle it without a run.
    fn splits(&mut self, group: u64, part: u64) -> Option<bool> {
        let all = self.runner.all();
        let rest = group & !part;
        let versions = [part, rest, all & !part, all & !rest];
        if versions.iter().any(|set| self.runner.error(*set).is_some()) {
            return Some(false);
        }
        for set in versions {
            if !self.attempt(set, 2)? {
                return Some(false);
            }
        }
        Some(true)
    }

    /// Checks whether a group is as small as it can be. When the search was cut
    /// short, a group may not even run alone, and nothing can be said about it.
    fn size(&mut self, group: u64) -> Size {
        let without = self.runner.all() & !group;
        if !self.runner.works(group) || !self.runner.works(without) {
            return Size::Unchecked;
        }
        let mut size = Size::Minimal;
        for part in parts(group) {
            match self.splits(group, part) {
                Some(true) => return Size::Splittable,
                Some(false) => {}
                None => size = Size::Unchecked,
            }
        }
        size
    }

    /// Joins all groups that still fail, for when the run limit is reached. If
    /// even that needs too many runs, everything becomes one group, which needs
    /// none.
    fn give_up(&mut self) {
        self.groups = self.failing_joined();
        if self.finish().is_none() {
            self.groups = vec![self.runner.all()];
        }
    }
}

/// The parts that are tried when a group is checked: each edit of several and,
/// of four edits, the three ways into two pairs.
fn parts(group: u64) -> Vec<u64> {
    let edits = members(group);
    let single = edits.iter().map(|i| 1 << i);
    let mut parts: Vec<u64> = single.filter(|part| *part != group).collect();
    if let [first, others @ ..] = edits.as_slice() {
        if others.len() == 3 {
            parts.extend(others.iter().map(|other| 1 << first | 1 << other));
        }
    }
    parts
}

/// The edits in a bit set.
fn members(set: u64) -> Vec<usize> {
    (0..64).filter(|i| set >> i & 1 == 1).collect()
}

/// The line of an error that says most: what the command itself reported, if
/// that is why the run failed.
fn reason(error: &str) -> &str {
    let (problem, output) = error.split_once('\n').unwrap_or((error, ""));
    let mut lines = output.lines().filter(|line| !line.trim().is_empty());
    let named =
        |line: &&str| !line.starts_with([' ', '\t']) && line.to_ascii_lowercase().contains("error");
    match problem.starts_with("exit status") {
        true => lines
            .clone()
            .find(named)
            .or(lines.next_back())
            .unwrap_or(problem),
        false => problem,
    }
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
fn missing<'a>(these: &'a [String], others: &[String]) -> Vec<&'a String> {
    these.iter().filter(|c| !others.contains(c)).collect()
}

/// Whether an output is known to have a column, or known not to have it.
fn has_column(output: &Option<Table>, name: &String, wanted: bool) -> bool {
    let columns = output.as_ref().and_then(|t| t.columns.as_ref());
    columns.is_some_and(|columns| columns.contains(name) == wanted)
}

/// Runs the script as often as needed and explains every change.
///
/// The old and the new version run first and once more at the very end. A
/// column that follows the clock then differs between the two runs whenever it
/// could have differed anywhere in between.
pub fn analyze(mut runner: Runner, max_runs: usize) -> Result<Analysis, String> {
    let all = runner.all();
    if all == 0 {
        return Ok(Analysis::default());
    }
    let count = all.count_ones() as usize;
    let single = (0..count).map(|i| 1 << i);
    let mut needed: BTreeSet<u64> = single.flat_map(|edit| [edit, all & !edit]).collect();
    needed.extend([0, all]);
    let least = needed.len() + 2;
    if least > max_runs {
        let edits = if count == 1 { "edit" } else { "edits" };
        return Err(format!(
            "with {count} {edits} --max-runs must be at least {least}"
        ));
    }
    let failed = |name, e| format!("the {name} version does not run: {e}");
    runner.fill(&[0, all]);
    runner.check()?;
    let old = runner.table(0).map_err(|e| failed("old", e))?;
    let new = runner.table(all).map_err(|e| failed("new", e))?;
    let mut grouping = Grouping {
        runner: &mut runner,
        groups: (0..count).map(|i| 1 << i).collect(),
        max_runs,
        failures: Vec::new(),
    };
    let cut = grouping.search().is_none();
    if cut {
        grouping.give_up();
    }
    let groups = grouping.groups.clone();
    let sizes: Vec<Size> = groups.iter().map(|g| grouping.size(*g)).collect();
    let mut checked = groups.iter().zip(&sizes);
    let sure = checked.all(|(g, size)| *size == Size::Minimal && g.count_ones() < 5);
    let capped = cut && !sure;
    let failures = grouping.failures;
    let again = runner.again(&[0, all]).into_iter().zip(["old", "new"]);
    runner.check()?;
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

    let removed = missing(&old_columns, &new_columns).into_iter();
    let added = missing(&new_columns, &old_columns).into_iter();
    let mut one_sided: Vec<(&String, bool, Vec<usize>, Vec<usize>)> = removed
        .map(|name| (name, false, Vec::new(), Vec::new()))
        .chain(added.map(|name| (name, true, Vec::new(), Vec::new())))
        .filter(|(name, ..)| !unstable.passing.contains(*name))
        .collect();

    let versions = [old_columns.as_slice(), &new_columns];
    let names = |table: &Table| -> Option<BTreeSet<String>> {
        let columns = table.columns.as_ref()?.iter();
        let lasting = columns.filter(|name| !unstable.passes(name, &versions));
        Some(lasting.cloned().collect())
    };
    let ends = keys([&old, &new]);
    let same = |a: &Table, b: &Table| {
        let (x, y) = (names(a), names(b));
        if x.is_some() && y.is_some() && x != y {
            return false;
        }
        let stable = |name: &String| !unstable.columns.contains(name);
        let columns: Vec<String> = x.into_iter().flatten().filter(stable).collect();
        let (x, y) = (a.view(&columns), b.view(&columns));
        let mut keys = keys([a, b]).into_iter();
        keys.all(|key| unstable.ignores(key, &ends) || x.same(&y, key))
    };
    let mut no_effect = Vec::new();
    let mut masked = Vec::new();
    for (g, group) in groups.iter().enumerate() {
        let alone = runner.table(*group).ok();
        let without = runner.table(all & !group).ok();
        let unchanged = |t: &Option<Table>, end: &Table| t.as_ref().is_some_and(|t| same(t, end));
        if unchanged(&alone, &old) && unchanged(&without, &new) {
            no_effect.push(g);
        }
        for (name, added, enough, needed) in &mut one_sided {
            if has_column(&alone, name, *added) {
                enough.push(g);
            }
            if !has_column(&without, name, *added) {
                needed.push(g);
            }
        }
        let tables: Vec<&Table> = alone.iter().chain(&without).collect();
        let views: Vec<View> = tables.iter().map(|t| t.view(&compared)).collect();
        let hidden = keys(tables.iter().copied().chain([&new]))
            .into_iter()
            .filter(|key| !changed.contains(*key) && !unstable.ignores(key, &ends))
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

    let columns: Vec<Column> = one_sided
        .into_iter()
        .map(|(name, added, enough, needed)| Column {
            name: name.clone(),
            added,
            cause: cause(enough, needed),
        })
        .collect();
    let changes: Vec<Change> = changes
        .into_iter()
        .map(|unit| Change {
            key: unit.key,
            kind: unit.kind,
            old: unit.old,
            new: unit.new,
            cause: cause(unit.enough, unit.needed),
        })
        .collect();
    let causes = changes
        .iter()
        .map(|c| &c.cause)
        .chain(columns.iter().map(|c| &c.cause));
    let mut shown: HashSet<usize> = causes.flat_map(Cause::groups).collect();
    shown.extend(&no_effect);
    shown.extend(masked.iter().map(|m| m.0));
    let others = (0..groups.len()).filter(|g| !shown.contains(g));
    let runs = |g: &usize| {
        let group = groups[*g];
        runner.works(group) && runner.works(all & !group)
    };
    let (overridden, unexplained) = others.partition(runs);
    runner.check()?;
    Ok(Analysis {
        overridden,
        unexplained,
        changes,
        columns,
        shared_columns: compared,
        groups: groups.into_iter().map(members).collect(),
        sizes,
        no_effect,
        masked,
        failures,
        capped,
        unstable_columns: unstable.columns.iter().cloned().collect(),
        passing_columns: !unstable.passing.is_empty(),
        unstable_keys: sorted(&unstable.keys),
        runs: runner.runs,
        key_columns: runner.key,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_is_that_of_the_nearest_edits() {
        assert_eq!(distance(0b1, 0b10), 1);
        assert_eq!(distance(0b1001, 0b10000), 1);
        assert_eq!(distance(1 << 63, 1), 63);
    }

    #[test]
    fn parts_of_a_group() {
        assert!(parts(0b100).is_empty());
        assert_eq!(parts(0b101), [0b1, 0b100]);
        let pairs = [0b11, 0b101, 0b1001];
        assert_eq!(parts(0b1111), [[1, 2, 4, 8].as_slice(), &pairs].concat());
        assert_eq!(parts(0b11111).len(), 5);
    }

    #[test]
    fn the_reason_is_the_line_that_names_the_error() {
        let sqlite = "exit status: 1\nParse error near line 1: no such column: c\n  select c;\n         ^--- error here";
        assert_eq!(reason(sqlite), "Parse error near line 1: no such column: c");
        let python = "exit status: 1\nTraceback (most recent call last):\n  File \"q.py\", line 1\nNameError: name 'm' is not defined";
        assert_eq!(reason(python), "NameError: name 'm' is not defined");
        assert_eq!(reason("exit status: 5"), "exit status: 5");
        assert_eq!(
            reason("no result after 1 s\nan error"),
            "no result after 1 s"
        );
    }

    #[test]
    fn numbers_come_before_text_and_by_size() {
        let mut keys: Vec<Key> = ["b", "10", "-2", "9", "", "1e1"]
            .map(|s| vec![s.to_owned()])
            .to_vec();
        keys.sort_by_cached_key(order);
        assert_eq!(keys.concat(), ["-2", "9", "10", "1e1", "", "b"]);
    }
}
