//! Browser shell UI (task 22): a plain-Rust view-model plus the Slint glue.
//! No app-core wiring here; task 23 maps [`view_model::Command`] to app-core
//! calls and feeds [`view_model::Update`] back in. The library contains no
//! `unsafe`; the only `unsafe` is in the binary's native page view.

pub mod ui;
pub mod view_model;

/// Height of tab strip plus toolbar in logical pixels; must match
/// `ui/shell.slint` (36 + 40). The native page view starts below it.
pub const CHROME_HEIGHT: f64 = 76.0;
