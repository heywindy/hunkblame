//! The `--git` form, on real repositories in temporary directories.

mod common;

use common::{fails_with, SEED};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

const STG: &str = "create view stg_orders as
select id, customer, status, amount
from orders
where status = 'paid';
";
const FCT: &str = "select id, customer, amount
from stg_orders
where amount > 0
order by id;
";
const MODELS: &str =
    "cat models/stg_orders.sql models/fct_orders.sql | /usr/bin/sqlite3 -csv -header shop.db";

/// A command in `dir` that sees none of the user's git settings.
fn command(program: &str, dir: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir(dir)
        .stdin(Stdio::null())
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null");
    for name in ["AUTHOR", "COMMITTER"] {
        command.env(format!("GIT_{name}_NAME"), "Author");
        command.env(format!("GIT_{name}_EMAIL"), "author@example.com");
    }
    command
}

/// Runs git, without its clean-up in the background, and returns what it prints.
fn git(dir: &Path, args: &[&str]) -> String {
    let mut git = command("git", dir);
    let out = git.args(["-c", "maintenance.auto=false"]).args(args);
    let out = out.output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "git {args:?}: {stderr}");
    String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
}

/// Writes a file, and the directories it needs.
fn write(dir: &Path, path: &str, text: &str) {
    let path = dir.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// Replaces text in a file, which must hold it.
fn edit(dir: &Path, path: &str, old: &str, new: &str) {
    let text = fs::read_to_string(dir.join(path)).unwrap();
    assert!(text.contains(old), "{path}: {text}");
    fs::write(dir.join(path), text.replace(old, new)).unwrap();
}

/// Commits everything that is not ignored.
fn commit(dir: &Path) {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "change"]);
}

/// A repository on branch `main` with these files committed, and the shop
/// database, which git ignores. Its path holds a space and a quote.
fn repository(files: &[(&str, &str)]) -> TempDir {
    let dir = tempfile::Builder::new().prefix("it's a shop ").tempdir();
    let dir = dir.unwrap();
    git(dir.path(), &["init", "-q", "-b", "main"]);
    let mut sqlite = command("/usr/bin/sqlite3", dir.path());
    assert!(sqlite.args(["shop.db", SEED]).status().unwrap().success());
    write(dir.path(), ".gitignore", "*.db\n");
    for (path, text) in files {
        write(dir.path(), path, text);
    }
    commit(dir.path());
    dir
}

/// The two models, with both edits made but not committed.
fn edited_models() -> TempDir {
    let dir = repository(&[
        ("models/stg_orders.sql", STG),
        ("models/fct_orders.sql", FCT),
    ]);
    edit_models(dir.path());
    dir
}

/// Makes the two edits.
fn edit_models(dir: &Path) {
    let paid = "= 'paid'";
    edit(dir, "models/stg_orders.sql", paid, "in ('paid', 'settled')");
    edit(dir, "models/fct_orders.sql", "> 0", ">= 0");
}

/// Runs the binary in `dir`.
fn hunkblame(dir: &Path, run: &str, args: &[&str]) -> Output {
    let mut binary = command(env!("CARGO_BIN_EXE_hunkblame"), dir);
    binary.args(args).args(["--key", "id", "--run", run]);
    binary.output().unwrap()
}

/// The JSON report of a run that is expected to find changes.
fn report(dir: &Path, run: &str, args: &[&str]) -> Value {
    let out = hunkblame(dir, run, &[args, &["--json"]].concat());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "stderr: {stderr}");
    serde_json::from_slice(&out.stdout).unwrap()
}

/// Each change as `id kind cause [edits]`.
fn changes(report: &Value) -> Vec<String> {
    let changes = report["changes"].as_array().unwrap().iter();
    let word = |value: &Value| value.as_str().unwrap().to_owned();
    changes
        .map(|c| {
            let (kind, cause) = (word(&c["kind"]), word(&c["cause"]));
            format!("{} {kind} {cause} {}", word(&c["key"]["id"]), c["hunks"])
        })
        .collect()
}

