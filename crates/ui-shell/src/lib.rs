//! Browser shell UI: a plain-Rust view-model, the Slint glue (`ui`) and the
//! bridge to app-core (`bridge`, no Slint types). The library contains no
//! `unsafe`; the only `unsafe` is in the binary (`main.rs`): the native page
//! view, the native timer and the call that hands the page view to the engine.

pub mod bridge;
pub mod launch;
pub mod ui;
pub mod view_model;

/// Height of tab strip plus toolbar in logical pixels; must match
/// `ui/shell.slint` (36 + 40). The native page view starts below it.
pub const CHROME_HEIGHT: f64 = 76.0;
