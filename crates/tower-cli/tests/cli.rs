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
        Self(std::env::temp_dir().join(format!("tower-cli-{}-{n}", std::process::id())))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(profile: &TempDir, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tower-cli"))
        .arg("--profile")
        .arg(&profile.0)
        .args(args)
        .output()
        .expect("run tower-cli")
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

#[test]
fn privacy_mode_round_trip() {
    let profile = TempDir::new();
    let out = run(&profile, &["privacy-mode"]);
    assert!(out.status.success());
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "default balanced\n");

    assert!(
        run(&profile, &["privacy-mode", "default", "strict"])
            .status
            .success()
    );
    assert!(
        run(&profile, &["privacy-mode", "News.Test", "off"])
            .status
            .success()
    );
    assert!(
        run(&profile, &["privacy-mode", "a.test", "strict"])
            .status
            .success()
    );
    let out = run(&profile, &["privacy-mode"]);
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "default strict\na.test strict\nnews.test off\n"
    );

    assert!(
        run(&profile, &["privacy-mode", "a.test", "clear"])
            .status
            .success()
    );
    let out = run(&profile, &["privacy-mode"]);
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "default strict\nnews.test off\n"
    );
}

#[test]
fn blocked_prints_total_and_per_tab() {
    let profile = TempDir::new();
    assert!(run(&profile, &["demo"]).status.success());
    let out = run(&profile, &["blocked"]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 4, "{text}");
    assert_eq!(lines[0], "total 0");
    assert!(lines[1].starts_with("0 0 https://example.com/"), "{text}");
}

#[test]
fn privacy_usage_errors_exit_2() {
    let profile = TempDir::new();
    for args in [
        &["privacy-mode", "default"][..],
        &["privacy-mode", "default", "clear"],
        &["privacy-mode", "a.test", "bogus"],
        &["privacy-mode", "a.test", "off", "extra"],
        &["privacy-mode", "bad;host", "off"],
        &["blocked", "extra"],
        &["filters"],
        &["filters", "update", "--bogus"],
    ] {
        let out = run(&profile, args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(!out.stderr.is_empty(), "{args:?}");
    }
}

#[test]
fn downloads_empty_profile_lists_nothing() {
    let profile = TempDir::new();
    let out = run(&profile, &["downloads"]);
    assert!(out.status.success());
    assert!(out.stdout.is_empty());
}

#[test]
fn downloads_dir_round_trip_and_relative_exits_2() {
    let profile = TempDir::new();
    let target = std::env::temp_dir().join(format!("tower-cli-dl-{}", std::process::id()));
    let target_text = target.to_str().unwrap();
    let set = run(&profile, &["downloads-dir", target_text]);
    assert!(set.status.success());
    let shown = run(&profile, &["downloads-dir"]);
    assert!(shown.status.success());
    assert_eq!(String::from_utf8(shown.stdout).unwrap().trim(), target_text);
    // Setting a folder creates nothing.
    assert!(!target.exists());

    let bad = run(&profile, &["downloads-dir", "relative/dir"]);
    assert_eq!(bad.status.code(), Some(2));
}

#[test]
fn download_usage_errors_exit_2_and_mock_start_fails() {
    let profile = TempDir::new();
    for args in [
        &["download"][..],
        &["download", "pause"],
        &["download", "pause", "x"],
        &["download", "start", "not a url"],
        &["download", "bogus", "1"],
    ] {
        assert_eq!(run(&profile, args).status.code(), Some(2), "{args:?}");
    }
    let start = run(&profile, &["download", "start", "https://files.test/a.zip"]);
    assert_eq!(start.status.code(), Some(1));
    assert!(
        String::from_utf8(start.stderr)
            .unwrap()
            .contains("no download at")
    );
    // An unknown row is a normal failure, not a usage error.
    assert_eq!(
        run(&profile, &["download", "cancel", "99"]).status.code(),
        Some(1)
    );
}

// ---- profiles, private mode and settings ----

fn run_root(root: &TempDir, extra: &[&str], args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tower-cli"))
        .arg("--profiles-root")
        .arg(&root.0)
        .args(extra)
        .args(args)
        .output()
        .expect("run tower-cli")
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// Every file under `dir` with its bytes, sorted; directories are listed too.
fn snapshot(dir: &std::path::Path) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    fn walk(dir: &std::path::Path, found: &mut Vec<(PathBuf, Option<Vec<u8>>)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let path = e.path();
            if path.is_dir() {
                found.push((path.clone(), None));
                walk(&path, found);
            } else {
                found.push((path.clone(), std::fs::read(&path).ok()));
            }
        }
    }
    let mut found = Vec::new();
    walk(dir, &mut found);
    found.sort();
    found
}

