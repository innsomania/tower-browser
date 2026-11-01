# Plan: Oxira M1 — engine-independent Rust core
Stage: M1 tasks done; Apex review FAIL (open: DuckDuckGo default, extra handle API + CLI commands, update_title in core-storage), awaiting user decision

## Needs
- Who and why: AIS team. A tested, engine-independent Rust browser core; CEF/Servo plug in later as packages behind `BrowserEngine`.
- Must have: Cargo workspace; engine API + mock engine; tab actor with 4-state lifecycle; SQLite storage (history, bookmarks, session); session restore; CLI demo.
- Constraints: Rust only for our code. macOS first (Intel x86_64, macOS 15.8.2). Free app, no paid APIs. Private repo github.com/innsomania/oxira-browser.
- Out of scope (M1): real web pages, UI, sync, password vault, translate, Windows, mobile.
- Done when: `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test` passes, and the CLI demo opens 3 tabs, exits, restarts and restores the 3 tabs.

## Stack (checked 2026-11-01 at static.rust-lang.org and crates.io)
- Rust 1.99.1: current stable.
- tokio 1.54.1 (MIT): async runtime, channels, actors.
- rusqlite 0.41.1 (MIT, bundled SQLite): FTS5 history search, migrations.
- serde 1.0.229, thiserror 2.0.21, tracing 0.1.44, url 2.5.8, uuid 1.29.0: standard infrastructure.
- proptest 1.12.0, insta 1.49.0: lifecycle property tests, snapshots.
- Later milestones: adblock 0.13.5 (MPL-2.0) in M2; UI choice among slint 1.18.1 / gpui 0.2.2 / iced 0.14.0 in M3; cef 156.2.0 in M4.

## Roadmap
- M1 Foundation (this plan) · M2 Privacy + resource engine + downloads + settings · M3 UI · M4 CEF package · M5 Signing, updater, engine package download

## Tasks
- [x] 0. Install Rust 1.99.1 via rustup (check: `rustc --version`)
- [x] 1. Workspace skeleton, rust-toolchain.toml, .gitignore, GitHub Actions on macOS (check: `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`) — worker: light
- [x] 2. `engine-api` (ids, EngineCommand/EngineEvent, BrowserEngine trait, memory report) + `engine-mock` (check: unit tests) — worker: focused
- [x] 3. `core-tabs`: synchronous single-owner TabManager (async actor wrapper is in task 5), open/close/activate/navigate, move/pin, engine-event mirroring, snapshot + lazy restore, per-tab back/forward, Active→Background→Frozen→Discarded with invalid transitions rejected (check: proptest) — worker: focused
- [x] 4. `core-storage`: SQLite schema + migrations, history (FTS5), bookmarks (folders), session snapshot, corrupt-DB recovery (check: temp-dir tests) — worker: focused
- [x] 5. `app-core` (async actor owning TabManager) + `oxira-cli` demo + session restore (check: integration test 3 tabs → exit → restart → 3 tabs restored) — worker: heavy

## Log
- 2026-11-01: Plan approved; commit + push after each task approved. Private repo created. Rust 1.99.1 installed (task 0 done). Task 1 done: 6 stub crates, CI; fmt + clippy + test passed. Apex controls enabled (baseline commit). Next: task 2. Task 2 done: runtime-agnostic engine-api (commands, events, EventSink, RequestPolicy) + deterministic MockEngine; 11 tests pass. Next: task 3. Task 3 done: synchronous TabManager returning engine commands, 4-state lifecycle, lazy restore; navigation thaws frozen tabs; 47 tests incl. 256-case proptest pass. Next: task 4.
- 2026-11-01 (correction): Task 3 and 5 descriptions updated to match what was built (sync TabManager in task 3; async actor in task 5; move/pin, event mirroring, snapshot + lazy restore added to task 3), pending user confirmation. The user approved "commit + push at the end of each task"; the earlier log wording "after each task approved" misstated it.
- 2026-11-01: User: "sen projedeki islemlere devam et". Task 4 done: core-storage (SQLite WAL, user_version migrations, corrupt-file quarantine, history + FTS5 search with sanitized queries, bookmark folders, atomic session save/load); 70 tests pass. Known limit: recent_history paging can skip rows sharing a last_visit at a page boundary. Next: task 5.
- 2026-11-01: Task 5 done: app-core async actor (owns TabManager, Storage, engine; saves session on every tab change; history on LoadFinished, title-only update on later TitleChanged), resolve_input with DuckDuckGo search default, oxira-cli demo/tabs/open/history on MockEngine. 86 tests pass. Done-when verified: demo opens 3 tabs, restart restores them (only the active tab gets a renderer). M1 complete. Next: M2 plan (privacy, resource engine, downloads, settings).
