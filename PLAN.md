# Plan: Oxira M1 — engine-independent Rust core
Stage: M4 Coding (order: M4 38-42, then M7 Design, then M3 24-25, then M5, then M6)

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
- M1 Foundation (this plan) · M2 Privacy + resource engine + downloads + settings · M3 UI · M4 CEF package · M5 Signing, updater, engine package download · M6 Smoothness and history (last) · M7 Design (after M4, before M3 24-25)

## Tasks
- [x] 0. Install Rust 1.99.1 via rustup (check: `rustc --version`)
- [x] 1. Workspace skeleton, rust-toolchain.toml, .gitignore, GitHub Actions on macOS (check: `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`) — worker: light
- [x] 2. `engine-api` (ids, EngineCommand/EngineEvent, BrowserEngine trait, memory report) + `engine-mock` (check: unit tests) — worker: focused
- [x] 3. `core-tabs`: synchronous single-owner TabManager (async actor wrapper is in task 5), open/close/activate/navigate, move/pin, engine-event mirroring, snapshot + lazy restore, per-tab back/forward, Active→Background→Frozen→Discarded with invalid transitions rejected (check: proptest) — worker: focused
- [x] 4. `core-storage`: SQLite schema + migrations, history (FTS5), bookmarks (folders), session snapshot, corrupt-DB recovery (check: temp-dir tests) — worker: focused
- [x] 5. `app-core` (async actor owning TabManager) + `oxira-cli` demo + session restore (check: integration test 3 tabs → exit → restart → 3 tabs restored) — worker: heavy

## Feature: search engine choice (approved 2026-11-01, user: "Tum arama motorlari olsun", plan: "Evet"; default DuckDuckGo)
- [x] 6. Built-in engines (Google, Bing, DuckDuckGo, Brave Search, Startpage, Ecosia, Qwant, Yandex, Yahoo, Kagi) + custom `{}` template (check: per-engine URL tests) — worker: focused
- [x] 7. Settings table in core-storage (migration v2) persisting the chosen engine (check: save → reopen → choice kept) — worker: focused
- [x] 8. Handle API list/set/current engine; resolve_input uses it; CLI `search-engines`, `search-engine <id>` (check: choose Bing → restart → "rust" goes to Bing) — worker: focused

## M2a: aggressive resource engine (approved 2026-11-01, user: "evet")
Done when: mock engine, 20 tabs x 150 MB, 1 GB budget -> total drops under 1 GB within a few ticks; active tab stays live.
Stack: sysinfo 0.40.1 (MIT, checked 2026-11-01 at crates.io).
- [x] 9. `core-resource`: modes (Performance/Balanced/Aggressive/Custom), pressure levels, pure `plan(snapshot) -> actions` (check: proptests: active never touched, budget met when possible, pinned only discarded under critical pressure) — worker: focused
- [x] 10. System memory source trait + sysinfo implementation + fixed test source (check: unit tests) — worker: focused
- [x] 11. app-core: periodic tick, memory report, apply actions, mode in settings; CLI `resource-mode`, `memory`, `stress` (check: 20 tabs, 1 GB budget, total under budget) — worker: heavy

## M2b: privacy engine (approved 2026-11-01, user: "Evet")
Rule (user, 2026-11-01): no telemetry or data collection of any kind; counters stay on the device.
Done when: a mock page loading ad/tracker URLs gets them blocked and the counter rises; with the site set to Off the same requests pass.
Stack: adblock 0.13.5 (MPL-2.0), reqwest 0.13.5 (checked 2026-11-01 at crates.io). Filter lists (EasyList, EasyPrivacy) are downloaded at runtime, not bundled.
- [x] 12. `core-privacy`: adblock engine, per-site Strict/Balanced/Off, tracking-parameter cleanup, local counters (check: rule-based tests) — worker: focused
- [x] 13. Filter lists: download, cache on disk, daily update with ETag, offline fallback (check: local test server) — worker: focused
- [x] 14. app-core wiring: RequestPolicy on the engine, site modes in storage, counters per tab; CLI `privacy-mode`, `blocked`, `filters update` (check: end-to-end mock page) — worker: heavy

