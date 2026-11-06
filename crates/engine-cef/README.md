# engine-cef

CEF (Chromium Embedded Framework 156) engine for Oxira. **Stub**: the framework is
linked and can be loaded, but no browser, message loop or navigation exists yet.

- **Obtaining CEF:** the `cef-dll-sys` build step downloads the pinned CEF 156 distribution
  on the first build. No manual install. macOS only for now.
- **Where it lands:** `crates/engine-cef/cef-sdk/` (set by `CEF_PATH` in `.cargo/config.toml`,
  git-ignored). The first build is slow (download plus wrapper compile).
- **Test:** run `cargo test` inside `crates/engine-cef` (this crate is outside the workspace).
  `tests/framework_load.rs` loads the real framework and reads its API version and hash; it fails
  if the framework is missing.
- **Checks:** `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`.
