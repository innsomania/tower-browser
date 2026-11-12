# engine-cef

CEF (Chromium Embedded Framework 156) engine for Oxira. Real: starts CEF, creates one browser
per view inside a native parent view, navigates, reloads, stops, goes back and forward, reports load/URL/title events and back/forward availability (`NavigationStateChanged`), and turns popups into new tabs
(`NewViewRequested`; CEF's own popup is cancelled). A view whose browser cannot be created gets `LoadFailed`,
then `ViewClosed`. **Downloads:** page downloads and `StartDownload` (CEF `start_download`; any open view if none is given, else `DownloadFailed`) emit `DownloadRequested`; CEF writes nothing until `SetDownloadPath`, then streams exactly to that path (no rename). Progress, pause, resume, cancel (deletes the partial file), finish and failure (network errors are resumable) are reported as `Download*` events; ids are CEF's download ids. A pause sent before CEF's first update for a download is ignored. **Stub** (rejected as unsupported): freeze, unfreeze,
discard, memory report; request policy (ignored, not rejected).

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