/// Each edit as `path:line`, or `path (note)` for a whole file.
fn edits(report: &Value) -> Vec<String> {
    let hunks = report["hunks"].as_array().unwrap().iter();
    hunks
        .map(|hunk| {
            let path = hunk["path"].as_str().unwrap();
            match hunk["note"].as_str() {
                Some(note) => format!("{path} ({note})"),
                None => format!("{path}:{}", hunk["new_start"]),
            }
        })
        .collect()
}

/// By hand: the old version keeps paid orders above 0, so 1 and 6. Order 2 is
/// paid with amount 0 and needs only the edit in fct; order 3 is settled with
/// amount 50 and needs only the one in stg; order 5 is settled with amount 0
/// and needs both. Order 4 is refunded and never appears.
#[test]
fn a_row_that_needs_edits_in_two_files() {
    let dir = repository(&[
        ("models/stg_orders.sql", STG),
        ("models/fct_orders.sql", FCT),
    ]);
    git(dir.path(), &["checkout", "-q", "-b", "work"]);
    edit_models(dir.path());
    commit(dir.path());
    let r = report(dir.path(), MODELS, &["--git", "main"]);
    assert_eq!(
        edits(&r),
        ["models/fct_orders.sql:3", "models/stg_orders.sql:4"]
    );
    assert_eq!(
        changes(&r),
        [
            "2 added one [1]",
            "3 added one [2]",
            "5 added together [1,2]"
        ]
    );
}

/// By hand: the old version deletes test orders, so it prints 1 and 2. The new
/// one keeps them and leaves out gifts (1 and 3), so it prints 2 and 6. The
/// edit in fct needs the table of the new file. The deletion is not staged,
/// the new file is untracked and the edit is staged.
#[test]
fn a_new_file_with_its_user_and_a_deleted_file() {
    let stg = "create view stg as select * from orders where status = 'paid';\n";
    let fct = "select id, amount\nfrom stg\norder by id;\n";
    let dir = repository(&[
        ("models/10_stg.sql", stg),
        (
            "models/20_tests.sql",
            "delete from orders where country = 'TEST';\n",
        ),
        ("models/90_fct.sql", fct),
    ]);
    let filter = "from stg\nwhere id not in (select order_id from gifts)\n";
    edit(dir.path(), "models/90_fct.sql", "from stg\n", filter);
    git(dir.path(), &["add", "-A"]);
    fs::remove_file(dir.path().join("models/20_tests.sql")).unwrap();
    let gifts = "create view gifts as select * from tags where tag = 'gift';\n";
    write(dir.path(), "models/30_gifts.sql", gifts);

    let run = "cat models/*.sql | /usr/bin/sqlite3 -csv -header shop.db";
    let r = report(dir.path(), run, &["--git", "HEAD"]);
    assert_eq!(
        edits(&r),
        [
            "models/20_tests.sql (deleted file)",
            "models/30_gifts.sql (new file)",
            "models/90_fct.sql:3"
        ]
    );
    assert_eq!(r["groups"], json!([[1], [2, 3]]));
    assert_eq!(changes(&r), ["1 removed one [2,3]", "6 added one [1]"]);
}

/// The rows are the files and directories themselves.
#[test]
fn directories_come_and_go_with_their_files() {
    let dir = repository(&[("keep.sql", "a\n"), ("gone/deep/old.sql", "b\n")]);
    fs::remove_dir_all(dir.path().join("gone")).unwrap();
    write(dir.path(), "fresh/deep/new.sql", "c\n");
    let r = report(dir.path(), "echo id; find * | sort", &["--git", "HEAD"]);
    assert_eq!(
        changes(&r),
        [
            "fresh added one [1]",
            "fresh/deep added one [1]",
            "fresh/deep/new.sql added one [1]",
            "gone removed one [2]",
            "gone/deep removed one [2]",
            "gone/deep/old.sql removed one [2]"
        ]
    );
}

#[test]
fn a_directory_in_the_place_of_a_file() {
    let dir = repository(&[("a", "1\n"), ("keep", "x\n")]);
    fs::remove_file(dir.path().join("a")).unwrap();
    write(dir.path(), "a/b", "2\n");
    let r = report(dir.path(), "echo id; find * | sort", &["--git", "HEAD"]);
    assert_eq!(edits(&r), ["a (deleted file)", "a/b (new file)"]);
    let reason = &r["failed_runs"][0]["error"];
    assert_eq!(reason, "a would be a file and a directory");
    assert_eq!(changes(&r).len(), 1);
    assert!(changes(&r)[0].starts_with("a/b added"), "{r:#}");
}

