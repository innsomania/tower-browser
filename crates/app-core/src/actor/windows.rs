//! The open windows: one tab strip ([`TabManager`]) per window.
//!
//! All strips allocate tab ids from one counter, so a tab id (and its view id)
//! names exactly one tab in the whole app. Requests that name a tab find its
//! strip here; requests that open something name a window.
//!
//! Three kinds of window: a normal one (saved in the session), a private one
//! (never saved, no history, no downloads, in-memory engine store) and a
//! protected one: the opt-in "protected room", opened from a link's context
//! menu. A protected window IS a private window (`private` is always set for
//! it, so every private rule applies) plus engine limits (no cookies, no
//! permissions, see `engine-cef`'s `windows` module). Its closed tabs are not
//! remembered at all and it never reopens any. The app has no password
//! manager and no extension system, so there is nothing to turn off there.

use core_tabs::{SessionSnapshot, Tab, TabError, TabId, TabManager, WindowId};
use engine_api::{EngineEvent, ViewId};

/// One window: a normal one is saved in the session, a private or protected
/// one never is.
pub(super) struct Window {
    pub(super) id: WindowId,
    /// Private, also true for a protected window.
    pub(super) private: bool,
    /// The protected room (implies `private`).
    pub(super) protected: bool,
    pub(super) tabs: TabManager,
}

/// All open windows in the order they were opened.
#[derive(Default)]
pub(super) struct Windows {
    list: Vec<Window>,
    next: u64,
    /// Only the source of the shared id counter (never holds tabs).
    ids: TabManager,
}

impl Windows {
    /// Opens a new, empty window and returns its id. A protected window is
    /// always private.
    pub(super) fn add(&mut self, private: bool, protected: bool) -> WindowId {
        let private = private || protected;
        let id = WindowId(self.next);
        self.next += 1;
        let tabs = self.ids.sibling(id);
        self.list.push(Window {
            id,
            private,
            protected,
            tabs,
        });
        id
    }

    pub(super) fn remove(&mut self, id: WindowId) -> Option<Window> {
        let at = self.list.iter().position(|w| w.id == id)?;
        Some(self.list.remove(at))
    }

    pub(super) fn all(&self) -> &[Window] {
        &self.list
    }

    pub(super) fn get(&self, id: WindowId) -> Option<&Window> {
        self.list.iter().find(|w| w.id == id)
    }

    pub(super) fn get_mut(&mut self, id: WindowId) -> Option<&mut Window> {
        self.list.iter_mut().find(|w| w.id == id)
    }

    /// The window a request without a window goes to: the first normal one,
    /// else the first.
    pub(super) fn default_window(&self) -> Option<WindowId> {
        self.list
            .iter()
            .find(|w| !w.private)
            .or_else(|| self.list.first())
            .map(|w| w.id)
    }

    pub(super) fn has_private(&self) -> bool {
        self.list.iter().any(|w| w.private)
    }

    pub(super) fn normal_count(&self) -> usize {
        self.list.iter().filter(|w| !w.private).count()
    }

    /// Every tab of every window, window by window in strip order.
    pub(super) fn tabs(&self) -> Vec<&Tab> {
        self.list.iter().flat_map(|w| w.tabs.tabs()).collect()
    }

    /// The window holding tab `id`.
    pub(super) fn window_of(&self, id: TabId) -> Option<&Window> {
        self.list.iter().find(|w| w.tabs.get(id).is_some())
    }

    pub(super) fn tab(&self, id: TabId) -> Option<&Tab> {
        self.window_of(id).and_then(|w| w.tabs.get(id))
    }

    /// The tab of `view`.
    pub(super) fn tab_of_view(&self, view: ViewId) -> Option<&Tab> {
        self.tab(TabId(view.0))
    }

    /// Whether `view` belongs to a private window.
    pub(super) fn is_private_view(&self, view: ViewId) -> bool {
        self.window_of(TabId(view.0)).is_some_and(|w| w.private)
    }

    /// Whether `view` belongs to a protected window (a protected window is
    /// private too). Sponsored tiles and the like must not run there.
    pub(super) fn is_protected_view(&self, view: ViewId) -> bool {
        self.window_of(TabId(view.0)).is_some_and(|w| w.protected)
    }

    /// The strip holding tab `id`.
    pub(super) fn strip_of(&mut self, id: TabId) -> Result<&mut TabManager, TabError> {
        self.list
            .iter_mut()
            .find(|w| w.tabs.get(id).is_some())
            .map(|w| &mut w.tabs)
            .ok_or(TabError::UnknownTab(id))
    }

    /// Whether `event` is the engine's error page of a failed load (see
    /// [`TabManager::is_error_page_event`]).
    pub(super) fn is_error_page_event(&self, event: &EngineEvent) -> bool {
        self.list.iter().any(|w| w.tabs.is_error_page_event(event))
    }

    /// Applies an engine event to the strip that owns its view.
    pub(super) fn apply_event(&mut self, event: &EngineEvent) {
        for w in &mut self.list {
            w.tabs.apply_event(event);
        }
    }

    /// The strips of the normal windows, in window order: what the session
    /// stores. A private window is never part of it.
    pub(super) fn snapshots(&self) -> Vec<SessionSnapshot> {
        self.list
            .iter()
            .filter(|w| !w.private)
            .map(|w| w.tabs.snapshot())
            .collect()
    }
}
