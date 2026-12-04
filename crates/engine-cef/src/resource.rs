//! Resource management: per-view freeze/discard state and memory reports.
//!
//! The state machine and the report grouping are plain Rust (unit tested);
//! the CEF calls that use them live in `command_handler`.

use std::collections::{HashMap, HashSet};

use engine_api::{MemoryReport, ProcessKind, ProcessMemory, Url, ViewId};

/// What the engine remembers about one view besides its browser.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Slot {
    /// Last URL asked for (create/navigate); replaced by the committed URL at discard.
    pub url: Url,
    /// Whether the view is meant to be shown (last `SetVisible`).
    pub visible: bool,
    /// `was_hidden(1)` was sent by `Freeze` and not yet undone.
    pub frozen: bool,
    /// The browser was closed to free memory; the slot lives on.
    pub discarded: bool,
    /// A revive is creating a browser; its `ViewCreated` is not reported.
    pub reviving: bool,
}

/// All view slots plus the browsers that are closing because of a discard.
#[derive(Default)]
pub(crate) struct Slots {
    views: HashMap<ViewId, Slot>,
    /// CEF browser ids closing for a discard: their close is not a tab close.
    discarding: HashSet<i32>,
}

impl Slots {
    pub fn create(&mut self, view: ViewId, url: &Url, visible: bool) {
        self.views.insert(
            view,
            Slot {
                url: url.clone(),
                visible,
                frozen: false,
                discarded: false,
                reviving: false,
            },
        );
    }

    pub fn remove(&mut self, view: ViewId) {
        self.views.remove(&view);
    }

    #[cfg(test)]
    pub fn get(&self, view: ViewId) -> Option<&Slot> {
        self.views.get(&view)
    }

    #[cfg(test)]
    pub fn is_discarded(&self, view: ViewId) -> bool {
        self.get(view).is_some_and(|s| s.discarded)
    }

    pub fn set_url(&mut self, view: ViewId, url: &Url) {
        if let Some(s) = self.views.get_mut(&view) {
            s.url = url.clone();
        }
    }

    /// Records `SetVisible`; showing a view also ends a freeze (CEF's
    /// `was_hidden(0)` is sent with it). Returns false for unknown views.
    pub fn set_visible(&mut self, view: ViewId, visible: bool) -> bool {
        let Some(s) = self.views.get_mut(&view) else {
            return false;
        };
        s.visible = visible;
        if visible {
            s.frozen = false;
        }
        true
    }

    /// Marks the view frozen. True when CEF must be told (live, not frozen yet).
    /// A view that is meant to be shown is never frozen.
    pub fn freeze(&mut self, view: ViewId) -> bool {
        match self.views.get_mut(&view) {
            Some(s) if !s.discarded && !s.frozen && !s.visible => {
                s.frozen = true;
                true
            }
            _ => false,
        }
    }

    /// Ends a freeze. True when CEF must be told `was_hidden(0)`: the view
    /// was frozen and is meant to be visible. A hidden view stays hidden.
    pub fn unfreeze(&mut self, view: ViewId) -> bool {
        match self.views.get_mut(&view) {
            Some(s) if !s.discarded && s.frozen => {
                s.frozen = false;
                s.visible
            }
            _ => false,
        }
    }

    /// Marks the view discarded, remembering `url` (the committed URL) for
    /// the revive. False if it was already discarded or is unknown.
    pub fn discard(&mut self, view: ViewId, url: Option<Url>) -> bool {
        match self.views.get_mut(&view) {
            Some(s) if !s.discarded => {
                s.discarded = true;
                s.frozen = false;
                if let Some(url) = url {
                    s.url = url;
                }
                true
            }
            _ => false,
        }
    }

    /// Starts a revive: returns the slot to build the browser from, or
    /// `None` when the view is not discarded.
    pub fn begin_revive(&mut self, view: ViewId, url: Option<Url>) -> Option<Slot> {
        let s = self.views.get_mut(&view).filter(|s| s.discarded)?;
        if let Some(url) = url {
            s.url = url;
        }
        s.discarded = false;
        s.reviving = true;
        Some(s.clone())
    }

