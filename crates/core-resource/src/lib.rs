//! Resource management policy for the browser: modes, memory pressure and a pure,
//! deterministic planner that decides which tabs to freeze or discard.
//!
//! The crate has no side effects: [`plan`] maps a [`Snapshot`] to a list of
//! [`Action`]s, and [`SystemMemorySource`] supplies the system memory figures.
//! The caller (app-core) applies the actions and must supply wall-clock times.

mod policy;
mod source;

pub use policy::{
    Action, ModeParams, ParseModeError, Pressure, ResourceMode, Snapshot, SystemMemory, TabState,
    plan,
};
pub use source::{FixedSource, SysinfoSource, SystemMemorySource};