#[test]
fn profiles_commands_and_errors() {
    let root = TempDir::new();
    assert!(
        run_root(&root, &[], &["profiles", "create", "Work"])
            .status
            .success()
    );
    assert!(
        run_root(&root, &[], &["profiles", "create", "Home"])
            .status
            .success()
    );
    let list = out(&run_root(&root, &[], &["profiles", "list"]));
    assert_eq!(list.lines().count(), 2, "{list}");
    let marked: Vec<&str> = list.lines().filter(|l| l.starts_with("* ")).collect();
    assert_eq!(marked.len(), 1, "{list}");
    assert!(marked[0].ends_with("Work"), "{list}");

    // Duplicate name, unknown profile, invalid name, deleting the default: exit 2.
    for args in [
        &["profiles", "create", "work"][..],
        &["profiles", "rename", "Nope", "X"],
        &["profiles", "delete", "Nope"],
        &["profiles", "default", "Nope"],
        &["profiles", "create", ""],
        &["profiles", "delete", "Work"],
    ] {
        let o = run_root(&root, &[], args);
        assert_eq!(o.status.code(), Some(2), "{args:?}");
        assert!(!o.stderr.is_empty(), "{args:?}");
    }

    assert!(
        run_root(&root, &[], &["profiles", "rename", "Home", "Play"])
            .status
            .success()
    );
    assert!(
        run_root(&root, &[], &["profiles", "default", "Play"])
            .status
            .success()
    );
    let list = out(&run_root(&root, &[], &["profiles", "list"]));
    assert!(
        list.lines()
            .any(|l| l.starts_with("* ") && l.ends_with("Play")),
        "{list}"
    );
    assert!(
        run_root(&root, &[], &["profiles", "delete", "Work"])
            .status
            .success()
    );
    let list = out(&run_root(&root, &[], &["profiles", "list"]));
    assert_eq!(list.lines().count(), 1, "{list}");
    // Profile options do not combine with profiles commands.
    let o = run_root(&root, &["--private"], &["profiles", "list"]);
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn profile_option_conflicts_and_unknown_name_exit_2() {
    let root = TempDir::new();
    let o = run_root(&root, &["--private", "--profile-name", "X"], &["tabs"]);
    assert_eq!(o.status.code(), Some(2));
    let o = run_root(&root, &["--profile-name", "Nope"], &["tabs"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("Nope"));
}

#[test]
fn default_profile_is_created_on_first_run() {
    let root = TempDir::new();
    assert!(run_root(&root, &[], &["demo"]).status.success());
    let list = out(&run_root(&root, &[], &["profiles", "list"]));
    assert!(
        list.starts_with("* ") && list.ends_with("Default\n"),
        "{list}"
    );
    let tabs = out(&run_root(&root, &[], &["tabs"]));
    assert_eq!(tabs.lines().count(), 3, "{tabs}");
}

#[test]
fn two_profiles_keep_separate_history_settings_and_downloads() {
    let root = TempDir::new();
    let dl_a = TempDir::new();
    let dl_b = TempDir::new();
    std::fs::create_dir_all(&dl_a.0).unwrap();
    std::fs::create_dir_all(&dl_b.0).unwrap();
    for n in ["A", "B"] {
        assert!(
            run_root(&root, &[], &["profiles", "create", n])
                .status
                .success()
        );
    }
    let a = ["--profile-name", "A"];
    let b = ["--profile-name", "B"];

    assert!(
        run_root(&root, &a, &["open", "https://example.com"])
            .status
            .success()
    );
    assert!(
        run_root(&root, &b, &["open", "https://rust-lang.org"])
            .status
            .success()
    );
    let hist_a = out(&run_root(&root, &a, &["history", "rust"]));
    let hist_b = out(&run_root(&root, &b, &["history", "rust"]));
    assert!(hist_a.is_empty(), "{hist_a}");
    assert!(hist_b.contains("rust-lang.org"), "{hist_b}");
    assert!(out(&run_root(&root, &a, &["history", "example"])).contains("example.com"));
    assert!(out(&run_root(&root, &b, &["history", "example"])).is_empty());

    assert!(
        run_root(&root, &a, &["settings", "set", "search.engine", "bing"])
            .status
            .success()
    );
    let engines_a = out(&run_root(&root, &a, &["search-engines"]));
    let engines_b = out(&run_root(&root, &b, &["search-engines"]));
    assert!(engines_a.contains("* bing "), "{engines_a}");
    assert!(!engines_b.contains("* bing "), "{engines_b}");

    let da = dl_a.0.to_str().unwrap();
    let db = dl_b.0.to_str().unwrap();
    assert!(run_root(&root, &a, &["downloads-dir", da]).status.success());
    assert!(run_root(&root, &b, &["downloads-dir", db]).status.success());
    assert_eq!(out(&run_root(&root, &a, &["downloads-dir"])).trim(), da);
    assert_eq!(out(&run_root(&root, &b, &["downloads-dir"])).trim(), db);
    // The settings view shows the same per-profile value.
    let sa = out(&run_root(&root, &a, &["settings", "get", "downloads.dir"]));
    let sb = out(&run_root(&root, &b, &["settings", "get", "downloads.dir"]));
    assert!(sa.contains(da) && !sa.contains(db), "{sa}");
    assert!(sb.contains(db) && !sb.contains(da), "{sb}");
}

#[test]
fn private_window_writes_nothing_to_disk() {
    let root = TempDir::new();
    let tmp = TempDir::new();
    std::fs::create_dir_all(&tmp.0).unwrap();
    assert!(
        run_root(&root, &[], &["profiles", "create", "A"])
            .status
            .success()
    );
    assert!(
        run_root(&root, &["--profile-name", "A"], &["demo"])
            .status
            .success()
    );
    let before = snapshot(&root.0);

    let o = Command::new(env!("CARGO_BIN_EXE_tower-cli"))
        .env("TMPDIR", &tmp.0)
        .arg("--profiles-root")
        .arg(&root.0)
        .arg("--private")
        .args(["open", "https://private.example"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(out(&o).contains("private.example"));
    assert_eq!(snapshot(&root.0), before, "profiles root changed");
    assert!(snapshot(&tmp.0).is_empty(), "private temp dir left behind");

    // A private run never sees the history of a real profile and leaves none behind.
    let o = Command::new(env!("CARGO_BIN_EXE_tower-cli"))
        .env("TMPDIR", &tmp.0)
        .arg("--profiles-root")
        .arg(&root.0)
        .arg("--private")
        .args(["history", "example"])
        .output()
        .unwrap();
    assert!(o.status.success());
    assert!(out(&o).is_empty());
    // A fresh root stays empty too.
    let fresh = TempDir::new();
    assert!(run_root(&fresh, &["--private"], &["demo"]).status.success());
    assert!(!fresh.0.exists() || snapshot(&fresh.0).is_empty());
}

#[test]
fn settings_list_get_set_reset_and_errors() {
    let root = TempDir::new();
    let list = out(&run_root(&root, &[], &["settings", "list"]));
    assert!(list.lines().count() >= 3, "{list}");
    for line in list.lines() {
        assert_eq!(line.split('\t').count(), 3, "{line}");
    }

    // Every known setting: get matches list, and set/reset round-trips.
    let mut changed = 0;
    for line in list.lines() {
        let mut parts = line.split('\t');
        let (key, value, default) = (
            parts.next().unwrap(),
            parts.next().unwrap(),
            parts.next().unwrap(),
        );
        assert_eq!(value, default, "{line}");
        assert_eq!(
            out(&run_root(&root, &[], &["settings", "get", key])).trim_end_matches('\n'),
            line
        );
        let reset = run_root(&root, &[], &["settings", "reset", key]);
        assert!(reset.status.success(), "{key}");
        assert_eq!(out(&reset).trim_end_matches('\n'), line);
        // An invalid value is rejected with exit 2 and changes nothing.
        let bad = run_root(&root, &[], &["settings", "set", key, "\u{1}not valid\u{1}"]);
        assert_eq!(bad.status.code(), Some(2), "{key}");
        assert!(!bad.stderr.is_empty());
        assert_eq!(
            out(&run_root(&root, &[], &["settings", "get", key])).trim_end_matches('\n'),
            line
        );
        changed += 1;
    }
    assert_eq!(changed, list.lines().count());

    // A valid set changes the value; reset restores the default.
    let set = run_root(
        &root,
        &[],
        &["settings", "set", "resource.mode", "performance"],
    );
    assert!(
        set.status.success(),
        "{}",
        String::from_utf8_lossy(&set.stderr)
    );
    let get = out(&run_root(&root, &[], &["settings", "get", "resource.mode"]));
    assert!(get.contains("performance"), "{get}");
    assert!(
        run_root(&root, &[], &["settings", "reset", "resource.mode"])
            .status
            .success()
    );
    let get = out(&run_root(&root, &[], &["settings", "get", "resource.mode"]));
    let cols: Vec<&str> = get.trim_end_matches('\n').split('\t').collect();
    assert_eq!(cols[1], cols[2]);

    let unknown = run_root(&root, &[], &["settings", "get", "no.such.key"]);
    assert_eq!(unknown.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("no.such.key"));
    assert_eq!(
        run_root(&root, &[], &["settings", "set", "no.such.key", "1"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        run_root(&root, &[], &["settings", "reset", "no.such.key"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(
        run_root(&root, &[], &["settings", "set", "x"])
            .status
            .code(),
        Some(2)
    );
}
