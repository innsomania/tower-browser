//! Tab model and lifecycle: a pure, synchronous, single-owner state machine.
//!
//! Every mutating [`TabManager`] method validates its input, updates the state and
//! returns the [`EngineCommand`]s the caller must send to the engine. On error the
//! state is unchanged and no commands are produced.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

pub use engine_api::WindowId;
use engine_api::{EngineCommand, EngineEvent, Favicon, ViewId};
use thiserror::Error;
use url::Url;

/// Identifies one tab; allocated by the [`TabManager`], increasing, never reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TabId(pub u64);

impl TabId {
    /// The engine view that belongs to this tab (1:1 mapping).
    #[must_use]
    pub fn view(self) -> ViewId {
        ViewId(self.0)
    }
}

/// Resource state of a tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Lifecycle {
    /// The visible tab; exactly one in a non-empty manager.
    Active,
    /// Hidden but fully running.
    Background,
    /// Hidden, scripts and timers stopped, page kept in memory.
    Frozen,
    /// Renderer freed; revived on demand.
    Discarded,
}

impl Lifecycle {
    /// Whether `from -> to` is an allowed lifecycle transition (same state is allowed).
    fn can_become(self, to: Lifecycle) -> bool {
        use Lifecycle::{Active, Background, Discarded, Frozen};
        matches!(
            (self, to),
            (Active, Active)
                | (Background, Background)
                | (Frozen, Frozen)
                | (Discarded, Discarded)
                | (Active, Background)
                | (Background, Active)
                | (Background, Frozen)
                | (Background, Discarded)
                | (Frozen, Active)
                | (Frozen, Background)
                | (Frozen, Discarded)
                | (Discarded, Active)
        )
    }
}

/// One tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tab {
    /// Tab id.
    pub id: TabId,
    /// Current URL.
    pub url: Url,
    /// Page title (empty until the engine reports one).
    pub title: String,
    /// Whether a load is in progress.
    pub loading: bool,
    /// Whether back navigation is possible.
    pub can_go_back: bool,
    /// Whether forward navigation is possible.
    pub can_go_forward: bool,
    /// Resource state.
    pub lifecycle: Lifecycle,
    /// Whether the tab is pinned.
    pub pinned: bool,
    /// Whether the renderer crashed since the tab was last activated.
    pub crashed: bool,
    /// Error of the last failed load, if any.
    pub last_error: Option<String>,
    /// Logical clock value of the last activation (for LRU decisions).
    pub last_active: u64,
    /// Whether an engine view currently exists for this tab.
    pub view_created: bool,
}

/// Errors returned by [`TabManager`].
#[derive(Debug, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum TabError {
    /// No tab with this id exists.
    #[error("unknown tab {0:?}")]
    UnknownTab(TabId),
    /// The lifecycle transition is not allowed.
    #[error("invalid transition of tab {tab:?} from {from:?} to {to:?}")]
    InvalidTransition {
        /// The tab.
        tab: TabId,
        /// Current state.
        from: Lifecycle,
        /// Requested state.
        to: Lifecycle,
    },
    /// The tab index is out of range.
    #[error("tab index {0} out of range")]
    IndexOutOfRange(usize),
}

/// Saved state of one tab.
#[derive(Clone, Debug, PartialEq)]
pub struct TabSnapshot {
    /// Tab URL.
    pub url: Url,
    /// Tab title.
    pub title: String,
    /// Whether the tab is pinned.
    pub pinned: bool,
}

/// Saved state of the whole tab strip.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionSnapshot {
    /// Tabs in strip order.
    pub tabs: Vec<TabSnapshot>,
    /// Index of the active tab, if any.
    pub active_index: Option<usize>,
}