/// By hand: fct keeps its edit in every run, so amount 0 is in both versions
/// and orders 3 and 5 both follow from the edit in stg.
#[test]
fn paths_limit_the_edits_from_a_subdirectory() {
    let dir = edited_models();
    let models = dir.path().join("models");
    let run = "cat stg_orders.sql fct_orders.sql | /usr/bin/sqlite3 -csv -header ../shop.db";
    let r = report(&models, run, &["--git", "HEAD", "stg_orders.sql"]);
    assert_eq!(edits(&r), ["models/stg_orders.sql:4"]);
    assert_eq!(changes(&r), ["3 added one [1]", "5 added one [1]"]);
    let r = report(&models, run, &["--git", "HEAD"]);
    assert_eq!(edits(&r).len(), 2);
}

#[test]
fn a_subdirectory_sees_new_files_elsewhere() {
    let dir = edited_models();
    write(dir.path(), "new dir/x.sql", "select 1;\n");
    let run = format!("cd .. && {MODELS}");
    let r = report(&dir.path().join("models"), &run, &["--git", "HEAD"]);
    assert_eq!(edits(&r)[2], "new dir/x.sql (new file)");
    assert_eq!(r["no_effect"], json!([3]));
    let only = ["--git", "HEAD", "../new dir", "*fct*"];
    let r = report(&dir.path().join("models"), &run, &only);
    assert_eq!(
        edits(&r),
        ["models/fct_orders.sql:3", "new dir/x.sql (new file)"]
    );
}

#[test]
fn an_exclusion_alone_keeps_all_other_edits() {
    let dir = edited_models();
    write(dir.path(), "new dir/x.sql", "select 1;\n");
    let run = format!("cd .. && {MODELS}");
    let models = dir.path().join("models");
    let r = report(&models, &run, &["--git", "HEAD", ":!stg_orders.sql"]);
    assert_eq!(
        edits(&r),
        ["models/fct_orders.sql:3", "new dir/x.sql (new file)"]
    );
}

#[test]
fn a_file_left_out_by_a_sparse_checkout_is_no_edit() {
    let dir = repository(&[
        ("models/stg_orders.sql", STG),
        ("models/fct_orders.sql", FCT),
        ("other/big.sql", "select 1;\n"),
    ]);
    git(dir.path(), &["checkout", "-q", "-b", "work"]);
    edit_models(dir.path());
    edit(dir.path(), "other/big.sql", "1", "2");
    commit(dir.path());
    git(dir.path(), &["sparse-checkout", "set", "models"]);
    let run = format!("[ ! -e other ] && {MODELS}");
    let r = report(dir.path(), &run, &["--git", "main"]);
    assert_eq!(
        edits(&r),
        ["models/fct_orders.sql:3", "models/stg_orders.sql:4"]
    );
}

/// On a disk that ignores case both names lead to the same file.
#[test]
fn a_name_that_changed_only_in_case_is_not_listed_twice() {
    let dir = edited_models();
    if !dir.path().join("MODELS").exists() {
        return;
    }
    let (old, new) = ("models/fct_orders.sql", "models/FCT_orders.sql");
    git(dir.path(), &["mv", old, new]);
    let r = report(dir.path(), MODELS, &["--git", "HEAD"]);
    assert_eq!(
        edits(&r),
        ["models/FCT_orders.sql:3", "models/stg_orders.sql:4"]
    );
    assert_eq!(changes(&r).len(), 3);
}

#[test]
fn a_file_name_cannot_pass_for_a_line_of_the_report() {
    let dir = repository(&[("q.csv", "id\n")]);
    write(dir.path(), "z\n  id=7  removed", "x\n");
    let out = hunkblame(dir.path(), "cat q.csv", &["--git", "HEAD"]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.ends_with("\n  #1 z\\n  id=7  removed (new file)\n    + x\n"),
        "{text}"
    );
}

