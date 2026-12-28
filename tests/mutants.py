"""Breaks a copy of the source in 12 ways; every break must turn its cases red.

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

MUTANTS = [
    ("no line pairing", "hunks.rs", "if o.len() == n.len() {", "if o.is_empty() && n.is_empty() {", [2, 3]),
    ("no grouping of dependent edits", "analyze.rs", "if runner.get(1 << i).is_some() {", "if i < count {", [4]),
    ("unstable columns kept", "analyze.rs", "self.columns.extend(column);", "drop(column);", [5]),
    ("enough means differs from old", "analyze.rs", "which(&|t| reached(&t.alone))",
     "which(&|t| t.alone.as_ref().is_some_and(|t| value(t, &key, &kind, &compared) != before))", [2]),
    ("no leave-one-out test", "analyze.rs", "which(&|t| !reached(&t.without))", "which(&|_| false)", [2, 3]),
    ("repeated keys overwrite", "table.rs", "rows.entry(key).or_default().push(row);", "rows.insert(key, vec![row]);", [5]),
    ("cells not compared", "analyze.rs", "(1, 1) => columns.iter().cloned().map(Kind::Cell).collect(),", "(1, 1) => vec![],", [2, 4]),
    ("no_effect tested one way", "analyze.rs", " && same(&trials[*g].without, &new)", "", [1]),
    ("zero rows is an error", "table.rs", "return Ok(Table::default());", 'return Err(Invalid::Malformed("empty".into()));', [3]),
    ("masked keys dropped", "analyze.rs", "if units.is_empty() {", "if units.len() > usize::MAX - 1 {", [1, 3]),
    ("added compared by content", "analyze.rs", "value(t, &key, &kind, &compared) == after",
     "value(t, &key, &kind, &compared) == after && (kind != Kind::Added || t.select(&key, &compared) == new.select(&key, &compared))", [2]),
    ("rows compared by count", "analyze.rs", "Kind::Rows => Value::Rows(owned(columns)),", "Kind::Rows => Value::Count(table.count(key)),", [6]),
]


def red_cases(copy):
    """Runs the numbered cases on a copy; returns the red ones, or None if it does not build."""
    out = subprocess.run(
        ["cargo", "test", "--quiet", "--jobs", "2", "--test", "cases", "case_", "--target-dir", "target"],
        cwd=copy, capture_output=True, text=True,
    )
    if "test result:" not in out.stdout:
        print(out.stderr)
        return None
    return sorted({int(n) for n in re.findall(r"^    case_(\d)_", out.stdout, re.M)})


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