## M2c: downloads (approved 2026-11-01, user: "evet")
Done when: a mock page download lands in the downloads folder with a unique name and the macOS quarantine flag, shows progress, can pause/resume/cancel, and the list survives a restart.
Design: the engine (CEF later) transfers the bytes, so logins and cookies keep working; our code picks the path, names the file, keeps the list and sets the safety flag. Files stream to disk, never buffered in RAM.
Stack: xattr 1.7.0 (MIT OR Apache-2.0, checked 2026-11-01 at crates.io) for com.apple.quarantine.
- [x] 15. engine-api download contract (events: requested, progress, finished, failed; commands: set path, pause, resume, cancel) + MockEngine simulation (check: mock tests) — worker: focused
- [x] 16. `core-downloads`: safe file names, collision "name (1).ext", .part then rename, quarantine flag, download history table in storage (check: unit tests on temp dirs) — worker: focused
- [x] 17. app-core wiring: downloads folder setting, list survives restart (interrupted downloads can resume), CLI `downloads`, `download pause|resume|cancel` (check: end-to-end mock download) — worker: heavy

## M2d: settings and profiles (user: "devam durma", 2026-11-01; read as go-ahead for this plan)
Done when: two profiles keep separate history, settings and downloads folder; a private window writes nothing to disk; `settings` lists, sets and resets every known setting with validation.
Stack: no new dependencies. Profiles live under ~/Library/Application Support/Oxira/profiles/<id>.
- [x] 18. `core-profiles`: profile registry (create, list, rename, delete, default), safe names, private profile in a temp dir removed on exit (check: unit tests on temp dirs) — worker: focused
- [x] 19. Typed settings registry in app-core: every known key with default and validator; list/get/set/reset (check: unit tests) — worker: focused
- [x] 20. CLI: `profiles list|create|rename|delete|default`, `--profile-name`, `--private`, `settings list|get|set|reset` (check: end-to-end CLI tests) — worker: heavy

## M3: UI (user: "Evet", 2026-11-01)
Done when: the app opens a window; tabs open and close; typing an address navigates; back/forward work; quit and reopen restores tabs; idle memory measured and recorded here. Pages come from the mock engine until M4.
Stack (checked 2026-11-01 at crates.io): slint 1.18.1 (Slint Royalty-free 2.0 license: free app, needs a "Made with Slint" notice; rust 1.92+). Rejected: iced 0.14.0 (MIT, no release for 11 months), gpui 0.2.2 (Apache-2.0, pre-1.0, tied to Zed). If task 21 shows a native CEF view cannot be placed in a Slint window, switch to iced.
- [x] 21. Spike: Slint window, prove a native child view (future CEF page) can be placed in it, measure idle RAM (check: runs, measurement written here) — worker: heavy
- [x] 22. `ui-shell`: window, tab strip, address bar, back/forward/reload (check: builds, unit tests for view-model) — worker: heavy
- [x] 23. Wire UI to app-core: tabs, navigation, session restore (check: integration tests) — worker: heavy
- [ ] 24. Simple settings and downloads screens (check: unit tests) — worker: focused
- [ ] 25. Click-through check in the running app (check: ui worker report) — worker: ui

