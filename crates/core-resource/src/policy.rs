//! Modes, pressure and the pure planner.

use core_tabs::{Lifecycle, Tab, TabId};
use engine_api::{MemoryReport, ProcessKind};
use std::collections::HashSet;
use std::fmt;
use std::str::FromStr;
use thiserror::Error;

const MIB: u64 = 1024 * 1024;

/// Concrete thresholds of a [`ResourceMode`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModeParams {
    /// Total engine memory budget in bytes, if any.
    pub budget_bytes: Option<u64>,
    /// Idle time after which a background tab is frozen, in milliseconds.
    pub freeze_after_ms: u64,
    /// Idle time after which a background or frozen tab is discarded, if any.
    pub discard_after_ms: Option<u64>,
    /// Time after its last use during which a tab is left alone, in milliseconds.
    pub grace_ms: u64,
}

/// How aggressively resources are reclaimed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResourceMode {
    /// No budget, freeze after 10 minutes, never discard by idle time.
    Performance,
    /// Budget 25% of system memory, freeze after 2 minutes, discard after 20 minutes.
    Balanced,
    /// Budget 12.5% of system memory (at least 512 MiB), freeze after 30 s, discard after 5 minutes.
    Aggressive,
    /// User supplied thresholds.
    Custom(ModeParams),
}

impl ResourceMode {
    /// Concrete thresholds for a system with `system_total` bytes of memory.
    #[must_use]
    pub fn params(&self, system_total: u64) -> ModeParams {
        match *self {
            Self::Performance => ModeParams {
                budget_bytes: None,
                freeze_after_ms: 10 * 60_000,
                discard_after_ms: None,
                grace_ms: 10_000,
            },
            Self::Balanced => ModeParams {
                budget_bytes: Some(system_total / 4),
                freeze_after_ms: 2 * 60_000,
                discard_after_ms: Some(20 * 60_000),
                grace_ms: 10_000,
            },
            Self::Aggressive => ModeParams {
                budget_bytes: Some((system_total / 8).max(512 * MIB)),
                freeze_after_ms: 30_000,
                discard_after_ms: Some(5 * 60_000),
                grace_ms: 10_000,
            },
            Self::Custom(p) => p,
        }
    }
}

/// Error parsing a [`ResourceMode`] from its settings string.
#[derive(Debug, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum ParseModeError {
    /// The string is not a known mode.
    #[error("unknown resource mode {0:?}")]
    Unknown(String),
    /// A field of a `custom:` mode is missing or not a valid number.
    #[error("invalid custom resource mode: {0}")]
    InvalidCustom(String),
}

impl fmt::Display for ResourceMode {
    /// Settings string: `performance`, `balanced`, `aggressive` or
    /// `custom:<budget_mb|none>:<freeze_s>:<discard_s|none>:<grace_s>`.
    /// Custom values are rounded down to whole MiB / seconds, so only values that are
    /// whole MiB and whole seconds round-trip exactly.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Performance => f.write_str("performance"),
            Self::Balanced => f.write_str("balanced"),
            Self::Aggressive => f.write_str("aggressive"),
            Self::Custom(p) => {
                f.write_str("custom:")?;
                match p.budget_bytes {
                    Some(b) => write!(f, "{}", b / MIB)?,
                    None => f.write_str("none")?,
                }
                write!(f, ":{}:", p.freeze_after_ms / 1000)?;
                match p.discard_after_ms {
                    Some(d) => write!(f, "{}", d / 1000)?,
                    None => f.write_str("none")?,
                }
                write!(f, ":{}", p.grace_ms / 1000)
            }
        }
    }
}

fn parse_scaled(field: &str, name: &str, scale: u64) -> Result<u64, ParseModeError> {
    let n: u64 = field
        .parse()
        .map_err(|_| ParseModeError::InvalidCustom(format!("{name} must be a number")))?;
    n.checked_mul(scale)
        .ok_or_else(|| ParseModeError::InvalidCustom(format!("{name} is too large")))
}

fn parse_optional(field: &str, name: &str, scale: u64) -> Result<Option<u64>, ParseModeError> {
    if field == "none" {
        Ok(None)
    } else {
        parse_scaled(field, name, scale).map(Some)
    }
}

