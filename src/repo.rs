//! Takes the edits from git, and gives each run its own copy of the working directory.

use crate::guard::Guard;
use crate::hunks::{Patch, Versions};
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fs::{self, File, Permissions};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

/// Settings that keep git from running the user's hooks and from writing to
/// the repository or its submodules.
const SETTINGS: [&str; 4] = [
    "core.fsmonitor=false",
    "core.hooksPath=/dev/null",
    "core.splitIndex=false",
    "submodule.recurse=false",
];
/// What git gives as the mode of a submodule.
const SUBMODULE: &str = "160000";
/// What git gives as the mode of a file that does not exist.
const ABSENT: &str = "000000";
/// Most bytes of a file that can be an edit; edits are kept in memory.
const MAX_SIZE: u64 = 100 << 20;
/// The flags of macOS that keep a file from being changed or removed.
#[cfg(target_os = "macos")]
const LOCKED: u32 = 0x0006_0006;
/// How many threads copy files.
const THREADS: usize = 4;

/// A working directory in which some files are edits.
pub struct Repo {
    /// The top directory, without symbolic links in its path.
    root: PathBuf,
    /// The current directory, seen from the top.
    inside: PathBuf,
    /// The permissions that a checkout gives to the old files.
    permissions: HashMap<String, Permissions>,
}

/// A git command that leaves the repository as it is.
fn git(args: &[&str]) -> Command {
    let mut git = Command::new("git");
    for setting in SETTINGS {
        git.args(["-c", setting]);
    }
    git.args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null());
    git
}