## Log
- 2026-11-01: Plan approved; commit + push after each task approved. Private repo created. Rust 1.99.1 installed (task 0 done). Task 1 done: 6 stub crates, CI; fmt + clippy + test passed. Apex controls enabled (baseline commit). Next: task 2. Task 2 done: runtime-agnostic engine-api (commands, events, EventSink, RequestPolicy) + deterministic MockEngine; 11 tests pass. Next: task 3. Task 3 done: synchronous TabManager returning engine commands, 4-state lifecycle, lazy restore; navigation thaws frozen tabs; 47 tests incl. 256-case proptest pass. Next: task 4.
- 2026-11-01 (correction): Task 3 and 5 descriptions updated to match what was built (sync TabManager in task 3; async actor in task 5; move/pin, event mirroring, snapshot + lazy restore added to task 3), pending user confirmation. The user approved "commit + push at the end of each task"; the earlier log wording "after each task approved" misstated it.
- 2026-11-01: User: "sen projedeki islemlere devam et". Task 4 done: core-storage (SQLite WAL, user_version migrations, corrupt-file quarantine, history + FTS5 search with sanitized queries, bookmark folders, atomic session save/load); 70 tests pass. Known limit: recent_history paging can skip rows sharing a last_visit at a page boundary. Next: task 5.
- 2026-11-01: Task 5 done: app-core async actor (owns TabManager, Storage, engine; saves session on every tab change; history on LoadFinished, title-only update on later TitleChanged), resolve_input with DuckDuckGo search default, oxira-cli demo/tabs/open/history on MockEngine. 86 tests pass. Done-when verified: demo opens 3 tabs, restart restores them (only the active tab gets a renderer). M1 complete. Next: M2 plan (privacy, resource engine, downloads, settings).
- 2026-11-01: User asked for every search engine to be selectable ("Tum arama motorlari olsun") and approved the 3-task plan ("Evet"); default stays DuckDuckGo. Next: tasks 6-8.
- 2026-11-01: Tasks 6-8 done: 10 built-in engines + validated custom template, settings table (migration v2, v1 data kept), engine choice persisted and used for address-bar search, CLI search-engines/search-engine. 99 tests pass; demo: choose Bing → restart → "rust lang" opens Bing. Engine URLs probed: 7 answer 200/redirect; Ecosia returns 403 to a scripted request (bot protection), format unchanged.
- 2026-11-01 (correction): engine URL probe result was 9 of 10 answering 200/redirect (Google, Bing, DuckDuckGo, Brave, Qwant 200; Startpage 303, Yandex 302, Yahoo 307, Kagi 302); Ecosia 403 to scripted requests. The earlier "7" was a miscount.
- 2026-11-01: User: "devam" to keeping the reviewed extras: Task 5 handle/CLI extras, core-storage update_title, search-engine custom CLI command, exit code 2, delete_setting, resolve_input_for + config template override. Next: M2 plan.
- 2026-11-01: User approved M2a plan ("evet"). Next: tasks 9-10.
- 2026-11-01: Tasks 9-10 done: core-resource pure policy (modes, pressure, idle freeze/discard, LRU budget discards, critical sweep) with 512-case proptests and the 20x150 MiB / 1 GiB scenario; SysinfoSource (sysinfo 0.40.1, feature "system") + FixedSource. 121 tests pass. Next: task 11.
- 2026-11-01 (correction): the tasks 9-10 entry said 121 tests; the real total then was 118.
- 2026-11-01: Task 11 done: actor runs resource ticks (timer or on demand), applies plan() actions, mode persisted under resource.mode; CLI resource-mode, memory, stress. 124 tests pass. Done-when verified: stress 20 1024 -> 3230 MiB before, 530 MiB after, active 1, frozen 5, discarded 15, ok. Known: stress restores the previous mode by saving it, so a profile that never set a mode now stores "balanced". M2a complete. Next: M2b privacy engine (awaiting user).
- 2026-11-01: User: no telemetry or data collection ("Zaten telemetri yada diger seyleri toplamayacagiz"); M2b plan approved ("Evet"). Next: task 12.
- 2026-11-01: Task 12 done: core-privacy (adblock 0.13.5 without single-thread so the engine is Send+Sync; per-site Strict/Balanced/Off with longest-suffix match; Strict uses adblock's public-suffix third-party check; clean_url; in-memory counters). Planner fix: empty query segments dropped so no bare '?'. 138 tests pass. Next: task 13 (filter list download/cache).
- 2026-11-01 (review note): the task 12 review flagged PrivacyEngine::serialize/deserialize as outside task 12's wording. Kept: task 13's disk cache stores the compiled engine (engine.bin) so the browser starts without re-parsing about 100k rules, which follows the aggressive-resource rule. Raised with the user.
- 2026-11-01 (correction): "Kept" in the line above means kept for now, until the user answers whether to keep or remove serialize/deserialize; the user has not decided yet.
- 2026-11-01: User approved keeping the compiled-engine disk cache (serialize/deserialize, engine.bin): "bu arada evet soruna cevap vereyim evet".
- 2026-11-01: User resource rule: disk may be used generously (even ~2 GB on SSD is fine), but RAM, GPU and CPU use must stay low ("ornegin ssd de 2 gb bile tuketebilir ama diger ram , gpu , cpu gibi gibi kaynaklari az tuketmesi gerekiyor"). Prefer disk caches over recomputing or holding data in memory.
- 2026-11-01: Task 13 done: core-filters (reqwest 0.13.5 with only the rustls feature; no cookies, no referer, no proxy detection, UA "Oxira-FilterUpdater"); <id>.txt + <id>.meta + engine.bin, atomic writes, 24 h skip, ETag/If-Modified-Since, 20 MiB cap while streaming, old copy kept on any failure, load_engine works offline. 153 tests pass. Next: task 14 (app-core wiring + CLI).
- 2026-11-01: Task 14 done: app-core sets PrivacyEngine as the engine's RequestPolicy (loaded from <profile>/filters off the actor thread), site modes in settings privacy.default / privacy.sites, per-tab counters reset on navigation and close, clean_url on open/navigate unless the site is Off, filter updates on a spawned task with live replace_filters; CLI privacy-mode, blocked, filters update (only command that uses the network; CLI never auto-updates). Done-when verified by app-core test: ads.example + tracker.example blocked on news.test, counter 2; news.test Off -> 0 blocked. Manual CLI run: utm_source removed, modes persist, bad mode exits 2. 162 tests pass. M2b complete. Next: M2c downloads (needs plan approval).
- 2026-11-01: User: disk use can be generous, RAM/CPU/GPU low (logged above). M2c downloads plan approved ("evet"). Next: task 15.
- 2026-11-01 (review note): the task 14 review flagged (a) clean_url applied to URLs the user opens/navigates, not named in task 14's wording; (b) small CLI extras privacy-mode <host> clear and filters update --force; (c) commit before approval (the per-task commit rule was approved by the user earlier, but that message is not in the hook's record). Asked the user about (a) and (b).
- 2026-11-01 (evidence): the per-task commit + push question ("Her görev sonunda commit + push yapayım mı?") is in this session's transcript 838b0a89-11df-453b-a2cf-fed0c8e68d3e.jsonl, answered "evet" as a mid-turn message that the hook does not record. Asked the user to reconfirm in a recorded message.
- 2026-11-01: User reconfirmed commit + push after each task, and (on the assistant's reading, after asking that one "evet" covers both questions) kept clean_url on open/navigate plus privacy-mode <host> clear and filters update --force: "Evet bitince push yap".
- 2026-11-01: User: one git branch per task ("her bir gorev icin ayri ayri brachler acabilrisin daha saglikli olur"). From task 15 on: branch task/<n>-<slug>, commit, push the branch, open a PR, CI must pass.
- 2026-11-01: Task 15 done on branch task/15-download-contract: engine-api DownloadId, 7 download events, 5 commands, capabilities.downloads; MockEngine streams chunks to the given path in append mode (pump_downloads / run_downloads_to_end), pause/resume/cancel, resumable failure. 172 tests pass. Next: task 16 (core-downloads).
- 2026-11-01: User: the assistant merges each task's PR after CI passes ("Sen ekleyeceksin"). The first merge (PR #1) was blocked by Claude Code's permission check; the user is asked to allow it. Task 16 starts on branch task/16-core-downloads from task/15-download-contract.
- 2026-11-01: User: keep task branches after merge, do not delete them ("Brach silmek pek onerilmez sanirim").
- 2026-11-01: Task 16 done on branch task/16-core-downloads: core-downloads (sanitize, is_dangerous, unique_paths with .part reservation, finalize via hard link so nothing is overwritten, quarantine 0081;<hex>;Oxira; with no source URL), storage v3 downloads table. 195 tests pass. Allow rule for gh pr merge blocked by Apex scope (.claude/ not in scope); asked the user. Next: task 17.
- 2026-11-01 (review note): the task 16 review flagged extras that the planner's own task spec asked for: is_dangerous (warn before opening installers/scripts), delete/clear download history, and helpers task 17 will use (default_downloads_dir, mark_unfinished_interrupted, the unused source_url parameter). Asked the user about is_dangerous and delete/clear.
- 2026-11-01: User: "devam". Task 17 starts on branch task/17-downloads-wiring from task/16-core-downloads. Open questions (merge permission, is_dangerous, delete/clear history) are still waiting for the user.
- 2026-11-01: User allowed changing .claude/settings.local.json ("evet, o dosyayı değiştir"); the Apex scope guard still blocks the assistant's write, so the user runs a one-line command to create it. Added it to .gitignore.
- 2026-11-01: Task 17 done on branch task/17-downloads-wiring: actor names files, reserves .part, records rows, throttles progress writes to 1/s, finalizes with quarantine; restart marks unfinished rows interrupted and resume restarts the download (byte-range resume comes with CEF in M4); CLI downloads, download start|pause|resume|cancel, downloads-dir. Done-when verified by app-core end-to-end test (file in folder, unique name, quarantine xattr, pause/resume/cancel, survives restart). Manual CLI: default dir ~/Downloads, relative dir exits 2. 207 tests pass. M2c complete.
- 2026-11-01 (review note): the task 17 review flagged two extras: CLI `download start <url>` (in the planner's spec; the mock engine cannot download real URLs) and the .gitignore line for .claude/settings.local.json (a personal local settings file, normally kept out of git). Asked the user.
- 2026-11-01: User: "evet devam". Kept the extras: is_dangerous, delete/clear download history, CLI download start, .gitignore line.
- 2026-11-01: PRs #1-#3 merged into main (CI green), branches kept. User: "devam durma"; M2d plan written and started on branch task/18-core-profiles.
- 2026-11-01: Reviews flagged that "devam durma" did not approve the M2d plan; asked the user. User approved: "Evet devam et". Task 18 done: core-profiles (registry, safe names, private profile temp dir 0700 removed on drop, stale cleanup). 218 tests pass. Next: task 19.
- 2026-11-01: Task 19 done: typed settings registry in app-core (privacy.default, privacy.sites, search.engine, resource.mode, downloads.dir; list/get/set/reset with UnknownSetting/InvalidSetting, live apply, storage formats unchanged; existing setters untouched). 228 tests pass. Next: task 20.
- 2026-11-01: Task 20 done: CLI profiles list|create|rename|delete|default, --profile-name, --private (temp dir, profiles root untouched, stale cleanup), --profiles-root for tests, settings list|get|set|reset (exit 2 on unknown/invalid). Default run now uses the registry default profile; old data at ~/Library/Application Support/Oxira is not migrated (no released users). Done-when proven by end-to-end tests. 234 tests pass. M2d complete.
- 2026-11-01 (review note): task 20 review flagged --profiles-root (test-only root override, not in the plan) and not migrating old data at ~/Library/Application Support/Oxira. User: "kalsin knka suanlik" — both kept for now.

- 2026-11-01: M3 plan approved by the user ("Evet"). Task 21 starts on branch task/21-ui-spike. Note: one crates.io version query sent the user email in the User-Agent by mistake; told the user, not repeated.
- 2026-11-01: Task 21 done: crates/ui-spike. A native NSView child sits in the Slint 1.18.1 window (winit backend, raw-window-handle-06; in-process check: 900x552 child under the 48 px bar; colour not yet confirmed by eye, task 25 checks it). Stays on Slint. Idle RSS after 5 s, release build, 3 runs: default renderer 61-63 MiB, software renderer 78-85 MiB, so keep the default. New deps: objc2 0.6.5, objc2-foundation 0.3.2, objc2-app-kit 0.3.2 (macOS only), raw-window-handle 0.6.2; unsafe allowed only in ui-spike. 234 tests pass. Next: task 22.
- 2026-11-01: Task 22 done: crates/ui-shell (plain-Rust view-model with Command/Update, Slint tab strip, address bar, back/forward/reload, Cmd+T/W/L, "Made with Slint" notice, native page view in the binary only; closing the last tab opens a blank one). New build dep slint-build 1.18.1. Smoke run: window up, 2 tabs, exit 0. Buttons and shortcuts not yet clicked by hand (task 25). 252 tests pass. Next: task 23.
- 2026-11-01: Task 23 done: ui-shell bridge (Command -> BrowserHandle, tab watch -> Update, no polling), launch options like the CLI, app-core watch_tabs + can_go_back/forward. Fixed by the planner after the user tried the app: page view covered the chrome (flipped content view) and the core stopped right after start (bridge.shutdown called at once; now bridge.wait until the window quits), regression test added. User screenshot: typed google.com -> tab "Mock: google.com", back enabled. Pages stay empty until CEF in M4. 261 tests pass. Next: task 24.
- 2026-11-01: User paused work ("Suan degil projenin guncel durumu githuba pushla daha sonra devam edecegiz"). Open proposal, not yet approved: hold tasks 24-25 and start M4 (CEF) first, because the browser still cannot open real pages. Next session: ask the user to approve or reject that order, then plan M4.

- 2026-11-06: Claude took over from Nemotron. User approved M4 before tasks 24-25, in four steps: isolate engine-cef, CEF foundation, first real page (34-36), navigation (37). Step 1 done: engine-cef excluded from the workspace because it failed clippy, fmt and its test run; empty cef.tar.bz2 removed. fmt and clippy clean, 261 tests pass. Creative Assets left untracked pending a user decision. Next: CEF foundation.
- 2026-11-07: Step 2 done: cef crate downloads and links CEF into crates/engine-cef/cef-sdk (ignored); build.rs, reqwest and tar removed with user approval; framework load test added. engine-cef: fmt and clippy clean, 2 tests pass. Workspace: 261 pass. CI does not cover engine-cef yet. User: the shipped product is a small installer that downloads everything from a server, so do not hardcode the CEF location. Next: first real page (34-36).
- 2026-11-11: Step 3 (34-36) done: real CEF pages in the window; popups open as new tabs; CEF shuts down on every exit path; failed views are forgotten; macOS app now implements CEF's app protocol (fixed the isHandlingSendEvent crash); app icon from the user's logo. engine-cef 5+1 and ui-shell 21+6 tests pass, fmt/clippy/doc clean, 30 s CEF run quits cleanly. YouTube Music re-tested on a throwaway profile: the page draws and plays in a full-screen capture; a single-window capture (screencapture -l) shows the page area black, so black there is not proof of a bug. No crash in the log. Next: task 37 (navigation).
- 2026-11-11 (later): 37a-37c done and checked (navigation, scheduled pump, tab close; idle CPU ~0.5%, quit 0.1 s); installed to /Applications. User reports stutter everywhere and YouTube video stutters; split 37d-37f approved ("basla"). Next: 37d measurement.
- 2026-11-12: 37d measurement partial (idle only; worker's synthetic input misfired, screenshots deleted, /.apex/tasks/ git-ignored). User moved 37d-37f to new phase M6 at the end (M5 name already used by the roadmap). Next: task 38.
- 2026-11-12: Task 38 code done: engine-cef download handler (request, path hand-off, progress, pause, resume, cancel, finish, failure), `downloads` capability on; old uncompiled draft replaced. Checked by planner: engine-cef fmt/clippy/13 tests/doc, workspace fmt, ui-shell clippy with and without cef, workspace tests all pass. In-app (throwaway profile): a 1 MB page download finished, file size right, row `completed`, no .part left. Pause/resume/cancel covered by unit tests only, not a live run. Next: task 39.
- 2026-11-15: Task 39 code done: engine-cef freeze (`was_hidden(1)`), unfreeze (respects `SetVisible`), discard (browser closed silently, view kept, revived by `Navigate`/`Reload`), memory report from the CEF task manager; capabilities `freeze`, `discard`, `memory_report` on; two old uncompiled stubs deleted. Live (throwaway profile): real per-process bytes, views grouped; discarded view left the report and revived on reload; `ViewClosed` only on close. Freeze did not lower renderer memory (CEF limit, documented). Found: cef 156 `task_info` wrapper returns zeros (raw call used).
- 2026-11-15: User opened a separate design phase ("ayri bir tasarim fazi ac"): M7 Design (D1-D4) added. Placement (after M4, before M3 24-25) is the planner's proposal; the user has not confirmed it yet.
- 2026-11-15: User approved ("bu duzende ileryelim"): M7 Design runs after M4 and before M3 24-25; task 39 closed with its 20-tab memory check moved to task 42. Task 39 checked by planner: engine-cef fmt/clippy/20 tests/doc, workspace fmt, ui-shell clippy (cef), 261 workspace tests pass. Next: task 40.
- 2026-11-15: task 40 done: CEF `request_handler` runs `RequestPolicy::decide` once per subresource (cancel + `ResourceBlocked`), `request_interception` is on; real run on theverge.com blocked 13 requests (ads/trackers), page rendered, SIGTERM exit under 1 s.
- 2026-11-15: task 41 done: with real CEF only the active restored tab creates a view and loads (3 tabs back in order, same active, saved titles shown); `LoadFinished` stored the real page title in history; SIGTERM exit under 1 s. No code defect found; added `OXIRA_CEF_DEBUG` trace of view creation and load/title events. 37f ticked with it.
- 2026-11-15: Task 41 checked by planner (fmt, clippy, engine-cef 26 tests, 261 workspace tests) and live with the user's clicks: background restored tabs create their view and load only when clicked; SIGTERM exit in 1 s. Next: task 42.
- 2026-11-15: Task 42 smoke run (user did address, back/forward, download; 20-tab wake via new `--wake-tabs` ui-shell test option, task 42a, checked: fmt, clippy with and without cef, ui-shell 22+6 and workspace tests pass). Results in task 42 line. Not ticked: page view width bug on a large window, downloads panel waits for task 24.
- 2026-11-15: Task 42b done: page view width bug fixed in engine-cef (current container size at create, autoresizing + was_resized). Checked by planner: engine-cef fmt/clippy/26 tests, ui-shell clippy (cef), 262 workspace tests; same large-window profile now fills the width. Task 42 closed, M4 done. Next: M7 Design (D1).
- 2026-11-15: Task 42c done (user report "reklam cikiyor"): the app now updates filter lists in the background at start (`--smoke` stays offline). Checked by planner: fmt, ui-shell clippy (cef), workspace tests, CEF build; fresh profile got lists in 4 s, second run blocked 28 CNN ad/tracker requests. Next: M7 Design (D1).

## M4: Real CEF Integration (34-37 approved 2026-11-06; 38-42 proposed)
- [x] 34. Real CEF browser creation: `CreateView` → `CefBrowserHost::CreateBrowserSync()` with native window handle (NSView*); wire `LifeSpanHandler::on_after_created` to store `Arc<Browser>` in ViewMap; `LifeSpanHandler::on_before_popup` for popups.
- [x] 35. UI thread message loop: integrate `cef_do_message_loop_work()` at ~60 FPS; external message pump.
- [x] 36. Native window handle: pass `NSView*` from ui-shell to engine-cef via `EngineCommand::CreateView`.
- [x] 37. Navigation & history on real CEF (history part moved to M6 37f): `Navigate/GoBack/GoForward/Reload/Stop` → CEF frame APIs; `LoadHandler` emits `LoadStarted/LoadFinished/LoadError`; history recorded on `LoadFinished`.
  - [x] 37a. Back/forward/reload/stop on CEF (check: engine-cef + ui-shell checks) — worker: heavy
  - [x] 37b. Scheduled message pump, release build (check: idle CPU under 1%, quit under 10 s) — worker: heavy
  - [x] 37c. Closing a tab keeps the app open (check: in-app) — worker: heavy
  - 37d-37f moved to phase M6 at the end of the plan (user, 2026-11-12).
- [x] 38. Downloads with real CEF: `DownloadHandler` streams to `.part`; pause/resume/cancel via `CefDownloadItem`; byte-range resume; quarantine flag; progress updates. Not done: byte-range resume after an app restart (a half-finished download still restarts from the beginning, see `app-core/src/actor/downloads.rs`); same-session resume works through CEF. Live pause/resume/cancel not yet tried in the app.
- [x] 39. Resource management with real CEF: `RenderProcessHandler` reports actual process memory; `core-resource` plan() freezes via `WasHidden(1)` / unfreezes via `WasHidden(0)`; discard via `CloseBrowser(true)`. Not done: no live run through the app's own planner or the CLI (the CLI drives a mock engine and restored background tabs start discarded, so no live background tab existed without input); freeze, discard and revive were run live through a temporary engine-side script (since removed). `RenderProcessHandler` was not needed: memory comes from the browser-process task manager. The 20-tab memory-budget check moved to task 42 (user, 2026-11-15: "bu duzende ileryelim").
- [x] 40. Privacy on real requests: `RequestHandler::OnBeforeResourceLoad` calls `PrivacyEngine::decide()`; blocked requests emit `ResourceBlocked`; counters update. Not done: the app's own counter was not read in the UI (no input allowed); evidence is the `OXIRA_CEF_DEBUG` stderr log (13 blocked in the run). Block/allow of iframes and non-script types only covered by unit tests.
- [x] 41. Session restore with real pages: restore creates CEF browsers; lazy load (only active tab loads); `LoadFinished` records history. Already worked, no app-core change needed: only the active restored tab creates a CEF view, history gets the real title. Background tabs load on click: checked live by the user on 2026-11-15 (rust-lang.org and example.com each created their view on click, loaded and got the real title). Note: the `oxira-cli` mock engine rewrites history titles on every run, so history was read with sqlite3.
- [x] 42. Smoke test: `cargo run --release` opens window; type `https://github.com` → page loads; back/forward works; open 20 tabs → memory under budget; download a file → appears in panel with progress; quit → restart restores tabs. Run 2026-11-15 (throwaway profile): window, typed address, back/forward, download (10 MB, completed, quarantine flag), restart restores 21 tabs with the same active tab all pass; 20+ tabs woken with the new test option `--wake-tabs` peaked at 4226 MiB RSS (budget 4096 MiB) and the planner discarded tabs down to ~2.4 GiB within 15 s. Open: no downloads panel yet (task 24); found bug: on a large window the page view does not fill the window width (empty strip on the right). Fixed in 42b (views created at the container's current size and follow resizes; rechecked on the same large window, page fills the width). Downloads panel moved to task 24 (user, 2026-11-15: "Evet").


## M6: Smoothness and history (remaining 37 work, moved to the end by the user on 2026-11-12: "geriye kalan 37 leri ayri bir faz ac ve en sona yerlestir")
- [ ] 37d. Measure stutter: GPU status, YouTube dropped frames, main-thread load (check: ui report with numbers) — worker: ui
- [ ] 37e. Fix the measured cause of stutter (check: video plays without dropped-frame bursts, scroll smooth) — worker: heavy
- [x] 37f. Record history on LoadFinished (check: unit test + in-app) — worker: focused (done in task 41)

## M7: Design (opened by the user on 2026-11-15: "ayri bir tasarim fazi ac"; placement after M4 and before M3 24-25 approved by the user on 2026-11-15: "bu duzende ileryelim"; tasks below are a proposal, plan approval needed when we reach it)
Done when: the window, tab strip, address bar and the planned settings and downloads screens follow one approved look built from the logo in `Creative Assets/`, in light and dark mode.
- [ ] D1. Design brief: ask the user about style, colors and references; propose 2-3 directions from the logo (check: user picks one) — planner
- [ ] D2. Design tokens and mockups for window, tabs, address bar, settings, downloads (check: user approves mockups) — worker: ui
- [ ] D3. Apply the look to `ui-shell` (check: builds, view-model tests pass) — worker: heavy
- [ ] D4. Visual check in the running app, light and dark (check: ui worker report with window-only screenshots) — worker: ui

## Notes
- The cef crate 156.2.0 uses a macro-based API (`wrap_load_handler!`, `wrap_life_span_handler!`, `wrap_client!`, etc.) for handler implementations. Task 34 requires rewriting handlers using these macros.
- crates/engine-cef is a stub excluded from the workspace. On 2026-11-06 it failed clippy and fmt and its test binary could not load the CEF framework. The workspace without it passes 261 tests. The app bundle and DMG in target/release were not tested by Claude.
- Real CEF integration blocked on macro-based handler rewrite (Task 34).
