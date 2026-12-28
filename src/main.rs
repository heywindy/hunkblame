//! Says which edit in a script changed which row of its output.
//!
//! The script is run as the old version, as the new version, with each edit
//! applied alone and with each edit taken out. Comparing those outputs key by
//! key tells which edits are enough, and which are needed, for every change.

mod analyze;
mod guard;
mod hunks;
mod markdown;
mod repo;
mod report;
mod run;
mod table;

use clap::{Parser, ValueEnum};
use std::io::{BufWriter, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

/// The two ways to call the program.
const USAGE: &str = "hunkblame OLD NEW --key COLUMN[,COLUMN] --run 'COMMAND {file}' [OPTIONS]
       hunkblame --git REV [PATH]... --key COLUMN[,COLUMN] --run 'COMMAND' [OPTIONS]";

/// How the report is printed.
#[derive(Clone, Copy, ValueEnum)]
enum Format {
    /// For a terminal
    Text,
    /// Everything, for other programs
    Json,
    /// Markdown, to paste into a GitHub pull request
    Md,
}

/// Which edit in your script changed which row?
///
/// Exits 0 when the output is the same, 1 when it changed, 2 on error.
#[derive(Parser)]
#[command(version, override_usage = USAGE)]
struct Args {
    /// The script before and after the edits; with --git, the files and
    /// directories whose changes count as edits [default: all]
    #[arg(value_name = "PATH")]
    paths: Vec<PathBuf>,
    /// Take the edits from git: all that changed since this branch left REV,
    /// uncommitted work and new files included. Each run gets its own copy of
    /// the working directory
    #[arg(long, value_name = "REV", num_args = 0..=1, default_missing_value = "")]
    git: Option<String>,
    /// Column that identifies a row; separate several with commas
    #[arg(long, value_delimiter = ',', required = true)]
    key: Vec<String>,
    /// Shell command that prints CSV with a header; without --git, {file} is
    /// the path of the script
    #[arg(long)]
    run: String,
    /// How to print the report
    #[arg(long, value_enum, default_value_t = Format::Text)]
    format: Format,
    /// Short for --format json
    #[arg(long, conflicts_with = "format")]
    json: bool,
    /// Seconds allowed for each run
    #[arg(long, default_value_t = 60)]
    timeout: u64,
    /// Most runs of the command. N edits usually take 2N + 4, and more when some
    /// of them do not run without others
    #[arg(long, default_value_t = 300)]
    max_runs: usize,
    /// Runs at the same time; keep 1 if the command writes to anything shared
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u16).range(1..))]
    jobs: u16,
}

/// Whether a path is a pipe made by the shell, as in `<(git show main:q.sql)`.
fn is_pipe(path: &Path) -> bool {
    path.starts_with("/dev") || path.starts_with("/proc")
}

/// The name for the script when it runs: that of a real file with an
/// extension if there is one, so that the command recognises its type.
fn script_name(old: &Path, new: &Path) -> String {
    let real = [new, old].into_iter().filter(|path| !is_pipe(path));
    let named = real.filter(|path| path.extension().is_some());
    let name = named.filter_map(Path::file_name).next();
    name.map_or("script".into(), |name| name.to_string_lossy().into_owned())
}

/// The edits between two files.
fn from_files(args: &Args) -> Result<(hunks::Patch, run::Place), String> {
    let [old, new] = args.paths.as_slice() else {
        return Err(format!(
            "give two files, OLD and NEW, or --git REV for the changes in a repository\n\n\
             Usage: {USAGE}"
        ));
    };
    let read = |path: &PathBuf| {
        std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
    };
    if !args.run.contains("{file}") {
        return Err("--run must contain {file}".to_owned());
    }
    let patch = hunks::Patch::new(vec![hunks::Versions {
        path: if is_pipe(new) {
            String::new()
        } else {
            new.display().to_string()
        },
        old: Some(read(old)?),
        new: Some(read(new)?),
    }])
    .map_err(|e| format!("{e}; compare in two steps, with a version in between"))?;
    let name = script_name(old, new);
    Ok((patch, run::Place::File { name }))
}

/// The edits in the working directory since the current branch left `rev`.
fn from_git(rev: &str, args: &Args) -> Result<(hunks::Patch, run::Place), String> {
    if args.run.contains("{file}") {
        return Err(
            "with --git there is no {file}: the command runs in a copy of the \
                    repository, so name the files themselves, as in 'cat models/*.sql | ...'"
                .to_owned(),
        );
    }
    let (repo, versions) = repo::Repo::open(rev, &args.paths)?;
    let patch = hunks::Patch::new(versions).map_err(|e| {
        format!(
            "{e}: name the files or directories to test after the revision, as in \
             `--git {rev} models/orders`; the others then stay as they are now in every run"
        )
    })?;
    Ok((patch, run::Place::Copy(repo)))
}

/// Finds the edits, analyses them and prints the report. Returns whether
/// anything changed.
fn hunkblame(args: Args) -> Result<bool, String> {
    let (patch, place) = match &args.git {
        Some(rev) => from_git(rev, &args)?,
        None => from_files(&args)?,
    };
    let timeout = Duration::from_secs(args.timeout);
    let key = args.key.iter().map(|name| name.trim().to_owned()).collect();
    let jobs = usize::from(args.jobs);
    let runner = run::Runner::new(&patch, place, args.run, key, timeout, jobs)?;
    let analysis = analyze::analyze(runner, args.max_runs)?;
    let mut out = BufWriter::new(std::io::stdout().lock());
    let written = match args.format {
        _ if args.json => report::json(&mut out, &patch, &analysis),
        Format::Json => report::json(&mut out, &patch, &analysis),
        Format::Text => out.write_all(report::text(&patch, &analysis).as_bytes()),
        Format::Md => out.write_all(markdown::markdown(&patch, &analysis).as_bytes()),
    };
    match written.and_then(|()| out.flush()) {
        Err(e) if e.kind() != ErrorKind::BrokenPipe => Err(format!("cannot write the report: {e}")),
        _ => Ok(analysis.changed()),
    }
}

fn main() -> ExitCode {
    match hunkblame(Args::parse()) {
        Ok(changed) => ExitCode::from(u8::from(changed)),
        Err(message) => {
            eprintln!("hunkblame: {message}");
            ExitCode::from(2)
        }
    }
}
