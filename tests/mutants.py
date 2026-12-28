"""Breaks a copy of the source in 14 ways; every break must turn its cases red.

Run from the repository root: python3 tests/mutants.py
"""

import re
import shutil
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
COPIES = ROOT / "target" / "mutants"
WORKERS = 4
# Counts as case 9.
NEIGHBOUR = "a_changed_line_and_a_new_line_next_to_it_have_causes_of_their_own"

MUTANTS = [
    ("no line pairing", "hunks.rs", "o.clone().zip(n.clone()).collect()", "Vec::new()", [2, 3]),
    ("alike lines not paired", "hunks.rs", "} else if pair && few {", "} else if pair && few && o.is_empty() {", [9]),
    ("no grouping of dependent edits", "analyze.rs", "let cut = grouping.search().is_none();", "let cut = grouping.finish().is_none();", [4, 7, 8]),
    ("no search for pairs", "analyze.rs", "self.join_pairs()?;", "", [7]),
    ("unstable columns kept", "analyze.rs", "unstable.columns.extend(found);", "drop(found);", [5]),
    ("enough means differs from old", "analyze.rs", "if alone.as_ref().is_some_and(|view| reached(view, unit)) {",
     "let turned = Unit { key: unit.key.clone(), kind: unit.kind.clone(), old: unit.new.clone(), new: unit.old.clone(), enough: vec![], needed: vec![] };"
     " if alone.as_ref().is_some_and(|view| !reached(view, &turned)) {", [2]),
    ("no leave-one-out test", "analyze.rs", "if !without.as_ref().is_some_and(|view| reached(view, unit)) {", "if without.is_none() {", [2, 3]),
    ("repeated keys overwrite", "table.rs", "table.rows.entry(key).or_default().push(row);", "table.rows.insert(key, vec![row]);", [5]),
    ("cells not compared", "analyze.rs", ".filter(|(_, (x, y))| x != y)", ".filter(|(_, (x, y))| x != y && x.is_empty() && y.is_empty())", [2, 4]),
    ("no_effect tested one way", "analyze.rs", "if unchanged(&alone, &old) && unchanged(&without, &new) {", "if unchanged(&alone, &old) {", [1]),
    ("zero rows is an error", "table.rs", "return Ok(Table::default());", 'return Err("empty".into());', [3]),
    ("masked keys dropped", "analyze.rs", "masked.extend(sorted(hidden)", "masked.extend(Vec::<Key>::new()", [1, 3]),
    ("added compared by content", "analyze.rs", "if !without.as_ref().is_some_and(|view| reached(view, unit)) {",
     "if !without.as_ref().is_some_and(|view| reached(view, unit) && (unit.kind != Kind::Added || view.same(&new_view, &unit.key))) {", [2]),
    ("rows compared by count", "analyze.rs", "(x, y) if x == y => Vec::new(),", "(x, y) if x.len() == y.len() => Vec::new(),", [6]),
]


def red_cases(copy):
    """Runs the numbered cases and NEIGHBOUR on a copy; returns the red ones, or None if it does not build."""
    out = subprocess.run(
        ["cargo", "test", "--quiet", "--jobs", "2", "--no-fail-fast", "--test", "cases", "--test", "findings",
         "--target-dir", "target", "--", "case_", NEIGHBOUR],
        cwd=copy, capture_output=True, text=True,
    )
    if "test result:" not in out.stdout:
        print(out.stderr)
        return None
    return sorted({int(n or 9) for n in re.findall(rf"^    (?:case_(\d)_|{NEIGHBOUR})", out.stdout, re.M)})


def attempt(copy, mutant):
    """Applies one mutant to a copy, restores it, and says whether its cases went red."""
    title, file, old, new, expected = mutant
    path = copy / "src" / file
    source = (ROOT / "src" / file).read_text()
    if source.count(old) != 1:
        print(f"BAD     {title}: pattern found {source.count(old)} times")
        return False
    path.write_text(source.replace(old, new))
    red = red_cases(copy)
    path.write_text(source)
    good = red is not None and set(expected) <= set(red)
    print(f"{'caught' if good else 'MISSED'}  {title}: red {red}, expected {expected}", flush=True)
    return good


def main():
    """Checks the untouched copy is green, then shares the mutants between a few copies.

    Each copy rebuilds the crate itself, because the test binary holds the
    absolute path of the program it was built with.
    """
    shutil.rmtree(COPIES, ignore_errors=True)
    first = COPIES / "0"
    first.mkdir(parents=True)
    for name in ("Cargo.toml", "Cargo.lock", "README.md"):
        shutil.copy(ROOT / name, first / name)
    for name in ("src", "tests"):
        shutil.copytree(ROOT / name, first / name)
    if red_cases(first) != []:
        sys.exit("the untouched source is not green")
    copies = [first] + [COPIES / str(n) for n in range(1, WORKERS)]
    for copy in copies[1:]:
        shutil.copytree(first, copy)
        subprocess.run(["cargo", "clean", "--quiet", "-p", "hunkblame", "--target-dir", "target"], cwd=copy, check=True)
    with ThreadPoolExecutor(WORKERS) as pool:
        shares = [(copy, MUTANTS[n::WORKERS]) for n, copy in enumerate(copies)]
        results = pool.map(lambda s: sum(attempt(s[0], m) for m in s[1]), shares)
        caught = sum(results)
    print(f"{caught}/{len(MUTANTS)} caught")
    sys.exit(caught != len(MUTANTS))


main()