/// The tab strip of one window and its lifecycle rules.
///
/// An app with several windows has one manager per window; they share one id
/// counter ([`TabManager::sibling`]), so a tab id (and its view id) is unique
/// across all of them and is never reused.
#[derive(Debug, Default)]
pub struct TabManager {
    /// The window this strip belongs to; its views are created in it.
    window: WindowId,
    tabs: Vec<Tab>,
    next_id: Arc<AtomicU64>,
    clock: u64,
    /// The latest page icon per tab as the engine reported it; memory only.
    /// Dropped when the tab navigates to another host (until the new page
    /// reports one) and when the tab closes. Kept beside `tabs` so `Tab`
    /// stays as it was.
    favicons: HashMap<TabId, Favicon>,
    /// Load progress (0 to 100) per tab; memory only, never stored. 0 when a
    /// load starts, the engine's percent while it runs, 100 when it finishes;
    /// a stopped or failed load keeps the value it had. Dropped when the tab
    /// closes. Kept beside `tabs` so `Tab` stays as it was.
    progress: HashMap<TabId, u8>,
    /// Tabs whose engine is showing its own error page (a `data:` page loaded
    /// after a failed load). Its address and title changes are not the tab's:
    /// the tab keeps the failed URL. Left at the next real navigation.
    error_pages: HashSet<TabId>,
}

impl TabManager {
    /// The page icon of a tab, if the engine reported one for its current site.
    #[must_use]
    pub fn favicon(&self, id: TabId) -> Option<&Favicon> {
        self.favicons.get(&id)
    }

    /// The load progress of a tab from 0 to 100 (0 for an unknown tab).
    #[must_use]
    pub fn progress(&self, id: TabId) -> u8 {
        self.progress.get(&id).copied().unwrap_or(0)
    }

    /// Create an empty manager for window 0.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Create an empty manager for `window` that allocates tab ids from the
    /// same counter as `self`.
    #[must_use]
    pub fn sibling(&self, window: WindowId) -> Self {
        Self {
            window,
            next_id: Arc::clone(&self.next_id),
            ..Self::default()
        }
    }

    /// The window this strip belongs to.
    #[must_use]
    pub fn window(&self) -> WindowId {
        self.window
    }

    fn alloc_id(&self) -> TabId {
        TabId(self.next_id.fetch_add(1, Ordering::Relaxed))
    }

