//! Runs the example in the README and compares its output with what is printed there.

use std::path::Path;
use std::process::{Command, Stdio};

/// The first fenced block of a kind at or after `from`, and where it ends.
fn block<'a>(text: &'a str, kind: &str, from: usize) -> (&'a str, usize) {
    let open = format!("```{kind}\n");
    let start = from + text[from..].find(&open).unwrap() + open.len();
    let end = start + text[start..].find("```").unwrap();
    (&text[start..end], end)
}

#[test]
fn the_example_prints_what_the_readme_says() {
    let readme = std::fs::read_to_string("README.md").unwrap();
    let (script, end) = block(&readme, "sh", readme.find("## Try it").unwrap());
    let (expected, _) = block(&readme, "text", end);
    let program = Path::new(env!("CARGO_BIN_EXE_hunkblame"));
    let path = std::env::var("PATH").unwrap();
    let out = Command::new("sh")
        .args(["-c", script])
        .env(
            "PATH",
            format!("{}:{path}", program.parent().unwrap().display()),
        )
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{stderr}");
    assert_eq!(out.status.code(), Some(1), "{stderr}");
}