#[test]
fn odd_file_names() {
    let (stg, fct) = (
        "mo dèls/1 \"é\" it's $x.sql",
        "mo dèls/2 [ab]*\t-東京\\.sql",
    );
    let dir = repository(&[(stg, STG), (fct, FCT)]);
    edit(dir.path(), stg, "= 'paid'", "in ('paid', 'settled')");
    git(dir.path(), &["rm", "-q", "--cached", fct]);
    edit(dir.path(), fct, "> 0", ">= 0");
    let run = "cat *.sql | /usr/bin/sqlite3 -csv -header ../shop.db";
    let r = report(&dir.path().join("mo dèls"), run, &["--git", "HEAD"]);
    assert_eq!(edits(&r), [format!("{stg}:4"), format!("{fct}:3")]);
    assert_eq!(
        changes(&r),
        [
            "2 added one [2]",
            "3 added one [1]",
            "5 added together [1,2]"
        ]
    );
}

#[test]
fn edits_made_on_the_other_branch_are_left_out() {
    let dir = repository(&[
        ("models/stg_orders.sql", STG),
        ("models/fct_orders.sql", FCT),
    ]);
    git(dir.path(), &["checkout", "-q", "-b", "work"]);
    edit(dir.path(), "models/fct_orders.sql", "> 0", ">= 0");
    commit(dir.path());
    git(dir.path(), &["checkout", "-q", "main"]);
    edit(dir.path(), "models/stg_orders.sql", "= 'paid'", "<> ''");
    write(dir.path(), "models/later.sql", "select 1;\n");
    commit(dir.path());
    git(dir.path(), &["checkout", "-q", "--detach", "work"]);
    let r = report(dir.path(), MODELS, &["--git", "main"]);
    assert_eq!(edits(&r), ["models/fct_orders.sql:3"]);
    assert_eq!(changes(&r), ["2 added one [1]"]);
}

/// What is in a directory: type, permissions, time and content of everything.
fn listing(dir: &Path) -> BTreeMap<String, String> {
    let mut all = BTreeMap::new();
    let mut pending = vec![dir.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let about = fs::symlink_metadata(&path).unwrap();
            let content = if about.is_dir() {
                pending.push(path.clone());
                "directory".to_owned()
            } else if about.is_symlink() {
                format!("link to {}", fs::read_link(&path).unwrap().display())
            } else {
                let sum = fs::read(&path).unwrap().into_iter();
                let sum = sum.fold(0u64, |sum, b| sum.wrapping_mul(1_000_003) ^ u64::from(b));
                format!("{} bytes, sum {sum:x}", about.len())
            };
            let (mode, time) = (about.permissions().mode(), about.modified().unwrap());
            let line = format!("{mode:o} {time:?} {content}");
            all.insert(path.display().to_string(), line);
        }
    }
    all
}

#[test]
fn the_users_directory_stays_as_it_is() {
    let dir = edited_models();
    write(dir.path(), "data/.keep", "");
    fs::rename(dir.path().join("shop.db"), dir.path().join("data/shop.db")).unwrap();
    symlink(dir.path().join("data/shop.db"), dir.path().join("shop.db")).unwrap();
    commit(dir.path());
    edit(
        dir.path(),
        "models/fct_orders.sql",
        "order by id",
        "order by 1",
    );
    let touched = File::options()
        .write(true)
        .open(dir.path().join("models/stg_orders.sql"));
    let hour = SystemTime::now() + Duration::from_secs(3600);
    touched.unwrap().set_modified(hour).unwrap();
    let hook = "#!/bin/sh\ntouch hook-was-here\n";
    write(dir.path(), ".git/hooks/post-index-change", hook);
    let hook = dir.path().join(".git/hooks/post-index-change");
    fs::set_permissions(hook, fs::Permissions::from_mode(0o755)).unwrap();
    git(dir.path(), &["config", "core.splitIndex", "true"]);
    let before = listing(dir.path());
    let run = format!(
        "echo x > created && mkdir target && echo y > target/log && rm .gitignore &&
         echo '-- more' >> models/stg_orders.sql && chmod 600 models/fct_orders.sql &&
         /usr/bin/sqlite3 shop.db 'create table once(x); update orders set amount = amount + 1' &&
         {MODELS}"
    );
    let r = report(dir.path(), &run, &["--git", "HEAD~1"]);
    assert_eq!(edits(&r).len(), 4, "{r:#}");
    let after = listing(dir.path());
    let differ = |(path, about): (&String, &String)| {
        let other = after.get(path);
        (other != Some(about)).then(|| format!("{path}: {about} became {other:?}"))
    };
    let differing: Vec<String> = before.iter().filter_map(differ).collect();
    assert_eq!(differing, [""; 0]);
    assert!(before.len() > 20 && before.len() == after.len());
}