    /// All tabs in strip order.
    #[must_use]
    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    /// The tab with this id, if it exists.
    #[must_use]
    pub fn get(&self, id: TabId) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    /// The active tab, if any.
    #[must_use]
    pub fn active(&self) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.lifecycle == Lifecycle::Active)
    }

    /// Number of tabs.
    #[must_use]
    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    /// Whether there are no tabs.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    fn index_of(&self, id: TabId) -> Result<usize, TabError> {
        self.tabs
            .iter()
            .position(|t| t.id == id)
            .ok_or(TabError::UnknownTab(id))
    }

    fn active_index(&self) -> Option<usize> {
        self.tabs
            .iter()
            .position(|t| t.lifecycle == Lifecycle::Active)
    }

    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    /// Demote the current active tab (if any) to Background and hide it.
    fn deactivate_current(&mut self, cmds: &mut Vec<EngineCommand>) {
        if let Some(i) = self.active_index() {
            self.tabs[i].lifecycle = Lifecycle::Background;
            cmds.push(EngineCommand::SetVisible {
                view: self.tabs[i].id.view(),
                visible: false,
            });
        }
    }

    /// Make tab `idx` active; there must be no other active tab.
    fn make_active(&mut self, idx: usize, cmds: &mut Vec<EngineCommand>) {
        let stamp = self.tick();
        let window = self.window;
        let tab = &mut self.tabs[idx];
        let view = tab.id.view();
        match tab.lifecycle {
            Lifecycle::Frozen => cmds.push(EngineCommand::Unfreeze { view }),
            Lifecycle::Discarded => {
                if tab.view_created {
                    cmds.push(EngineCommand::Reload { view });
                } else {
                    cmds.push(EngineCommand::CreateView {
                        view,
                        window,
                        url: tab.url.clone(),
                        visible: true,
                    });
                    tab.view_created = true;
                }
            }
            Lifecycle::Active | Lifecycle::Background => {}
        }
        cmds.push(EngineCommand::SetVisible {
            view,
            visible: true,
        });
        tab.lifecycle = Lifecycle::Active;
        tab.crashed = false;
        tab.last_active = stamp;
    }

    /// Open a new tab after the active tab (or at the end if none).
    ///
    /// The tab becomes active if `activate` is set or it is the first tab.
    pub fn open(&mut self, url: Url, activate: bool) -> (TabId, Vec<EngineCommand>) {
        let id = self.alloc_id();
        let become_active = activate || self.tabs.is_empty();
        let pos = self.active_index().map_or(self.tabs.len(), |i| i + 1);
        let mut cmds = vec![EngineCommand::CreateView {
            view: id.view(),
            window: self.window,
            url: url.clone(),
            visible: become_active,
        }];
        let mut tab = Tab {
            id,
            url,
            title: String::new(),
            loading: false,
            can_go_back: false,
            can_go_forward: false,
            lifecycle: Lifecycle::Background,
            pinned: false,
            crashed: false,
            last_error: None,
            last_active: self.clock,
            view_created: true,
        };
        if become_active {
            self.deactivate_current(&mut cmds);
            tab.lifecycle = Lifecycle::Active;
            tab.last_active = self.tick();
        }
        self.tabs.insert(pos, tab);
        (id, cmds)
    }

    /// Make a tab the active one, reviving it if it is frozen or discarded.
    ///
    /// # Errors
    /// [`TabError::UnknownTab`] if the id does not exist.
    pub fn activate(&mut self, id: TabId) -> Result<Vec<EngineCommand>, TabError> {
        let idx = self.index_of(id)?;
        let mut cmds = Vec::new();
        if self.tabs[idx].lifecycle == Lifecycle::Active {
            return Ok(cmds);
        }
        self.deactivate_current(&mut cmds);
        self.make_active(idx, &mut cmds);
        Ok(cmds)
    }

    /// Close a tab; if it was active, the right neighbor (else the left) becomes active.
    ///
    /// # Errors
    /// [`TabError::UnknownTab`] if the id does not exist.
    pub fn close(&mut self, id: TabId) -> Result<Vec<EngineCommand>, TabError> {
        let idx = self.index_of(id)?;
        let tab = self.tabs.remove(idx);
        self.favicons.remove(&id);
        self.progress.remove(&id);
        self.error_pages.remove(&id);
        let mut cmds = Vec::new();
        if tab.view_created {
            cmds.push(EngineCommand::CloseView { view: id.view() });
        }
        if tab.lifecycle == Lifecycle::Active && !self.tabs.is_empty() {
            let next = idx.min(self.tabs.len() - 1);
            self.make_active(next, &mut cmds);
        }
        Ok(cmds)
    }

    /// Navigate a tab to `url`; a frozen or discarded tab is revived to Background.
    ///
    /// The tab's URL is updated immediately; later engine events may refine it.
    ///
    /// # Errors
    /// [`TabError::UnknownTab`] if the id does not exist.
    pub fn navigate(&mut self, id: TabId, url: Url) -> Result<Vec<EngineCommand>, TabError> {
        let idx = self.index_of(id)?;
        let window = self.window;
        let tab = &mut self.tabs[idx];
        let view = id.view();
        // Another host: the old icon goes now, not when the engine reports the address.
        if tab.url.host_str() != url.host_str() {
            self.favicons.remove(&id);
        }
        tab.url = url.clone();
        let mut cmds = thaw(tab);
        let cmd = if tab.lifecycle == Lifecycle::Discarded {
            tab.lifecycle = Lifecycle::Background;
            if tab.view_created {
                EngineCommand::Navigate { view, url }
            } else {
                tab.view_created = true;
                EngineCommand::CreateView {
                    view,
                    window,
                    url,
                    visible: false,
                }
            }
        } else {
            EngineCommand::Navigate { view, url }
        };
        cmds.push(cmd);
        Ok(cmds)
    }

    /// Reload a tab; a frozen or discarded tab is revived to Background.
    ///
    /// # Errors
    /// [`TabError::UnknownTab`] if the id does not exist.
    pub fn reload(&mut self, id: TabId) -> Result<Vec<EngineCommand>, TabError> {
        let idx = self.index_of(id)?;
        let window = self.window;
        let tab = &mut self.tabs[idx];
        let view = id.view();
        let mut cmds = thaw(tab);
        let cmd = if tab.lifecycle == Lifecycle::Discarded {
            tab.lifecycle = Lifecycle::Background;
            if tab.view_created {
                EngineCommand::Reload { view }
            } else {
                tab.view_created = true;
                EngineCommand::CreateView {
                    view,
                    window,
                    url: tab.url.clone(),
                    visible: false,
                }
            }
        } else {
            EngineCommand::Reload { view }
        };
        cmds.push(cmd);
        Ok(cmds)
    }

    /// Stop the load in progress. The tab stops loading at once; a tab without
    /// an engine view has nothing to stop, so no command is returned for it.
    ///
    /// # Errors
    /// [`TabError::UnknownTab`] if the id does not exist.
    pub fn stop(&mut self, id: TabId) -> Result<Vec<EngineCommand>, TabError> {
        let idx = self.index_of(id)?;
        let tab = &mut self.tabs[idx];
        tab.loading = false;
        if tab.view_created && tab.lifecycle != Lifecycle::Discarded {
            Ok(vec![EngineCommand::Stop { view: id.view() }])
        } else {
            Ok(Vec::new())
        }
    }

    fn history_step(&mut self, id: TabId, forward: bool) -> Result<Vec<EngineCommand>, TabError> {
        let idx = self.index_of(id)?;
        let tab = &mut self.tabs[idx];
        if tab.lifecycle == Lifecycle::Discarded {
            return Err(TabError::InvalidTransition {
                tab: id,
                from: Lifecycle::Discarded,
                to: Lifecycle::Background,
            });
        }
        let view = id.view();
        let mut cmds = thaw(tab);
        cmds.push(if forward {
            EngineCommand::GoForward { view }
        } else {
            EngineCommand::GoBack { view }
        });
        Ok(cmds)
    }

    /// Go back in history. The `can_go_back` flag is not checked; the engine decides.
    ///
    /// # Errors
    /// [`TabError::UnknownTab`], or [`TabError::InvalidTransition`] for a discarded tab.
    pub fn go_back(&mut self, id: TabId) -> Result<Vec<EngineCommand>, TabError> {
        self.history_step(id, false)
    }

    /// Go forward in history. The `can_go_forward` flag is not checked; the engine decides.
    ///
    /// # Errors
    /// [`TabError::UnknownTab`], or [`TabError::InvalidTransition`] for a discarded tab.
    pub fn go_forward(&mut self, id: TabId) -> Result<Vec<EngineCommand>, TabError> {
        self.history_step(id, true)
    }

    /// Freeze a background tab.
    ///
    /// # Errors
    /// [`TabError::UnknownTab`], or [`TabError::InvalidTransition`] unless the tab is
    /// Background (or already Frozen, which is a no-op).
    pub fn freeze(&mut self, id: TabId) -> Result<Vec<EngineCommand>, TabError> {
        let idx = self.index_of(id)?;
        let tab = &mut self.tabs[idx];
        if !tab.lifecycle.can_become(Lifecycle::Frozen) {
            return Err(TabError::InvalidTransition {
                tab: id,
                from: tab.lifecycle,
                to: Lifecycle::Frozen,
            });
        }
        if tab.lifecycle == Lifecycle::Frozen {
            return Ok(Vec::new());
        }
        tab.lifecycle = Lifecycle::Frozen;
        Ok(vec![EngineCommand::Freeze { view: id.view() }])
    }

    /// Unfreeze a frozen tab to Background.
    ///
    /// A tab that is Active or Background is not frozen, so this is a no-op for it.
    ///
    /// # Errors
    /// [`TabError::UnknownTab`], or [`TabError::InvalidTransition`] for a discarded tab.
    pub fn unfreeze(&mut self, id: TabId) -> Result<Vec<EngineCommand>, TabError> {
        let idx = self.index_of(id)?;
        let tab = &mut self.tabs[idx];
        match tab.lifecycle {
            Lifecycle::Frozen => {
                tab.lifecycle = Lifecycle::Background;
                Ok(vec![EngineCommand::Unfreeze { view: id.view() }])
            }
            Lifecycle::Active | Lifecycle::Background => Ok(Vec::new()),
            Lifecycle::Discarded => Err(TabError::InvalidTransition {
                tab: id,
                from: Lifecycle::Discarded,
                to: Lifecycle::Background,
            }),
        }
    }

    /// Discard a background or frozen tab. The `Discard` command is only sent if an
    /// engine view exists; a never-created tab just becomes Discarded.
    ///
    /// # Errors
    /// [`TabError::UnknownTab`], or [`TabError::InvalidTransition`] for an active tab.
    pub fn discard(&mut self, id: TabId) -> Result<Vec<EngineCommand>, TabError> {
        let idx = self.index_of(id)?;
        let tab = &mut self.tabs[idx];
        if !tab.lifecycle.can_become(Lifecycle::Discarded) {
            return Err(TabError::InvalidTransition {
                tab: id,
                from: tab.lifecycle,
                to: Lifecycle::Discarded,
            });
        }
        if tab.lifecycle == Lifecycle::Discarded {
            return Ok(Vec::new());
        }
        tab.lifecycle = Lifecycle::Discarded;
        tab.loading = false;
        if tab.view_created {
            Ok(vec![EngineCommand::Discard { view: id.view() }])
        } else {
            Ok(Vec::new())
        }
    }

    /// Move a tab to `new_index` in the strip. No engine commands.
    ///
    /// # Errors
    /// [`TabError::UnknownTab`], or [`TabError::IndexOutOfRange`] if `new_index >= len`.
    pub fn move_tab(&mut self, id: TabId, new_index: usize) -> Result<(), TabError> {
        let idx = self.index_of(id)?;
        if new_index >= self.tabs.len() {
            return Err(TabError::IndexOutOfRange(new_index));
        }
        let tab = self.tabs.remove(idx);
        self.tabs.insert(new_index, tab);
        Ok(())
    }

    /// Pin or unpin a tab. No engine commands.
    ///
    /// # Errors
    /// [`TabError::UnknownTab`] if the id does not exist.
    pub fn set_pinned(&mut self, id: TabId, pinned: bool) -> Result<(), TabError> {
        let idx = self.index_of(id)?;
        self.tabs[idx].pinned = pinned;
        Ok(())
    }

    /// Whether `event` belongs to the engine's own error page of a failed
    /// load, not to the tab: a `data:` address or load of a tab that just
    /// failed, the end of the failed load itself, and the title changes while
    /// that page is shown. The tab keeps the failed URL; callers (history)
    /// skip these events too.
    #[must_use]
    pub fn is_error_page_event(&self, event: &EngineEvent) -> bool {
        let (view, data) = match event {
            EngineEvent::LoadStarted { view, url }
            | EngineEvent::LoadFinished { view, url }
            | EngineEvent::UrlChanged { view, url } => (*view, url.scheme() == "data"),
            EngineEvent::TitleChanged { view, .. } => (*view, false),
            _ => return false,
        };
        let Some(tab) = self.tabs.iter().find(|t| t.id.view() == view) else {
            return false;
        };
        let shown = self.error_pages.contains(&tab.id);
        match event {
            EngineEvent::TitleChanged { .. } => shown,
            // CEF also reports the end of the load that just failed.
            EngineEvent::LoadFinished { url, .. } if tab.last_error.is_some() => {
                data || *url == tab.url
            }
            _ => data && (shown || tab.last_error.is_some()),
        }
    }

    /// Apply an engine event to the tab owning its view; unknown views are ignored.
    ///
    /// A failed main-frame load keeps its URL as the tab's address and the
    /// site (host without `www.`) as its title; the engine's error page that
    /// follows is ignored (see [`TabManager::is_error_page_event`]).
    pub fn apply_event(&mut self, event: &EngineEvent) {
        let ignored = self.is_error_page_event(event);
        let view = match event {
            EngineEvent::LoadStarted { view, .. }
            | EngineEvent::LoadFinished { view, .. }
            | EngineEvent::LoadFailed { view, .. }
            | EngineEvent::LoadProgress { view, .. }
            | EngineEvent::UrlChanged { view, .. }
            | EngineEvent::TitleChanged { view, .. }
            | EngineEvent::FaviconChanged { view, .. }
            | EngineEvent::NavigationStateChanged { view, .. }
            | EngineEvent::ViewCrashed { view } => *view,
            _ => return,
        };
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id.view() == view) else {
            return;
        };
        if ignored {
            // Only a start or an address of the error page marks it as shown.
            if matches!(
                event,
                EngineEvent::LoadStarted { .. } | EngineEvent::UrlChanged { .. }
            ) {
                self.error_pages.insert(tab.id);
            }
            return;
        }
        match event {
            EngineEvent::LoadStarted { .. } => {
                tab.loading = true;
                self.progress.insert(tab.id, 0);
                tab.last_error = None;
                self.error_pages.remove(&tab.id);
            }
            EngineEvent::LoadProgress { percent, .. } => {
                // A late event of a load that already ended changes nothing.
                if tab.loading {
                    self.progress.insert(tab.id, (*percent).min(100));
                }
            }
            EngineEvent::LoadFinished { .. } => {
                tab.loading = false;
                self.progress.insert(tab.id, 100);
            }
            EngineEvent::LoadFailed { url, error, .. } => {
                tab.loading = false;
                tab.last_error = Some(error.clone());
                tab.url = url.clone();
                if let Some(host) = url.host_str() {
                    tab.title = host.strip_prefix("www.").unwrap_or(host).to_owned();
                }
            }
            EngineEvent::UrlChanged { url, .. } => {
                // The icon belongs to the site; another host drops it (a hash
                // or path change on the same host keeps it).
                if tab.url.host_str() != url.host_str() {
                    self.favicons.remove(&tab.id);
                }
                tab.url = url.clone();
            }
            EngineEvent::FaviconChanged { favicon, .. } => {
                self.favicons.insert(tab.id, favicon.clone());
            }
            EngineEvent::TitleChanged { title, .. } => tab.title = title.clone(),
            EngineEvent::NavigationStateChanged {
                can_go_back,
                can_go_forward,
                ..
            } => {
                tab.can_go_back = *can_go_back;
                tab.can_go_forward = *can_go_forward;
            }
            EngineEvent::ViewCrashed { .. } => {
                tab.crashed = true;
                tab.loading = false;
            }
            _ => {}
        }
    }

    /// Capture the tab strip (order, pinned flags, active index).
    #[must_use]
    pub fn snapshot(&self) -> SessionSnapshot {
        SessionSnapshot {
            tabs: self
                .tabs
                .iter()
                .map(|t| TabSnapshot {
                    url: t.url.clone(),
                    title: t.title.clone(),
                    pinned: t.pinned,
                })
                .collect(),
            active_index: self.active_index(),
        }
    }

    /// Restore a snapshot lazily: only the active tab (or the first if `active_index`
    /// is `None` or out of range) gets a view; all others are Discarded without a view.
    ///
    /// Only valid on an empty manager; otherwise nothing happens and an empty list
    /// is returned.
    pub fn restore(&mut self, snapshot: SessionSnapshot) -> Vec<EngineCommand> {
        if !self.tabs.is_empty() || snapshot.tabs.is_empty() {
            return Vec::new();
        }
        let active = snapshot
            .active_index
            .filter(|&i| i < snapshot.tabs.len())
            .unwrap_or(0);
        for s in snapshot.tabs {
            let id = self.alloc_id();
            self.tabs.push(Tab {
                id,
                url: s.url,
                title: s.title,
                loading: false,
                can_go_back: false,
                can_go_forward: false,
                lifecycle: Lifecycle::Discarded,
                pinned: s.pinned,
                crashed: false,
                last_error: None,
                last_active: 0,
                view_created: false,
            });
        }
        let mut cmds = Vec::new();
        self.make_active(active, &mut cmds);
        // The view was created visible, so the trailing SetVisible is redundant.
        cmds.pop();
        cmds
    }
}

/// A frozen page cannot load, so navigation first thaws it to Background.
fn thaw(tab: &mut Tab) -> Vec<EngineCommand> {
    if tab.lifecycle == Lifecycle::Frozen {
        tab.lifecycle = Lifecycle::Background;
        vec![EngineCommand::Unfreeze {
            view: tab.id.view(),
        }]
    } else {
        Vec::new()
    }
}

#[cfg(test)]
mod tests;
