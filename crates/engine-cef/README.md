# engine-cef

CEF (Chromium Embedded Framework 156) engine for Oxira. Real: starts CEF, creates one browser
per view inside a native parent view, navigates, reports load/URL/title events, and turns popups into new tabs
(`NewViewRequested`; CEF's own popup is cancelled). A view whose browser cannot be created gets `LoadFailed`,
then `ViewClosed`. **Stub** (rejected as unsupported): reload, stop, back, forward (task 37), freeze, unfreeze,
discard, memory report, downloads; request policy (ignored, not rejected).

- **Run it:** `scripts/run-cef.sh` from the repo root builds `ui-shell --features cef`, bundles `target/cef-app/Oxira.app`
  (framework + helper apps; icon from `resources/mac/Oxira.icns`) and launches it. Default builds never use CEF.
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