impl FromStr for ResourceMode {
    type Err = ParseModeError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "performance" => return Ok(Self::Performance),
            "balanced" => return Ok(Self::Balanced),
            "aggressive" => return Ok(Self::Aggressive),
            _ => {}
        }
        let Some(rest) = s.strip_prefix("custom:") else {
            return Err(ParseModeError::Unknown(s.to_owned()));
        };
        let fields: Vec<&str> = rest.split(':').collect();
        let [budget, freeze, discard, grace] = fields.as_slice() else {
            return Err(ParseModeError::InvalidCustom(
                "expected 4 fields".to_owned(),
            ));
        };
        Ok(Self::Custom(ModeParams {
            budget_bytes: parse_optional(budget, "budget", MIB)?,
            freeze_after_ms: parse_scaled(freeze, "freeze", 1000)?,
            discard_after_ms: parse_optional(discard, "discard", 1000)?,
            grace_ms: parse_scaled(grace, "grace", 1000)?,
        }))
    }
}

/// Total and available system memory in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemMemory {
    /// Total physical memory.
    pub total: u64,
    /// Memory available to new allocations.
    pub available: u64,
}

/// How scarce system memory is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Pressure {
    /// At least 15% of memory is available.
    Normal,
    /// Less than 15% is available.
    High,
    /// Less than 5% is available.
    Critical,
}

impl SystemMemory {
    /// Pressure level: below 5% available is Critical, below 15% High, else Normal
    /// (also when `total` is 0).
    #[must_use]
    pub fn pressure(&self) -> Pressure {
        if self.total == 0 {
            return Pressure::Normal;
        }
        let avail = u128::from(self.available) * 100;
        let total = u128::from(self.total);
        if avail < total * 5 {
            Pressure::Critical
        } else if avail < total * 15 {
            Pressure::High
        } else {
            Pressure::Normal
        }
    }
}

/// What the planner needs to know about one tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TabState {
    /// Tab id.
    pub id: TabId,
    /// Current lifecycle.
    pub lifecycle: Lifecycle,
    /// Whether the tab is pinned.
    pub pinned: bool,
    /// Whether a load is in progress.
    pub loading: bool,
    /// Wall-clock time (ms) of the last use of the tab.
    pub last_active_ms: u64,
}

impl TabState {
    /// Build from a [`Tab`] and an explicit wall-clock `last_active_ms`.
    /// `Tab::last_active` is only a logical clock, so app-core must supply wall-clock times.
    #[must_use]
    pub fn from_tab(tab: &Tab, last_active_ms: u64) -> Self {
        Self {
            id: tab.id,
            lifecycle: tab.lifecycle,
            pinned: tab.pinned,
            loading: tab.loading,
            last_active_ms,
        }
    }
}

impl From<&Tab> for TabState {
    /// Uses the logical `Tab::last_active` as `last_active_ms`. This is only meaningful in
    /// tests; app-core must use [`TabState::from_tab`] with real wall-clock times.
    fn from(tab: &Tab) -> Self {
        Self::from_tab(tab, tab.last_active)
    }
}

/// Input of [`plan`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// Current wall-clock time in milliseconds (same clock as `last_active_ms`).
    pub now_ms: u64,
    /// Active resource mode.
    pub mode: ResourceMode,
    /// System memory.
    pub system: SystemMemory,
    /// All tabs.
    pub tabs: Vec<TabState>,
    /// Latest engine memory report, if any.
    pub memory: Option<MemoryReport>,
}

/// A lifecycle change the caller should apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Freeze the tab.
    Freeze(TabId),
    /// Discard the tab.
    Discard(TabId),
}

/// Estimated renderer bytes of one view: each renderer's bytes divided evenly among its
/// views (summed if several renderers list the view); unlisted views count 0.
fn view_bytes(report: &MemoryReport, tab: TabId) -> u64 {
    let view = tab.view();
    report
        .processes
        .iter()
        .filter(|p| p.kind == ProcessKind::Renderer && p.views.contains(&view))
        .fold(0u64, |acc, p| {
            acc.saturating_add(p.bytes / p.views.len() as u64)
        })
}