/// Runs git and returns what it prints, or its error output.
fn output(git: &mut Command) -> Result<Vec<u8>, String> {
    let out = git.output().map_err(|e| format!("cannot run git: {e}"))?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

/// Runs git and returns the one line it prints.
fn line(git: &mut Command) -> Result<OsString, String> {
    let mut line = output(git)?;
    line.pop();
    Ok(OsString::from_vec(line))
}

/// Why a changed path cannot be an edit, and how to go on without it.
fn refuse(path: &str, what: &str) -> String {
    let path = path.trim_end_matches('/');
    format!(
        "{path} {what}, so --git cannot switch it on and off: add ':!/{path}' after the revision \
         to leave it as it is now in every run"
    )
}

/// The commit where the current branch left `rev`.
fn merge_base(rev: &str) -> Result<String, String> {
    let exists = |rev: &str| {
        let commit = format!("{rev}^{{commit}}");
        line(&mut git(&["rev-parse", "--verify", "--quiet", &commit])).is_ok()
    };
    if rev.is_empty() {
        return Err(
            "--git needs a revision: a branch such as main, or HEAD for uncommitted work".into(),
        );
    }
    if !exists("HEAD") {
        return Err(
            "this branch has no commit yet, so there is no old version: commit first".into(),
        );
    }
    if rev.starts_with('-') || !exists(rev) {
        return Err(format!(
            "{rev:?} is not a commit in this repository: put a branch, a tag or a commit id right \
             after --git, and run `git fetch` first if it is new"
        ));
    }
    let base = line(&mut git(&["merge-base", rev, "HEAD"])).map_err(|_| {
        format!(
            "{rev} and HEAD have no commit in common: if this is a shallow clone, run \
             `git fetch --unshallow` first"
        )
    })?;
    Ok(base.to_string_lossy().into_owned())
}

/// Splits what git prints with `-z`.
fn names(list: &[u8]) -> Result<Vec<String>, String> {
    let names = list.split(|b| *b == 0).filter(|name| !name.is_empty());
    names
        .map(|name| {
            String::from_utf8(name.to_vec()).map_err(|_| {
                format!(
                    "{} has a name that is not UTF-8: name the files to test after the revision \
                     and leave it out",
                    String::from_utf8_lossy(name)
                )
            })
        })
        .collect()
}

/// Whether a pathspec leaves files out instead of naming them.
fn excludes(path: &Path) -> bool {
    let path = path.as_os_str().as_bytes();
    let long = path.split(|b| *b == b')').next().unwrap_or_default();
    path.starts_with(b":!")
        || path.starts_with(b":^")
        || path.starts_with(b":(") && long.windows(7).any(|word| word == b"exclude")
}

/// Copies the index, so that refreshing it leaves the user's own alone. Git
/// compares the time of the index with those of the files, so it is kept.
fn copy_index(to: &Path) -> Result<(), String> {
    let index = PathBuf::from(line(&mut git(&["rev-parse", "--git-path", "index"]))?);
    if index.exists() {
        let copied = fs::copy(&index, to)
            .and_then(|_| fs::metadata(&index)?.modified())
            .and_then(|time| File::options().write(true).open(to)?.set_modified(time));
        copied.map_err(|e| format!("cannot copy the git index: {e}"))?;
    }
    let _ = output(git(&["update-index", "-q", "--refresh"]).env("GIT_INDEX_FILE", to));
    Ok(())
}

/// The files that differ between `base` and the working directory, with their
/// old mode. Untracked files count unless git ignores them; files that a sparse
/// checkout leaves out do not. `paths` holds at least one that is not an exclusion.
fn changed(
    base: &str,
    index: &Path,
    paths: &[PathBuf],
    root: &Path,
) -> Result<BTreeMap<String, String>, String> {
    let mut others = git(&["ls-files", "--others", "--exclude-standard", "--full-name"]);
    others.args(["-z", "--"]).args(paths);
    let others = names(&output(others.env("GIT_INDEX_FILE", index))?)?;
    if let Some(path) = others.iter().find(|path| path.ends_with('/')) {
        return Err(refuse(path, "is a git repository of its own"));
    }
    let others = others.into_iter().map(|path| (path, ABSENT.to_owned()));
    let mut changed: BTreeMap<String, String> = others.collect();

    let mut diff = git(&["diff-index", "--raw", "-z", "--no-renames", "--no-relative"]);
    diff.args(["--ignore-submodules=none", base, "--"])
        .args(paths);
    let diff = names(&output(diff.env("GIT_INDEX_FILE", index))?)?;
    for [about, path] in diff.as_chunks::<2>().0 {
        let words: Vec<&str> = about.trim_start_matches(':').split(' ').collect();
        let (old, new) = (words[0], words[1]);
        if new != ABSENT && fs::symlink_metadata(root.join(path)).is_err() {
            continue;
        }
        if old == SUBMODULE || new == SUBMODULE {
            return Err(refuse(path, "is a submodule that changed"));
        }
        changed.insert(path.clone(), old.to_owned());
    }
    Ok(changed)
}

/// Fails when a path matches no file, old or new, so that a typing mistake
/// does not pass for "no change". `index` is that of the old version.
fn check_paths(paths: &[PathBuf], index: &Path) -> Result<(), String> {
    let mut list = git(&["ls-files", "--cached", "--others", "--error-unmatch", "--"]);
    list.args(paths.iter().filter(|path| !excludes(path)));
    output(list.env("GIT_INDEX_FILE", index))
        .map(drop)
        .map_err(|e| {
            let problem = e.lines().next().unwrap_or("one matches no file");
            format!("check the paths after the revision: {problem}")
        })
}

/// Writes the old version of some files to the new directory `to`, as a
/// checkout would. `index` is that of the old version.
fn check_out(files: &[&String], index: &Path, list: &Path, to: &Path) -> Result<(), String> {
    let io = |e: io::Error| format!("cannot write the old files: {e}");
    let git_dir = line(&mut git(&["rev-parse", "--absolute-git-dir"]))?;
    let names: Vec<u8> = files
        .iter()
        .flat_map(|name| name.bytes().chain([0]))
        .collect();
    fs::write(list, names).map_err(io)?;
    fs::create_dir(to).map_err(io)?;
    let mut checkout = git(&["checkout-index", "-q", "-z", "--stdin"]);
    checkout
        .env("GIT_DIR", git_dir)
        .env("GIT_WORK_TREE", to)
        .env("GIT_INDEX_FILE", index)
        .current_dir(to)
        .stdin(File::open(list).map_err(io)?);
    output(&mut checkout)
        .map(drop)
        .map_err(|e| format!("git cannot write the old files: {e}"))
}

/// The contents of a regular file; `None` when there is none. `path` is its
/// name in the repository.
fn read(file: &Path, path: &str) -> Result<Option<Vec<u8>>, String> {
    match fs::symlink_metadata(file) {
        Ok(about) if about.is_file() && about.len() > MAX_SIZE => {
            Err(refuse(path, "is new or changed and larger than 100 MB"))
        }
        Ok(about) if about.is_file() => fs::read(file)
            .map(Some)
            .map_err(|e| format!("cannot read {path}: {e}")),
        _ => Ok(None),
    }
}

/// The name that a file has on disk, when it differs from `path` only in case.
/// On a disk that ignores case, a file renamed in this way answers to both names.
fn other_case(root: &Path, path: &str) -> Option<String> {
    let real = root.join(path).canonicalize().ok()?;
    let real = real.strip_prefix(root).ok()?.to_str()?;
    let differs = real != path && real.to_lowercase() == path.to_lowercase();
    differs.then(|| real.to_owned())
}

/// The result of copying `path`, or `None` when it has just disappeared or when
/// the user may not read it, because then the command could not read it either.
fn unless_lost<T>(path: &Path, result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Ok(None),
        Err(_) if fs::symlink_metadata(path).is_err() => Ok(None),
        Err(e) => Err(io::Error::other(format!(
            "cannot copy {}: {e}",
            path.display()
        ))),
        Ok(value) => Ok(Some(value)),
    }
}