/// The file `same.txt` differs from a checkout, but not in what git stores.
#[test]
fn old_files_get_the_line_ends_and_filters_of_a_checkout() {
    let dir = repository(&[]);
    git(dir.path(), &["config", "filter.big.clean", "tr A-Z a-z"]);
    git(dir.path(), &["config", "filter.big.smudge", "tr a-z A-Z"]);
    git(dir.path(), &["config", "filter.low.clean", "tr A-Z a-z"]);
    let rules = "*.sql text eol=crlf\n*.csv filter=big\n*.txt filter=low\n";
    write(dir.path(), ".gitattributes", rules);
    write(dir.path(), "q.sql", "one\r\ntwo\r\nthree\r\n");
    write(dir.path(), "data.csv", "ID\nA\n");
    write(dir.path(), "gone.csv", "ID\nC\n");
    write(dir.path(), "same.txt", "SAME\n");
    commit(dir.path());
    let same = File::options()
        .write(true)
        .open(dir.path().join("same.txt"));
    let hour = SystemTime::now() + Duration::from_secs(3600);
    same.unwrap().set_modified(hour).unwrap();
    write(dir.path(), "q.sql", "one\r\n2\r\nthree\r\n");
    write(dir.path(), "data.csv", "ID\nB\n");
    fs::remove_file(dir.path().join("gone.csv")).unwrap();
    let run = "cat data.csv; tail -n +2 gone.csv 2>/dev/null; tr '\\r' '!' < q.sql";
    let out = command(env!("CARGO_BIN_EXE_hunkblame"), dir.path())
        .args(["--git", "HEAD", "--key", "ID", "--json", "--run", run])
        .output()
        .unwrap();
    let r: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        edits(&r),
        ["data.csv:2", "gone.csv (deleted file)", "q.sql:2"]
    );
    let changes = r["changes"].as_array().unwrap().iter();
    let keys: Vec<_> = changes.map(|c| (&c["key"]["ID"], &c["kind"])).collect();
    let expected = json!([
        ["2!", "added"],
        ["A", "removed"],
        ["B", "added"],
        ["C", "removed"],
        ["two!", "removed"]
    ]);
    assert_eq!(json!(keys), expected);
}

#[test]
fn permissions_are_kept() {
    let script = "#!/bin/sh\necho id\necho 1\n";
    let dir = repository(&[
        ("run.sh", script),
        ("tool.sh", script),
        ("fixed.csv", "3\n"),
    ]);
    let mode = |path: &str, mode| {
        let mode = fs::Permissions::from_mode(mode);
        fs::set_permissions(dir.path().join(path), mode).unwrap();
    };
    mode("run.sh", 0o755);
    mode("tool.sh", 0o755);
    commit(dir.path());
    edit(dir.path(), "run.sh", "echo 1", "echo 2");
    edit(dir.path(), "fixed.csv", "3", "4");
    mode("fixed.csv", 0o444);
    fs::remove_file(dir.path().join("tool.sh")).unwrap();
    if cfg!(target_os = "macos") {
        let mut lock = command("chflags", dir.path());
        assert!(lock.args(["uchg", "fixed.csv"]).status().unwrap().success());
    }
    let run = "./run.sh && cat fixed.csv && if [ -e tool.sh ]; then ./tool.sh | sed 1d; fi";
    let r = report(dir.path(), run, &["--git", "HEAD"]);
    if cfg!(target_os = "macos") {
        let mut unlock = command("chflags", dir.path());
        let unlock = unlock.args(["nouchg", "fixed.csv"]).status();
        assert!(unlock.unwrap().success());
    }
    assert_eq!(edits(&r).len(), 3);
    assert_eq!(changes(&r).len(), 4, "{r:#}");
}

