# Tower Browser

Tower Browser is a desktop web browser for macOS, written in Rust. Web content is rendered by Chromium through CEF (Chromium Embedded Framework), and the browser interface around it is built with Slint. An engine-independent core drives the engine, so the project can also run against a mock engine that loads no real pages.

## Features

- Tabs in multiple windows, with pinned tabs, reopening of closed tabs and session restore
- Memory management that freezes or discards background tabs
- Profiles and private windows
- History, bookmarks and address field suggestions
- Ad and tracker blocking from filter lists, cosmetic filtering, per-site privacy modes and tracking-parameter cleanup
- Dangerous-site warning based on a phishing-domain list
- Saved passwords, encrypted with AES-256-GCM, with the key kept in the macOS Keychain
- Downloads with pause, resume and cancel, and the macOS quarantine flag
- Import of bookmarks and history from Chrome, Edge, Brave, Arc, Vivaldi, Safari and Firefox, and of passwords from a CSV export
- Find in page, per-site zoom, printing and developer tools
- Signed in-app updates and a small installer. The update server address and trusted keys are still placeholders, so an update check does not succeed yet.

## Download

Get the latest build from the [Releases page](https://github.com/innsomania/tower-browser/releases/latest). It is a DMG setup file for Intel Macs (macOS 11 or later, x86_64). On Apple Silicon it needs Rosetta. That is untested.

1. Download the `.dmg` file and open it.
2. Drag Tower Browser to Applications.
3. Open Tower Browser from Applications.

The app is signed with an Apple Developer ID and notarized by Apple. macOS asks once whether you want to open an app from the internet. A zip file with the same app is still available as an alternative.

To check the download, run this in the folder with both files. It must print `OK`:

```sh
shasum -a 256 -c Tower-Browser-<version>-macos-x86_64.dmg.sha256
```

Some video services demand a browser that Apple or Google has verified. Netflix, Disney+ and Prime Video do not work in Tower Browser.

The release is built with a community CEF build that includes H.264 and AAC ([bottreas-cef](https://github.com/qinuoyun/bottreas-cef), CEF 156.0.31). A fresh clone downloads the official CEF instead. It has no H.264 or AAC, so an app you build yourself does not play those formats.

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png)](https://slint.dev)

## Requirements

- macOS (the CEF engine supports macOS only)
- Rust toolchain 1.99.1 with `rustfmt` and `clippy`, as pinned in `rust-toolchain.toml` (minimum Rust version 1.99, edition 2024)
- For the CEF build: CEF 156. No manual install is needed; the first build downloads it into `crates/engine-cef/cef-sdk/`. That first build is slow (download plus wrapper compile).

## Build and run

Build and test the workspace. These builds do not use CEF.

```sh
cargo build
cargo test --workspace
```

`crates/engine-cef` is outside the workspace and is checked from its own folder:

```sh
cd crates/engine-cef
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
```

Build the browser with the CEF engine, bundle it as `target/cef-app/Tower Browser.app` and launch it:

```sh
scripts/run-cef.sh
```

Options of the script:

```sh
scripts/run-cef.sh --release       # optimized build
scripts/run-cef.sh --build-only    # build and bundle without launching
scripts/run-cef.sh --private       # other options are passed to the app
```

When combining them, put `--release` and `--build-only` before the app options.

Package the built app for download. This does not build. Build first with `scripts/run-cef.sh --release --build-only`:

```sh
scripts/package-release.sh
```

It copies the app, adds the license files, signs it and writes a zip and a DMG, each with a `.sha256` file, to `target/release-package/`. By default the signature is ad hoc and nothing is notarized. For a signed and notarized package, set `TOWER_SIGN_IDENTITY` (a Developer ID certificate name) and `TOWER_NOTARY_PROFILE` (a `notarytool` keychain profile name):

```sh
TOWER_SIGN_IDENTITY="Developer ID Application: <name> (<team id>)" \
TOWER_NOTARY_PROFILE="<profile name>" \
scripts/package-release.sh
```

CEF is taken from `TOWER_CEF_DIR` if set (a folder that directly contains `Chromium Embedded Framework.framework`).

### Command-line demo

`tower-cli` is a headless demo that drives the core with the mock engine:

```sh
cargo run -p tower-cli -- demo
cargo run -p tower-cli -- tabs
cargo run -p tower-cli -- --private open example.com
cargo run -p tower-cli -- profiles list
cargo run -p tower-cli -- settings list
```

The profile options `--profile <dir>`, `--profile-name <name>`, `--private` and `--profiles-root <dir>` go before the command. `profiles` commands take no profile option.

## Project layout

| Crate (in `crates/`) | Contents |
| --- | --- |
| `app-core` | Async actor that owns the tab manager, storage and engine |
| `core-downloads` | Safe download file handling: names, paths, `.part` files, quarantine flag |
| `core-filters` | Download and on-disk cache of filter lists and the dangerous-site list |
| `core-import` | Readers for the bookmarks, history and password exports of other browsers |
| `core-passwords` | Password encryption, key storage and the origin rules for saving and filling |
| `core-privacy` | Request blocking, per-site privacy modes, tracking-parameter cleanup, block counters |
| `core-profiles` | Profile registry and throw-away private profiles |
| `core-resource` | Resource management policy: which tabs to freeze or discard |
| `core-storage` | SQLite storage for history, bookmarks and sessions |
| `core-tabs` | Tab model and lifecycle state machine |
| `core-update` | Signed update manifest, signature and hash checks, downloads |
| `engine-api` | Engine-independent contract between the core and a web engine |
| `engine-cef` | CEF implementation of the engine API (macOS, outside the workspace) |
| `engine-mock` | Deterministic fake engine for tests |
| `installer` | Downloads, verifies and installs the app and engine |
| `installer-app` | Small installer window |
| `tower-cli` | Headless demo on the mock engine |
| `ui-shell` | Browser window and interface; uses CEF when built with the `cef` feature |
| `ui-spike` | Spike: a Slint window with a native child view |
| `update-tool` | Developer release tool: keys, hashes, manifest signing and verification |

## Data location

Browser data is stored in `~/Library/Application Support/Tower Browser`. A data folder from a former name ("Tower", else "Oxira") is moved there on first launch; for "Oxira" data the profile database and password key move too (the old Keychain item is kept).

## License

Tower Browser's own source code is released under the [MIT License](LICENSE).

Third-party components keep their own licenses, including Slint (used under the Slint Royalty-free License 2.0) and CEF/Chromium.

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png)](https://slint.dev)
