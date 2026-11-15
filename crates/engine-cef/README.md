# engine-cef

CEF (Chromium Embedded Framework 156) engine for Oxira. Real: starts CEF, creates one browser
per view inside a native parent view, navigates, reloads, stops, goes back and forward, reports load/URL/title events and back/forward availability (`NavigationStateChanged`), and turns popups into new tabs
(`NewViewRequested`; CEF's own popup is cancelled). A view whose browser cannot be created gets `LoadFailed`,
then `ViewClosed`. **Downloads:** page downloads and `StartDownload` (CEF `start_download`; any open view if none is given, else `DownloadFailed`) emit `DownloadRequested`; CEF writes nothing until `SetDownloadPath`, then streams exactly to that path (no rename). Progress, pause, resume, cancel (deletes the partial file), finish and failure (network errors are resumable) are reported as `Download*` events; ids are CEF's download ids. A pause sent before CEF's first update for a download is ignored. **Resource management** (capabilities `freeze`, `discard`, `memory_report`): see below. **Request policy** (capability `request_interception`): see below.

- **Freeze / unfreeze:** `Freeze` calls the browser host's `was_hidden(1)`; `Unfreeze` calls `was_hidden(0)` only if the view is meant to be visible (last `SetVisible`), so a hidden tab stays hidden. Freezing twice is harmless. Honest limit: CEF has no real "freeze". `was_hidden(1)` tells Chromium the page is not visible, so it stops painting and throttles timers and rendering; the page and its renderer memory stay. In the live run the renderer's resident memory did not drop after `Freeze` (about 30.8 MB before and after). Only `Discard` frees renderer memory.
- **Discard / revive:** `Discard` closes the view's browser (`close_browser(1)`) but keeps the `ViewId` known; no `ViewClosed` is sent for it (the browser id is remembered, so `on_before_close` stays silent). A later `Navigate` (new URL) or `Reload` (last committed URL, else the last requested one) creates a new browser in the same native parent, hidden or shown as `SetVisible` last said, and does not send `ViewCreated` again. The shared renderer process is never killed; it exits by itself when its last browser closes. Discarding twice is harmless; `CloseView` on a discarded view sends `ViewClosed`. `Freeze`/`Unfreeze` on a discarded view do nothing.
- **Memory report:** `RequestMemoryReport` runs on the UI thread and answers `MemoryReport` from CEF's task manager: one `ProcessMemory` per task, `kind` Browser/Renderer/Gpu, everything else Utility, `bytes` = the task's memory footprint, `views` = the live views whose browser maps to that task (`task_id_for_browser_id`). Negative (unknown) memory is reported as 0 so the task and its views stay listed. Discarded views appear in no process. Notes: (1) the task manager only refreshes memory while an instance is alive, so one is kept on the UI thread from the first command until shutdown; (2) `cef` 156's `ImplTaskManager::task_info` copies its argument and never returns the result, so `read_task` calls the C function directly; (3) CEF can list more than one task for the same renderer process (seen: a `Utility` task with exactly the renderer's bytes), which `total_bytes()` counts twice; CEF gives no process id to merge them.
- **Request policy:** `set_request_policy(Some(p))` installs `p` (`None` clears it; default allows all; callable from any thread). Each view's client returns a `RequestHandler` whose `ResourceRequestHandler::on_before_resource_load` clones the policy out of its lock and calls `decide` exactly once per subresource, on CEF's IO thread. `Block` returns `CANCEL` and emits one `ResourceBlocked { view, url }`; `Allow` emits nothing. Main-frame navigations are never checked; iframes are checked as `Document`. Non-http(s) URLs (`data:`, `blob:`, `chrome:`, `devtools:`) are allowed unchecked. `first_party` is the main frame's current URL. Types: script, stylesheet, image (and favicon), font, media, XHR (fetch also arrives as XHR), sub frame; others are `Other`. Counters live in the policy itself. The view comes from the client (one client per view), so a revived browser keeps its `ViewId`.
- **Debug output:** set `OXIRA_CEF_DEBUG=1` to print each report, freeze, discard, revive and blocked request to stderr.

- **Closing:** closing a tab closes only its browser (`do_close` detaches the view; the Oxira window stays open).
- **Run it:** `scripts/run-cef.sh` from the repo root builds `ui-shell --features cef`, bundles `target/cef-app/Oxira.app`
  (framework + helper apps; icon from `resources/mac/Oxira.icns`) and launches it. Default builds never use CEF.
- **Message pump:** CEF asks for work through `on_schedule_message_pump_work` (`src/message_pump.rs`); the main queue runs `do_message_loop_work` after the delay (never re-entrant, never after shutdown starts). The 33 ms UI timer is only the fallback and runs queued commands.
- **Optimized app:** `scripts/run-cef.sh --release` (optionally with `--build-only`) builds and bundles from `target/release`.
- **Where CEF is found at run time:** one place, `src/location.rs`: `OXIRA_CEF_DIR` if set, else the bundle's
  `Contents/Frameworks`.

- **Obtaining CEF:** the `cef-dll-sys` build step downloads the pinned CEF 156 distribution
  on the first build. No manual install. macOS only for now.
- **Where it lands:** `crates/engine-cef/cef-sdk/` (set by `CEF_PATH` in `.cargo/config.toml`,
  git-ignored). The first build is slow (download plus wrapper compile).
- **Test:** run `cargo test` inside `crates/engine-cef` (this crate is outside the workspace).
  `tests/framework_load.rs` loads the real framework and reads its API version and hash; it fails
  if the framework is missing.
- **Checks:** `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`.