/// The database is reached through a relative link that leaves the repository.
#[test]
fn links_pipes_and_a_temporary_directory_inside() {
    let dir = edited_models();
    let outside = tempfile::tempdir().unwrap();
    fs::rename(dir.path().join("shop.db"), outside.path().join("real.db")).unwrap();
    let up = Path::new("..").join(outside.path().file_name().unwrap());
    symlink(up.join("real.db"), dir.path().join("shop.db")).unwrap();
    symlink("no/such/file", dir.path().join("nowhere")).unwrap();
    let pipe = command("mkfifo", dir.path()).arg("pipe").status().unwrap();
    assert!(pipe.success());
    write(dir.path(), "tmp/other", "");
    write(dir.path(), "secret/file", "");
    let secret = |mode| {
        let mode = fs::Permissions::from_mode(mode);
        fs::set_permissions(dir.path().join("secret"), mode).unwrap();
    };
    secret(0o000);
    let ignored = "*.db\ntmp\nnowhere\npipe\nsecret\n";
    write(dir.path(), ".git/info/exclude", ignored);
    let run = "[ -L nowhere ] && [ -L shop.db ] && [ ! -e pipe ] && [ -e tmp/other ] &&
        [ -z \"$(ls tmp | grep hunkblame)\" ] &&
        sed 's/create view/create temp view/' models/stg_orders.sql models/fct_orders.sql |
        /usr/bin/sqlite3 -csv -header shop.db";
    let out = command(env!("CARGO_BIN_EXE_hunkblame"), dir.path())
        .args(["--git", "HEAD", "--key", "id", "--run", run])
        .env("TMPDIR", dir.path().join("tmp"))
        .output()
        .unwrap();
    secret(0o700);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "stderr: {stderr}");
    assert_eq!(fs::read_dir(dir.path().join("tmp")).unwrap().count(), 1);
}

#[test]
fn the_users_git_settings_change_nothing() {
    let dir = edited_models();
    git(
        dir.path(),
        &["mv", "models/fct_orders.sql", "models/fct.sql"],
    );
    write(dir.path(), "new.sql", "select 1;\n");
    let models = dir.path().join("models");
    let run = "cat stg_orders.sql fct*.sql | /usr/bin/sqlite3 -csv -header ../shop.db";
    let plain = report(&models, run, &["--git", "HEAD"]);
    assert_eq!(edits(&plain).len(), 4);
    for (name, value) in [
        ("diff.external", "false"),
        ("diff.renames", "copies"),
        ("diff.noprefix", "true"),
        ("diff.relative", "true"),
        ("diff.sql.textconv", "false"),
        ("diff.sql.command", "false"),
        ("diff.autoRefreshIndex", "false"),
        ("diff.context", "0"),
        ("color.ui", "always"),
        ("core.quotePath", "true"),
        ("core.pager", "false"),
        ("core.abbrev", "4"),
        ("status.showUntrackedFiles", "no"),
        ("status.relativePaths", "true"),
    ] {
        git(dir.path(), &["config", name, value]);
    }
    write(dir.path(), ".git/info/attributes", "*.sql diff=sql\n");
    assert_eq!(report(&models, run, &["--git", "HEAD"]), plain);
}

#[test]
fn nothing_changed() {
    let dir = repository(&[("models/stg_orders.sql", STG)]);
    let out = hunkblame(dir.path(), "echo id", &["--git", "HEAD"]);
    assert_eq!(out.status.code(), Some(0));
}

