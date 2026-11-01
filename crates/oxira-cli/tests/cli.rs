//! Runs the real binary against a temporary profile.

use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Unique temp directory removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!("oxira-cli-{}-{n}", std::process::id())))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(profile: &TempDir, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_oxira-cli"))
        .arg("--profile")
        .arg(&profile.0)
        .args(args)
        .output()
        .expect("run oxira-cli")
}

#[test]
fn demo_then_tabs_lists_three_urls() {
    let profile = TempDir::new();
    let demo = run(&profile, &["demo"]);
    assert!(demo.status.success());

    let tabs = run(&profile, &["tabs"]);
    assert!(tabs.status.success());
    let out = String::from_utf8(tabs.stdout).unwrap();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 3, "{out}");
    for (line, url) in lines.iter().zip([
        "https://example.com/",
        "https://rust-lang.org/",
        "https://github.com/",
    ]) {
        assert!(line.contains(url), "{line} should contain {url}");
    }
}

#[test]
fn history_finds_demo_page() {
    let profile = TempDir::new();
    assert!(run(&profile, &["demo"]).status.success());
    let out = run(&profile, &["history", "rust"]);
    assert!(out.status.success());
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .contains("rust-lang.org")
    );
}

#[test]
fn unknown_command_exits_2() {
    let profile = TempDir::new();
    let out = run(&profile, &["bogus"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(!out.stderr.is_empty());
    assert_eq!(run(&profile, &["open"]).status.code(), Some(2));
}