/// Resolves `.` and `..` in a path without looking at the disk.
fn plain(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => drop(plain.pop()),
            Component::CurDir => {}
            _ => plain.push(part),
        }
    }
    plain
}

impl Repo {
    /// Finds what changed between the commit where the branch left `rev` and
    /// the working directory as it is now, limited to `paths` if there are any.
    pub fn open(rev: &str, paths: &[PathBuf]) -> Result<(Repo, Vec<Versions>), String> {
        let io = |e: io::Error| format!("cannot prepare the repository: {e}");
        let root = line(&mut git(&["rev-parse", "--show-toplevel"])).map_err(|e| {
            format!(
                "--git needs a git repository: run it inside one, or give two files, OLD and NEW \
                 ({e})"
            )
        })?;
        let root = PathBuf::from(root).canonicalize().map_err(io)?;
        let inside = PathBuf::from(line(&mut git(&["rev-parse", "--show-prefix"]))?);
        let base = merge_base(rev)?;
        let mut paths = paths.to_vec();
        if paths.iter().all(|path| excludes(path)) {
            paths.push(root.clone());
        }

        let temporary = Guard::new().map_err(io)?;
        let scratch = temporary.dir.canonicalize().map_err(io)?;
        let (index, base_index) = (scratch.join("index"), scratch.join("base-index"));
        copy_index(&index)?;
        let mut changed = changed(&base, &index, &paths, &root)?;
        if let Ok(own) = scratch.strip_prefix(&root) {
            changed.retain(|path, _| !Path::new(path).starts_with(own));
        }
        output(git(&["read-tree", &base]).env("GIT_INDEX_FILE", &base_index))?;
        check_paths(&paths, &base_index)?;
        let old = changed.iter().filter(|(_, mode)| *mode != ABSENT);
        let old: Vec<&String> = old.map(|(path, _)| path).collect();
        let old_files = scratch.join("old");
        check_out(&old, &base_index, &scratch.join("list"), &old_files)?;

        let mut permissions = HashMap::new();
        let mut versions = Vec::new();
        for path in changed.keys().cloned() {
            let (before, now) = (old_files.join(&path), root.join(&path));
            if fs::read_link(&before).ok() != fs::read_link(&now).ok() {
                return Err(refuse(&path, "is a symbolic link that changed"));
            }
            if other_case(&root, &path).is_some_and(|name| changed.contains_key(&name)) {
                continue;
            }
            if let Ok(about) = fs::symlink_metadata(&before) {
                permissions.insert(path.clone(), about.permissions());
            }
            versions.push(Versions {
                old: read(&before, &path)?,
                new: read(&now, &path)?,
                path,
            });
        }
        let repo = Repo {
            root,
            inside,
            permissions,
        };
        Ok((repo, versions))
    }

    /// Copies the working directory to the empty directory `dir` and puts the
    /// version with the edits in `set` in place. Returns the directory in it
    /// that matches the current one, or why there can be no such version.
    pub fn put(&self, patch: &Patch, set: u64, dir: &Path) -> io::Result<Result<PathBuf, String>> {
        let dir = dir.canonicalize()?;
        let files = patch.paths().enumerate();
        let files: Vec<_> = files.map(|(i, path)| (path, patch.apply(i, set))).collect();
        if let Some(path) = clash(&files) {
            return Ok(Err(format!("{path} would be a file and a directory")));
        }
        self.copy(&dir)?;
        for (path, _) in files.iter().filter(|(_, text)| text.is_none()) {
            remove(&dir, path)?;
        }
        for (path, text) in &files {
            if let Some(text) = text {
                self.write(&dir, path, text)?;
            }
        }
        let inside = dir.join(&self.inside);
        fs::create_dir_all(&inside)?;
        Ok(Ok(inside))
    }