#[test]
fn wrong_calls_say_what_to_do() {
    let dir = edited_models();
    let fails = |args: &[&str], run: &str, message: &str| {
        fails_with(&hunkblame(dir.path(), run, args), message);
    };
    fails(
        &["--git", "HEAD"],
        "cat {file}",
        "with --git there is no {file}",
    );
    fails(
        &["--git"],
        MODELS,
        "--git needs a revision: a branch such as main",
    );
    fails(&["--git", "nope"], MODELS, "\"nope\" is not a commit");
    fails(&["--git", "models"], MODELS, "right after --git");
    fails(&["--git=--all"], MODELS, "\"--all\" is not a commit");
    fails(
        &["--git", "HEAD", "models", "modles"],
        MODELS,
        "'modles' did not match",
    );
    fails(&["only.sql"], "cat {file}", "give two files, OLD and NEW");
    fails(
        &["a", "b", "c"],
        "cat {file}",
        "hunkblame --git REV [PATH]...",
    );
    let lines = |word: &str| (0..65).map(|i| format!("{word} {i}\n")).collect::<String>();
    write(dir.path(), "long.sql", &lines("old"));
    commit(dir.path());
    let large = File::create(dir.path().join("large.bin")).unwrap();
    large.set_len(101 << 20).unwrap();
    fails(&["--git", "HEAD"], MODELS, "add ':!/large.bin' after");
    fs::remove_file(dir.path().join("large.bin")).unwrap();
    write(dir.path(), "long.sql", &lines("new"));
    fails(&["--git", "HEAD"], MODELS, "65 edits found");
    fails(&["--git", "HEAD"], MODELS, "name the files or directories");
    fails(
        &["--git", "HEAD~1", "models"],
        "false",
        "the old version failed",
    );
}

#[test]
fn places_without_an_old_version() {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        let mut binary = command(env!("CARGO_BIN_EXE_hunkblame"), dir.path());
        binary.env("GIT_CEILING_DIRECTORIES", dir.path().parent().unwrap());
        binary.args(["--key", "id", "--run", "echo id"]).args(args);
        binary.output().unwrap()
    };
    fails_with(&run(&["--git", "main"]), "--git needs a git repository");
    git(dir.path(), &["init", "-q", "-b", "main"]);
    fails_with(&run(&["--git", "main"]), "no commit yet");
    commit(dir.path());
    git(dir.path(), &["checkout", "-q", "--orphan", "other"]);
    fails_with(&run(&["--git", "main"]), "no commit yet");
    write(dir.path(), "a.sql", "a\n");
    commit(dir.path());
    fails_with(&run(&["--git", "main"]), "git fetch --unshallow");
}

#[test]
fn a_shallow_clone_without_the_merge_base() {
    let dir = repository(&[("a.sql", "a\n")]);
    git(dir.path(), &["checkout", "-q", "-b", "work"]);
    write(dir.path(), "a.sql", "b\n");
    commit(dir.path());
    git(dir.path(), &["checkout", "-q", "main"]);
    write(dir.path(), "a.sql", "c\n");
    commit(dir.path());
    let clone = tempfile::tempdir().unwrap();
    let from = format!("file://{}", dir.path().display());
    let shallow = ["clone", "-q", "--depth=1", "--no-single-branch"];
    git(
        clone.path(),
        &[&shallow[..], &["-b", "work", &from, "c"]].concat(),
    );
    let out = hunkblame(
        &clone.path().join("c"),
        "echo id",
        &["--git", "origin/main"],
    );
    fails_with(&out, "git fetch --unshallow");
}

#[test]
fn changed_links_and_submodules_are_refused_by_name() {
    let dir = repository(&[
        ("models/stg_orders.sql", STG),
        ("models/fct_orders.sql", FCT),
    ]);
    symlink("models", dir.path().join("ln k")).unwrap();
    fs::create_dir_all(dir.path().join("vendor/lib")).unwrap();
    let id = git(dir.path(), &["rev-parse", "HEAD"]);
    let link = |id: &str| format!("160000,{id},vendor/lib");
    git(
        dir.path(),
        &["update-index", "--add", "--cacheinfo", &link(&id)],
    );
    git(dir.path(), &["add", "ln k"]);
    git(dir.path(), &["commit", "-q", "-m", "links"]);
    edit_models(dir.path());
    assert_eq!(
        changes(&report(dir.path(), MODELS, &["--git", "HEAD"])).len(),
        3
    );

    let try_all = || hunkblame(dir.path(), MODELS, &["--git", "HEAD"]);
    fs::remove_file(dir.path().join("ln k")).unwrap();
    symlink("elsewhere", dir.path().join("ln k")).unwrap();
    fails_with(&try_all(), "ln k is a symbolic link that changed");
    let r = report(dir.path(), MODELS, &["--git", "HEAD", "models"]);
    assert_eq!(changes(&r).len(), 3);
    git(dir.path(), &["checkout", "-q", "ln k"]);
    let other = git(dir.path(), &["rev-parse", "HEAD"]);
    git(dir.path(), &["update-index", "--cacheinfo", &link(&other)]);
    fails_with(&try_all(), "vendor/lib is a submodule that changed");
    git(dir.path(), &["reset", "-q"]);
    git(dir.path(), &["init", "-q", "nested"]);
    commit(&dir.path().join("nested"));
    fails_with(&try_all(), "nested is a git repository of its own");
}

