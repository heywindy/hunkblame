//! Says which edit in a script changed which row of its output.
//!
//! The script is run as the old version, as the new version, with each edit
//! applied alone and with each edit taken out. Comparing those outputs key by
//! key tells which edits are enough, and which are needed, for every change.

mod analyze;
mod hunks;
mod report;
mod run;
mod table;

use clap::Parser;
use std::io::{BufWriter, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

/// Which edit in your script changed which row?
///
/// Exits 0 when the output is the same, 1 when it changed, 2 on error.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Script before the edits
    old: PathBuf,
    /// Script after the edits
    new: PathBuf,
    /// Column that identifies a row; separate several with commas
    #[arg(long, value_delimiter = ',', required = true)]
    key: Vec<String>,
    /// Shell command that runs the script at {file} and prints CSV with a header
    #[arg(long)]
    run: String,
    /// Print the report as JSON
    #[arg(long)]
    json: bool,
    /// Seconds allowed for each run
    #[arg(long, default_value_t = 60)]
    timeout: u64,
    /// Most runs of the command; more are only needed when edits depend on each other
    #[arg(long, default_value_t = 300)]
    max_runs: usize,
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

/// Reads both scripts, analyses them and prints the report. Returns whether
/// anything changed.
fn hunkblame(args: Args) -> Result<bool, String> {
    let read = |path: &PathBuf| {
        std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
    };
    if !args.run.contains("{file}") {
        return Err("--run must contain {file}".to_owned());
    }
    let patch = hunks::Patch::new(vec![hunks::Versions {
        path: if is_pipe(&args.new) {
            String::new()
        } else {
            args.new.display().to_string()
        },
        old: Some(read(&args.old)?),
        new: Some(read(&args.new)?),
    }])?;
    let place = run::Place::File {
        name: script_name(&args.old, &args.new),
    };
    let timeout = Duration::from_secs(args.timeout);
    let key = args.key.iter().map(|name| name.trim().to_owned()).collect();
    let runner = run::Runner::new(&patch, place, args.run, key, timeout)?;
    let analysis = analyze::analyze(runner, args.max_runs)?;
    let mut out = BufWriter::new(std::io::stdout().lock());
    let written = if args.json {
        report::json(&mut out, &patch, &analysis)
    } else {
        out.write_all(report::text(&patch, &analysis).as_bytes())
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