    /// True once if a revive is in progress (consumed by `on_after_created`).
    pub fn take_reviving(&mut self, view: ViewId) -> bool {
        self.views
            .get_mut(&view)
            .is_some_and(|s| std::mem::take(&mut s.reviving))
    }

    pub fn mark_discarding(&mut self, browser_id: i32) {
        self.discarding.insert(browser_id);
    }

    /// True once if this browser was closed for a discard.
    pub fn take_discarding(&mut self, browser_id: i32) -> bool {
        self.discarding.remove(&browser_id)
    }

    /// Browsers still closing for a discard (shutdown waits for them).
    pub fn closing_for_discard(&self) -> bool {
        !self.discarding.is_empty()
    }
}

/// Prints `what` to stderr when `TOWER_CEF_DEBUG` is set (resource
/// diagnostics for runs without a debugger; silent otherwise).
pub(crate) fn diag(what: impl FnOnce() -> String) {
    if std::env::var_os("TOWER_CEF_DEBUG").is_some() {
        eprintln!("tower-cef: {}", what());
    }
}

/// One CEF task (process) with its memory, as read from the task manager.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TaskRow {
    pub id: i64,
    pub kind: ProcessKind,
    /// Raw `TaskInfo.memory`; negative means unknown.
    pub memory: i64,
}

/// Maps a CEF task type to the engine's process kind: browser, renderer and
/// GPU map directly; everything else (utility, zygote, extension, ...) is `Utility`.
pub(crate) fn process_kind(task_type: cef::TaskType) -> ProcessKind {
    if task_type == cef::TaskType::BROWSER {
        ProcessKind::Browser
    } else if task_type == cef::TaskType::RENDERER {
        ProcessKind::Renderer
    } else if task_type == cef::TaskType::GPU {
        ProcessKind::Gpu
    } else {
        ProcessKind::Utility
    }
}