/// Decide which tabs to freeze or discard. Pure and deterministic.
///
/// Let `idle = now_ms - last_active_ms` (saturating), `params = mode.params(system.total)`
/// and the pressure come from [`SystemMemory::pressure`]. A tab is *eligible* when it is
/// not Active, `idle >= grace_ms` and it is not loading.
///
/// 1. The Active tab is never touched. Outside Critical pressure only eligible tabs are
///    touched (just-used and loading tabs are skipped).
/// 2. Idle freeze: eligible Background tabs with `idle >= freeze_after_ms` are frozen.
/// 3. Idle discard: eligible, unpinned Background or Frozen tabs with
///    `idle >= discard_after_ms` (when set) are discarded.
/// 4. Budget: when a memory report is present and a budget is set, and the report total
///    exceeds it, tabs are discarded (idle discards count first) until the projected total
///    is within budget. A view's bytes are its renderer's bytes divided by that renderer's
///    view count (unlisted views count 0); other processes are fixed overhead. Candidates
///    are eligible, unpinned Background or Frozen tabs, oldest `last_active_ms` first, ties
///    by [`TabId`]. Candidates estimated at 0 bytes are skipped because discarding them
///    frees nothing.
/// 5. High pressure: every eligible Background tab is also frozen regardless of idle time,
///    and rule 4 uses `min(budget, 75% of the current report total)` (75% alone when no
///    budget is set).
/// 6. Critical pressure: every non-Active, non-Discarded tab is discarded, pinned and
///    loading tabs included and the grace period ignored; nothing else is planned.
///
/// Output: at most one action per tab (a discard supersedes a freeze), no action that
/// leaves the state unchanged, all discards first (in the order chosen: idle discards by
/// `last_active_ms` then id, then budget discards), then freezes by [`TabId`].
#[must_use]
pub fn plan(snapshot: &Snapshot) -> Vec<Action> {
    let params = snapshot.mode.params(snapshot.system.total);
    let pressure = snapshot.system.pressure();
    let idle = |t: &TabState| snapshot.now_ms.saturating_sub(t.last_active_ms);
    let by_age =
        |a: &&TabState, b: &&TabState| (a.last_active_ms, a.id).cmp(&(b.last_active_ms, b.id));

    if pressure == Pressure::Critical {
        let mut tabs: Vec<&TabState> = snapshot
            .tabs
            .iter()
            .filter(|t| !matches!(t.lifecycle, Lifecycle::Active | Lifecycle::Discarded))
            .collect();
        tabs.sort_by(by_age);
        let mut seen = HashSet::new();
        return tabs
            .into_iter()
            .filter(|t| seen.insert(t.id))
            .map(|t| Action::Discard(t.id))
            .collect();
    }

    let eligible = |t: &&TabState| {
        t.lifecycle != Lifecycle::Active && !t.loading && idle(t) >= params.grace_ms
    };
    let discardable = |t: &&TabState| {
        matches!(t.lifecycle, Lifecycle::Background | Lifecycle::Frozen) && !t.pinned
    };

    let mut discards: Vec<TabId> = Vec::new();
    let mut chosen: HashSet<TabId> = HashSet::new();

    // Rule 3: idle discard.
    if let Some(after) = params.discard_after_ms {
        let mut v: Vec<&TabState> = snapshot
            .tabs
            .iter()
            .filter(eligible)
            .filter(discardable)
            .filter(|t| idle(t) >= after)
            .collect();
        v.sort_by(by_age);
        for t in v {
            if chosen.insert(t.id) {
                discards.push(t.id);
            }
        }
    }

    // Rules 4 and 5: budget.
    if let Some(report) = &snapshot.memory {
        let total = report.total_bytes();
        let mut budget = params.budget_bytes;
        if pressure == Pressure::High {
            let cap = u64::try_from(u128::from(total) * 3 / 4).unwrap_or(u64::MAX);
            budget = Some(budget.map_or(cap, |b| b.min(cap)));
        }
        if let Some(budget) = budget {
            let mut projected = total;
            for id in &discards {
                projected = projected.saturating_sub(view_bytes(report, *id));
            }
            if projected > budget {
                let mut v: Vec<&TabState> = snapshot
                    .tabs
                    .iter()
                    .filter(eligible)
                    .filter(discardable)
                    .filter(|t| !chosen.contains(&t.id))
                    .collect();
                v.sort_by(by_age);
                for t in v {
                    if projected <= budget {
                        break;
                    }
                    let bytes = view_bytes(report, t.id);
                    if bytes == 0 || !chosen.insert(t.id) {
                        continue;
                    }
                    projected = projected.saturating_sub(bytes);
                    discards.push(t.id);
                }
            }
        }
    }

    // Rules 2 and 5: freezes.
    let mut freezes: Vec<TabId> = snapshot
        .tabs
        .iter()
        .filter(eligible)
        .filter(|t| t.lifecycle == Lifecycle::Background)
        .filter(|t| pressure == Pressure::High || idle(t) >= params.freeze_after_ms)
        .map(|t| t.id)
        .filter(|id| !chosen.contains(id))
        .collect();
    freezes.sort();
    freezes.dedup();

    discards
        .into_iter()
        .map(Action::Discard)
        .chain(freezes.into_iter().map(Action::Freeze))
        .collect()
}

#[cfg(test)]
mod tests;
