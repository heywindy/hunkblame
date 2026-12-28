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
use std::io::Write;
use std::path::PathBuf;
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
}

/// Reads both scripts, analyses them and returns the report and whether anything changed.
fn hunkblame(args: Args) -> Result<(String, bool), String> {
    let read = |path: &PathBuf| {
        std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
    };
    if !args.run.contains("{file}") {
        return Err("--run must contain {file}".to_owned());
    }
    let script = hunks::Script::diff(&read(&args.old)?, &read(&args.new)?)?;
    let suffix = [&args.new, &args.old]
        .iter()
        .find_map(|path| path.extension())
        .map(|ext| format!(".{}", ext.to_string_lossy()))
        .unwrap_or_default();
    let timeout = Duration::from_secs(args.timeout);
    let runner = run::Runner::new(&script, args.run, suffix, args.key, timeout);
    let analysis = analyze::analyze(runner)?;
    let text = if args.json {
        report::json(&script, &analysis)
    } else {
        report::text(&script, &analysis)
    };
    Ok((text, analysis.changed()))
}

fn main() -> ExitCode {
    match hunkblame(Args::parse()) {
        Ok((text, changed)) => match std::io::stdout().write_all(text.as_bytes()) {
            Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => {
                eprintln!("hunkblame: cannot write the report: {e}");
                ExitCode::from(2)
            }
            _ => ExitCode::from(u8::from(changed)),
        },
        Err(message) => {
            eprintln!("hunkblame: {message}");
            ExitCode::from(2)
        }
    }
}