    /// Copies everything but `.git`, sockets and pipes to `dir`. The directory
    /// that holds `dir` is left out too, in case it is inside the repository.
    fn copy(&self, dir: &Path) -> io::Result<()> {
        let mut pending = vec![(self.root.clone(), dir.to_owned())];
        let mut files = Vec::new();
        while let Some((from, to)) = pending.pop() {
            for entry in unless_lost(&from, fs::read_dir(&from))?
                .into_iter()
                .flatten()
            {
                let entry = entry?;
                let (source, target) = (entry.path(), to.join(entry.file_name()));
                if entry.file_name() == ".git" || Some(source.as_path()) == dir.parent() {
                    continue;
                }
                let kind = entry.file_type()?;
                if kind.is_dir() {
                    if unless_lost(&source, copy_dir(&source, &target))?.is_some() {
                        pending.push((source, target));
                    }
                } else if kind.is_symlink() {
                    let link = fs::read_link(&source);
                    let link = link.and_then(|to| symlink(self.redirect(&from, to, dir), target));
                    unless_lost(&source, link)?;
                } else if kind.is_file() {
                    files.push((source, target));
                }
            }
        }
        let copy_all = |files: &[(PathBuf, PathBuf)]| {
            files.iter().try_for_each(|(source, target)| {
                unless_lost(source, copy_file(source, target)).map(drop)
            })
        };
        std::thread::scope(|scope| {
            let shares = files.chunks(files.len().div_ceil(THREADS).max(1));
            let threads: Vec<_> = shares
                .map(|files| scope.spawn(move || copy_all(files)))
                .collect();
            let mut results = threads.into_iter().map(|thread| thread.join());
            results.try_for_each(|result| {
                result.unwrap_or_else(|_| Err(io::Error::other("copying stopped halfway")))
            })
        })
    }

    /// Where the copy of a link in directory `from` points: into the copy when
    /// the original stays inside the repository, else to the same file as the
    /// original.
    fn redirect(&self, from: &Path, link: PathBuf, copy: &Path) -> PathBuf {
        let full = from.join(&link);
        let plain = plain(&full);
        if link.is_relative() && plain.starts_with(&self.root) {
            return link;
        }
        let real = full.canonicalize().unwrap_or(plain);
        match real.strip_prefix(&self.root) {
            Ok(rest) => copy.join(rest),
            Err(_) => full,
        }
    }

    /// Writes a file into a copy. Its permissions are those of the file that
    /// is there, or else those of the old version.
    fn write(&self, copy: &Path, path: &str, text: &[u8]) -> io::Result<()> {
        let target = place_of(copy, path)?;
        let permissions = fs::symlink_metadata(&target).map(|about| about.permissions());
        match &permissions {
            Ok(_) => fs::remove_file(&target)?,
            Err(_) => fs::create_dir_all(target.parent().unwrap_or(copy))?,
        }
        fs::write(&target, text)?;
        match permissions.ok().or(self.permissions.get(path).cloned()) {
            Some(permissions) => fs::set_permissions(&target, permissions),
            None => Ok(()),
        }
    }
}

/// A file with other files below it, which can happen when an edit puts a
/// directory in the place of a file and only some of the edits are made.
fn clash<'a>(files: &[(&'a str, Option<Vec<u8>>)]) -> Option<&'a str> {
    let there = files.iter().filter(|(_, text)| text.is_some());
    let mut there = there.map(|(path, _)| *path);
    let below = |path: &str, dir: &str| {
        let rest = path.strip_prefix(dir);
        rest.is_some_and(|rest| rest.starts_with('/'))
    };
    let all: Vec<&str> = there.clone().collect();
    there.find(|dir| all.iter().any(|path| below(path, dir)))
}

/// Creates a directory with the permissions of another, always open to its owner.
fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    let mode = fs::metadata(from)?.permissions().mode();
    fs::create_dir(to)?;
    fs::set_permissions(to, Permissions::from_mode(mode | 0o700))
}

/// Copies a file with its permissions, but without the flags that lock it on
/// macOS, because then the copy could be neither edited nor removed.
fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    if std::os::macos::fs::MetadataExt::st_flags(&fs::metadata(from)?) & LOCKED != 0 {
        io::copy(&mut File::open(from)?, &mut File::create(to)?)?;
        return fs::set_permissions(to, fs::metadata(from)?.permissions());
    }
    fs::copy(from, to).map(drop)
}

/// The place of a file in a copy. Fails when a link on the way leads elsewhere,
/// because writing there could change the user's own files.
fn place_of(copy: &Path, path: &str) -> io::Result<PathBuf> {
    let target = copy.join(path);
    let mut parents = target.ancestors().skip(1).take_while(|dir| *dir != copy);
    match parents.find(|dir| dir.is_symlink()) {
        Some(link) => {
            let link = link.strip_prefix(copy).unwrap_or(link).to_string_lossy();
            Err(io::Error::other(refuse(&link, "is now a symbolic link")))
        }
        None => Ok(target),
    }
}

/// Removes a file from a copy, and the directories that this leaves empty.
fn remove(copy: &Path, path: &str) -> io::Result<()> {
    let target = place_of(copy, path)?;
    if fs::symlink_metadata(&target).is_ok_and(|about| !about.is_dir()) {
        fs::remove_file(&target)?;
        let mut parents = target.ancestors().skip(1).take_while(|dir| *dir != copy);
        while parents
            .next()
            .is_some_and(|dir| fs::remove_dir(dir).is_ok())
        {}
    }
    Ok(())
}
