//! Per-window state: the native view a window's pages go into and, for a
//! private window, its own in-memory request context.
//!
//! A protected window (the opt-in "protected room") is a private window with
//! the `protected` flag: same in-memory store, plus the limits in
//! `protection`: no cookie is sent or saved on any request, and no permission
//! (camera, microphone, location, notifications) is granted. Not blocked: the
//! page's own `document.cookie` and web storage (CEF cannot set a default
//! content setting in an incognito context); they stay in memory, are never
//! sent (see above) and vanish with the window.
//!
//! A private window's pages are created with a `RequestContext` made from
//! settings with an EMPTY `cache_path`: CEF then keeps cookies, cache and
//! storage in memory only and writes nothing profile-specific to disk. The
//! context is dropped when the window closes. If the context cannot be
//! created, nothing is created in that window: falling back to the shared
//! context would put a private page's data in the profile.

use std::collections::{HashMap, HashSet};

use cef::{CefString, RequestContext, RequestContextSettings, request_context_create_context};
use engine_api::WindowId;

use crate::PageParent;

/// What the engine keeps for one window.
#[derive(Default)]
pub(crate) struct WindowState {
    /// Where the window's pages go; set by the app once the window exists.
    pub(crate) parent: Option<PageParent>,
    /// Whether the window is private (`OpenWindow`). True for a protected one.
    pub(crate) private: bool,
    /// Whether the window is a protected room (`OpenWindow`).
    pub(crate) protected: bool,
    /// The in-memory store of a private window; `None` for a normal window,
    /// and for a private one whose store could not be created.
    pub(crate) context: Option<RequestContext>,
}

/// What to do with a queued command.
pub(crate) enum Route {
    /// Run it now, with this page parent.
    Run(PageParent),
    /// The window has no native parent yet: keep it queued.
    Wait,
    /// The window is gone: drop it.
    Drop,
}

/// All windows the engine knows.
#[derive(Default)]
pub(crate) struct Registry {
    windows: HashMap<WindowId, WindowState>,
    closed: HashSet<WindowId>,
}

/// Creates the in-memory request context of a private window (UI thread).
fn private_context() -> Option<RequestContext> {
    // An empty `cache_path` means in-memory ("incognito") storage.
    let settings = RequestContextSettings {
        cache_path: CefString::default(),
        ..RequestContextSettings::default()
    };
    request_context_create_context(Some(&settings), None)
}

impl Registry {
    /// Gives the window its native parent. Ignored for a window that is gone.
    pub(crate) fn set_parent(&mut self, window: WindowId, parent: PageParent) {
        if !self.closed.contains(&window) {
            self.windows.entry(window).or_default().parent = Some(parent);
        }
    }

    /// `OpenWindow`: remembers the window and, if private, creates its store.
    /// A protected window is always private. The window is not opened twice.
    pub(crate) fn open(&mut self, window: WindowId, private: bool, protected: bool) {
        let private = private || protected;
        if self.closed.contains(&window) {
            return;
        }
        let state = self.windows.entry(window).or_default();
        if state.private || state.context.is_some() {
            return;
        }
        state.private = private;
        state.protected = protected;
        if private {
            state.context = private_context();
            if state.context.is_none() {
                tracing::error!("CEF could not create a private data store for {window:?}");
            }
        }
    }

    /// `CloseWindow`: forgets the window; a private window's store is dropped.
    pub(crate) fn close(&mut self, window: WindowId) {
        self.windows.remove(&window);
        self.closed.insert(window);
    }

    /// Whether `window` is a protected room.
    pub(crate) fn is_protected(&self, window: WindowId) -> bool {
        self.windows.get(&window).is_some_and(|s| s.protected)
    }

    pub(crate) fn get(&self, window: WindowId) -> Option<&WindowState> {
        self.windows.get(&window)
    }

    /// Where a command for `window` (or for no window) runs.
    pub(crate) fn route(&self, window: Option<WindowId>) -> Route {
        match window {
            Some(w) if self.closed.contains(&w) => Route::Drop,
            Some(w) => self
                .windows
                .get(&w)
                .and_then(|s| s.parent)
                .map_or(Route::Wait, Route::Run),
            None => self
                .windows
                .iter()
                .filter_map(|(id, s)| s.parent.map(|p| (*id, p)))
                .min_by_key(|(id, _)| *id)
                .map_or(Route::Wait, |(_, p)| Route::Run(p)),
        }
    }

    /// Drops every store (shutdown): CEF must not still hold them then.
    pub(crate) fn drop_contexts(&mut self) {
        for state in self.windows.values_mut() {
            state.context = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parent(view: usize) -> PageParent {
        PageParent {
            view,
            width: 10,
            height: 10,
        }
    }

    #[test]
    fn commands_wait_for_their_windows_parent_and_are_dropped_after_close() {
        let mut r = Registry::default();
        let (a, b) = (WindowId(0), WindowId(1));
        assert!(matches!(r.route(Some(a)), Route::Wait));
        assert!(matches!(r.route(None), Route::Wait));
        r.set_parent(a, parent(1));
        assert!(matches!(r.route(Some(a)), Route::Run(p) if p.view == 1));
        // Another window without a parent still waits.
        assert!(matches!(r.route(Some(b)), Route::Wait));
        // A command with no window runs with the first parent.
        r.set_parent(b, parent(2));
        assert!(matches!(r.route(None), Route::Run(p) if p.view == 1));
        r.close(a);
        assert!(matches!(r.route(Some(a)), Route::Drop));
        assert!(matches!(r.route(None), Route::Run(p) if p.view == 2));
        // A late parent for a closed window does not bring it back.
        r.set_parent(a, parent(3));
        assert!(matches!(r.route(Some(a)), Route::Drop));
        assert!(r.get(a).is_none());
    }

    #[test]
    fn protection_is_looked_up_per_window_and_ends_with_the_window() {
        // `open` would create a real CEF store, which needs CEF running: the
        // state is put in directly.
        let mut r = Registry::default();
        let (a, b) = (WindowId(0), WindowId(1));
        r.windows.insert(
            a,
            WindowState {
                private: true,
                protected: true,
                ..WindowState::default()
            },
        );
        r.windows.insert(
            b,
            WindowState {
                private: true,
                ..WindowState::default()
            },
        );
        assert!(r.is_protected(a));
        assert!(!r.is_protected(b));
        assert!(!r.is_protected(WindowId(9)));
        r.close(a);
        assert!(!r.is_protected(a));
    }
}
