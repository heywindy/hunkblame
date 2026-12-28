//! Runs the examples in the README and compares their output with what is printed there.
//! The one with `--git` is in `git.rs`.

use std::path::Path;
use std::process::{Command, Stdio};

/// The first block that starts with `open`, a fence and a kind, at or after `from`, and where it
/// ends.
fn block<'a>(text: &'a str, open: &str, from: usize) -> (&'a str, usize) {
    let start = from + text[from..].find(&format!("\n{open}\n")).unwrap() + open.len() + 2;
    let fence = open.trim_end_matches(char::is_alphabetic);
    let end = start + text[start..].find(&format!("\n{fence}\n")).unwrap() + 1;
    (&text[start..end], end)
}

/// Runs `script`, whose last command has to exit with 1 after `expected` was printed.
fn check(script: &str, expected: &str) {
    let programs = Path::new(env!("CARGO_BIN_EXE_hunkblame")).parent().unwrap();
    let path = format!("{}:{}", programs.display(), std::env::var("PATH").unwrap());
    let mut shell = Command::new("sh");
    let shell = shell.args(["-c", script]).env("PATH", path);
    let out = shell.stdin(Stdio::null()).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected, "{stderr}");
    assert_eq!(out.status.code(), Some(1), "{stderr}");
}

#[test]
fn the_examples_print_what_the_readme_says() {
    let readme = std::fs::read_to_string("README.md").unwrap();
    let (first, end) = block(&readme, "```sh", readme.find("## Try it").unwrap());
    let (text, _) = block(&readme, "```text", end);
    check(first, text);
    let section = readme.find("### In a pull request").unwrap();
    let (second, end) = block(&readme, "```sh", section);
    let (markdown, _) = block(&readme, "````markdown", end);
    check(&(first.to_owned() + second), &(text.to_owned() + markdown));
}