/// Builds the report: one entry per task in task-manager order. Unknown
/// (negative) memory counts as 0 so the task and its views stay listed.
/// `view_tasks` maps each live view to its task id; views whose task is not
/// in `tasks` (and discarded views, which are not passed) appear nowhere.
pub(crate) fn build_report(tasks: &[TaskRow], view_tasks: &[(ViewId, i64)]) -> MemoryReport {
    let processes = tasks
        .iter()
        .map(|t| {
            let mut views: Vec<ViewId> = view_tasks
                .iter()
                .filter(|(_, task)| *task == t.id)
                .map(|(v, _)| *v)
                .collect();
            views.sort_by_key(|v| v.0);
            ProcessMemory {
                kind: t.kind,
                bytes: u64::try_from(t.memory).unwrap_or(0),
                views,
            }
        })
        .collect();
    MemoryReport { processes }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    fn slots() -> (Slots, ViewId) {
        let mut s = Slots::default();
        let v = ViewId(1);
        s.create(v, &url("https://a.test/"), true);
        (s, v)
    }

    #[test]
    fn task_types_map_to_process_kinds() {
        assert_eq!(process_kind(cef::TaskType::BROWSER), ProcessKind::Browser);
        assert_eq!(process_kind(cef::TaskType::RENDERER), ProcessKind::Renderer);
        assert_eq!(process_kind(cef::TaskType::GPU), ProcessKind::Gpu);
        assert_eq!(process_kind(cef::TaskType::UTILITY), ProcessKind::Utility);
        assert_eq!(process_kind(cef::TaskType::ZYGOTE), ProcessKind::Utility);
        assert_eq!(process_kind(cef::TaskType::UNKNOWN), ProcessKind::Utility);
    }

    #[test]
    fn report_groups_views_by_task_and_clamps_unknown_memory() {
        let tasks = [
            TaskRow {
                id: 1,
                kind: ProcessKind::Browser,
                memory: 100,
            },
            TaskRow {
                id: 2,
                kind: ProcessKind::Renderer,
                memory: 50,
            },
            TaskRow {
                id: 3,
                kind: ProcessKind::Renderer,
                memory: -1,
            },
        ];
        let views = [
            (ViewId(5), 2),
            (ViewId(4), 2),
            (ViewId(6), 3),
            (ViewId(7), 99),
        ];
        let r = build_report(&tasks, &views);
        assert_eq!(r.processes.len(), 3);
        assert_eq!(r.processes[0].views, Vec::<ViewId>::new());
        assert_eq!(r.processes[1].views, vec![ViewId(4), ViewId(5)]);
        assert_eq!(r.processes[1].bytes, 50);
        assert_eq!(r.processes[2].bytes, 0);
        assert_eq!(r.processes[2].views, vec![ViewId(6)]);
        assert_eq!(r.total_bytes(), 150);
        assert!(r.processes.iter().all(|p| !p.views.contains(&ViewId(7))));
    }

    #[test]
    fn freeze_is_idempotent_and_unfreeze_respects_visibility() {
        let (mut s, v) = slots();
        // Only a hidden view can be frozen (see the visible guard test).
        s.set_visible(v, false);
        assert!(s.freeze(v));
        assert!(!s.freeze(v));
        // Frozen views are hidden, so unfreeze needs no `was_hidden(0)`.
        assert!(!s.unfreeze(v));
        assert!(!s.get(v).unwrap().frozen);
        assert!(!s.unfreeze(v));
        // A hidden view stays hidden after unfreeze.
        assert!(s.freeze(v));
        assert!(s.set_visible(v, false));
        assert!(!s.unfreeze(v));
        assert!(!s.get(v).unwrap().frozen);
        // Showing a frozen view ends the freeze.
        assert!(s.freeze(v));
        s.set_visible(v, true);
        assert!(!s.get(v).unwrap().frozen);
        assert!(!s.freeze(ViewId(9)));
    }

    #[test]
    fn a_visible_view_is_never_frozen() {
        let (mut s, v) = slots();
        assert!(s.get(v).unwrap().visible);
        assert!(!s.freeze(v));
        assert!(!s.get(v).unwrap().frozen);
        // Hidden: freeze works; shown again: the freeze ends and stays off.
        s.set_visible(v, false);
        assert!(s.freeze(v));
        s.set_visible(v, true);
        assert!(!s.freeze(v));
        assert!(!s.get(v).unwrap().frozen);
    }

    #[test]
    fn discard_keeps_the_slot_and_revive_uses_the_committed_url() {
        let (mut s, v) = slots();
        assert!(s.discard(v, Some(url("https://b.test/"))));
        assert!(!s.discard(v, None));
        assert!(s.is_discarded(v));
        // Freeze and unfreeze do nothing to a discarded view.
        assert!(!s.freeze(v));
        assert!(!s.unfreeze(v));
        // Visibility is still tracked while discarded.
        s.set_visible(v, false);
        let slot = s.begin_revive(v, Some(url("https://c.test/"))).unwrap();
        assert_eq!(slot.url, url("https://c.test/"));
        assert!(!slot.visible);
        assert!(!s.is_discarded(v));
        assert!(s.take_reviving(v));
        assert!(!s.take_reviving(v));
        assert!(s.begin_revive(v, None).is_none());
    }

    #[test]
    fn revive_without_committed_url_falls_back_to_last_requested() {
        let (mut s, v) = slots();
        assert!(s.discard(v, None));
        assert_eq!(s.begin_revive(v, None).unwrap().url, url("https://a.test/"));
    }

    #[test]
    fn discarding_browsers_are_tracked_until_closed() {
        let (mut s, _) = slots();
        assert!(!s.closing_for_discard());
        s.mark_discarding(7);
        assert!(s.closing_for_discard());
        assert!(s.take_discarding(7));
        assert!(!s.take_discarding(7));
        assert!(!s.closing_for_discard());
    }
}
