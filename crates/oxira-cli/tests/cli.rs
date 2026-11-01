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

#[test]
fn search_engine_choice_is_listed_and_unknown_exits_2() {
    let profile = TempDir::new();
    let set = run(&profile, &["search-engine", "bing"]);
    assert!(set.status.success());
    let out = run(&profile, &["search-engines"]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.lines().count(), 10, "{text}");
    for line in text.lines() {
        assert_eq!(
            line.starts_with("* "),
            line.starts_with("* bing "),
            "{line}"
        );
    }
    assert!(text.contains("* bing  Bing  https://www.bing.com/search?q={}"));

    let bad = run(&profile, &["search-engine", "nope"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(!bad.stderr.is_empty());
    let bad = run(
        &profile,
        &["search-engine", "custom", "X", "https://x.test/"],
    );
    assert_eq!(bad.status.code(), Some(2));
    let text = String::from_utf8(run(&profile, &["search-engines"]).stdout).unwrap();
    assert!(text.contains("* bing "), "{text}");

    assert!(
        run(
            &profile,
            &["search-engine", "custom", "Mine", "https://x.test/?q={}"]
        )
        .status
        .success()
    );
    let text = String::from_utf8(run(&profile, &["search-engines"]).stdout).unwrap();
    assert!(
        text.contains("* custom  Mine  https://x.test/?q={}"),
        "{text}"
    );
}

#[test]
fn stress_reclaims_memory_within_budget() {
    let profile = TempDir::new();
    let out = run(&profile, &["stress", "20", "1024"]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.lines().any(|l| l == "ok"), "{text}");
    let after: u64 = text
        .lines()
        .find_map(|l| l.strip_prefix("total after: "))
        .and_then(|l| l.strip_suffix(" MiB"))
        .expect("after total")
        .parse()
        .unwrap();
    assert!(after <= 1024, "{text}");
    // The mode used for the run is not left behind.
    let mode = String::from_utf8(run(&profile, &["resource-mode"]).stdout).unwrap();
    assert_eq!(mode.trim(), "balanced");
}

#[test]
fn resource_mode_is_set_and_bogus_exits_2() {
    let profile = TempDir::new();
    assert!(
        run(&profile, &["resource-mode", "aggressive"])
            .status
            .success()
    );
    let mode = String::from_utf8(run(&profile, &["resource-mode"]).stdout).unwrap();
    assert_eq!(mode.trim(), "aggressive");
    let bad = run(&profile, &["resource-mode", "bogus"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(!bad.stderr.is_empty());
    let memory = run(&profile, &["memory"]);
    assert!(memory.status.success());
    assert!(String::from_utf8(memory.stdout).unwrap().contains("total "));
}
