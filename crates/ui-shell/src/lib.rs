//! Browser shell UI: a plain-Rust view-model, the theme tokens (`theme`), the
//! Slint glue (`ui`) and the bridge to app-core (`bridge`, no Slint types).
//! The library contains no `unsafe`; the only `unsafe` is in the binary
//! (`main.rs` and `chrome_native.rs`): the native band, glass and window
//! buttons, the native page view, the native timer and the call that hands
//! the page view to the engine.

pub mod bridge;
pub mod find;
pub mod fullscreen;
pub mod groups;
pub mod launch;
pub mod launchpad;
pub mod newtab;
pub mod panels;
pub mod settings_logic;
pub mod settings_ui;
pub mod settings_worker;
pub mod sponsored;
pub mod suggest;
pub mod theme;
pub mod ui;
pub mod update_notice;
pub mod updater;
pub mod view_model;
pub mod wallpaper;

/// Height of the top band in logical pixels (`design/tokens.md` section 4);
/// must match `ui/shell.slint`. The native page view starts below it.
pub const CHROME_HEIGHT: f64 = 58.0;