/// Writing through such a link would change the files it leads to.
#[test]
fn a_directory_replaced_by_an_ignored_link_is_not_written_through() {
    let dir = repository(&[("models/a.sql", "a\n")]);
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "a.sql", "b\n");
    fs::remove_dir_all(dir.path().join("models")).unwrap();
    symlink(outside.path(), dir.path().join("models")).unwrap();
    write(dir.path(), ".git/info/exclude", "models\n");
    let out = hunkblame(dir.path(), "echo id; cat models/a.sql", &["--git", "HEAD"]);
    fails_with(&out, "models is now a symbolic link");
    let text = fs::read_to_string(outside.path().join("a.sql")).unwrap();
    assert_eq!(text, "b\n");
}

#[test]
fn the_report_is_the_same_for_every_number_of_jobs() {
    let dir = edited_models();
    for run in [MODELS, "cat models/none.sql"] {
        let expected = hunkblame(dir.path(), run, &["--git", "HEAD", "--json"]);
        for jobs in ["1", "4", "16"] {
            let args = ["--git", "HEAD", "--json", "--jobs", jobs];
            assert_eq!(hunkblame(dir.path(), run, &args), expected, "{jobs} jobs");
        }
    }
}

/// The git that is called here hangs when it is to write the old files.
#[test]
fn a_sudden_end_while_git_works_leaves_nothing() {
    let dir = edited_models();
    let (tmp, bin) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let started = bin.path().join("started");
    let hangs = "case \"$*\" in *checkout-index*) touch \"${0%/*}/started\"; exec sleep 5; esac";
    let fake = format!("#!/bin/sh\n{hangs}\nPATH=${{PATH#*:}} exec git \"$@\"\n");
    write(bin.path(), "git", &fake);
    fs::set_permissions(bin.path().join("git"), fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        bin.path().display(),
        std::env::var("PATH").unwrap()
    );
    let mut binary = command(env!("CARGO_BIN_EXE_hunkblame"), dir.path());
    binary.args(["--git", "HEAD", "--key", "id", "--run", MODELS]);
    let mut child = binary
        .env("PATH", path)
        .env("TMPDIR", tmp.path())
        .spawn()
        .unwrap();
    let wait = |done: &dyn Fn() -> bool| {
        let start = SystemTime::now();
        while !done() {
            assert!(start.elapsed().unwrap() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let entries = || fs::read_dir(tmp.path()).unwrap().count();
    wait(&|| started.exists());
    assert_eq!(entries(), 1);
    child.kill().unwrap();
    child.wait().unwrap();
    wait(&|| entries() == 0);
}

#[test]
fn the_readme_example_prints_what_it_says() {
    let readme = fs::read_to_string("README.md").unwrap();
    let section = readme.split("### Changes in several files").nth(1).unwrap();
    let block = |kind: &str| {
        let text = section.split(&format!("```{kind}\n")).nth(1).unwrap();
        text.split("```").next().unwrap()
    };
    let dir = edited_models();
    let programs = Path::new(env!("CARGO_BIN_EXE_hunkblame")).parent().unwrap();
    let path = format!("{}:{}", programs.display(), std::env::var("PATH").unwrap());
    let mut shell = command("sh", dir.path());
    let out = shell.args(["-c", block("sh")]).env("PATH", path);
    let out = out.output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        block("text"),
        "{stderr}"
    );
    assert_eq!(out.status.code(), Some(1), "{stderr}");
}
