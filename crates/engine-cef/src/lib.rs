//! CEF implementation of the Tower engine API (macOS).
//!
//! What works: starting CEF with an external message pump, one real browser
//! per `CreateView` as a native child of a parent view the app provides,
//! `Navigate`, `Reload`, `Stop`, `GoBack`, `GoForward`, `Find` / `StopFinding` (with the
//! `FindResult` event), `SetZoom`, `Print` (the system print dialog), `ToggleDevTools` (see `dev_tools`), `SetMuted` (`set_audio_muted`), `ExitFullscreen` (with the `FullscreenChanged` event), `SetVisible` (needed so
//! only the active tab shows), `CloseView` (needed for shutdown), and the events
//! `ViewCreated`, `LoadStarted`, `LoadFinished`, `LoadFailed`, `UrlChanged`,
//! `TitleChanged`, `FaviconChanged` (decoded page icon, see the README),
//! `NavigationStateChanged` (back/forward availability),
//! `ViewClosed`. Closing a tab closes only its browser, never the Tower window
//! (`do_close` detaches the browser's view). A popup request
//! is cancelled in CEF and reported as `NewViewRequested`, so the app opens a
//! new tab. A view whose browser cannot be created gets `LoadFailed`, then
//! `ViewClosed`.
//!
//! A main frame that fails to load (any error but `ERR_ABORTED`) gets
//! `LoadFailed` and an error page the engine loads into the frame as a `data:`
//! URL (`error_page`): the site, the error and a "Try again" link to the failed
//! URL. The page's own address, title and load events are NOT sent, and a
//! `Reload` while it shows retries the failed URL.
//!
//! The right-click menu is Chrome-like (`context_menu`, `context_menu_handler`):
//! link, image, selection, text field and page items; "Open ... in new tab" goes
//! through `NewViewRequested`, "Search ..." through `SearchRequested`.
//!
//! Saved logins (the page side): see `login_bridge`. The engine reports
//! `LoginFormSeen` and `LoginSubmitted` for main frames of web pages in normal
//! and private views, and `FillLogin` fills a login on the user's choice.
//!
//! Downloads work: see `download_handler`.
//!
//! Resource management works: see `resource` and the README (freeze,
//! unfreeze, discard with revive on `Navigate`/`Reload`, memory reports).
//!
//! Request policy works: every subresource request of a page goes through
//! the policy installed with `set_request_policy` (see `request_handler`);
//! blocked requests are cancelled and reported as `ResourceBlocked`.
//!
//! Cosmetic hiding: with a policy installed, the main frame of web pages (also
//! in private and protected views) gets one style element that hides what
//! the policy names (the gaps blocked ads leave), see `cosmetic`. The page
//! reports its class and id names through the console for the generic rules;
//! those reports are swallowed like the login bridge's.
//!
//! Dangerous sites: every main-frame navigation goes through the guard
//! installed with `set_navigation_guard` (`RequestHandler::on_before_browse`,
//! see `request_handler`). A dangerous one is cancelled before any request and
//! a warning page (`warning_page`) is shown in the view; the core keeps the
//! blocked URL as the tab's address, like the error page. "Continue anyway"
//! allows that host in that view for the session (memory only).
//!
//! The app (UI thread) owns the pump: it creates a [`CefRuntime`], hands the
//! parent view of each window to [`CefShared::set_page_parent`] and calls
//! [`CefShared::pump`] about 30 times a second. Commands from the core thread
//! are queued and run on the UI thread by `pump`; a command for a window whose
//! parent is not set yet stays queued (in order) until it is.
//!
//! Windows: `OpenWindow` announces a window before its first `CreateView`. The
//! pages of a private window are created with their own in-memory
//! `RequestContext` (empty cache path, see `windows`): no cookies, cache or
//! storage reach the profile, and `CloseWindow` drops it.
//!
//! Site permissions: camera, microphone, location and notifications of normal
//! and private views go to the app (`PermissionRequested`, `ResolvePermission`),
//! see `permissions`; everything else, screen sharing included, is denied.
//!
//! A protected window (`OpenWindow` with `protected`, opened from the link menu
//! item "Open link in protected window" through `ProtectedViewRequested`) is a
//! private one with more limits, see `protection`: no cookie is sent or saved,
//! no permission is granted (it never asks).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

use engine_api::{
    BrowserEngine, EngineCapabilities, EngineCommand, EngineError, EngineEvent, EventSink,
    NavigationGuard, RequestPolicy, ViewId, WindowId,
};

mod cef_init;
mod client;
mod command_handler;
mod context_menu;
mod context_menu_handler;
mod cosmetic;
mod dev_tools;
mod display_handler;
mod download_handler;
mod error_page;
mod favicon;
mod find_handler;
mod life_span_handler;
mod load_handler;
pub mod location;
mod login_bridge;
mod message_pump;
#[cfg(target_os = "macos")]
mod native_mac;
mod permissions;
mod protection;
mod request_handler;
mod resource;
mod view_map;
mod warning_page;
mod widevine;
mod windows;

#[cfg(target_os = "macos")]
pub mod bundle;

pub use cef_init::{CefRuntime, run_helper};

use view_map::ViewMap;

/// Why CEF could not start.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum EngineStartError {
    /// The framework folder was not found.
    #[error(transparent)]
    Location(#[from] location::LocationError),
    /// The framework binary could not be loaded.
    #[error("cannot load the CEF framework at {0}")]
    Load(std::path::PathBuf),
    /// The cache folder could not be created.
    #[error("cannot create the CEF cache folder: {0}")]
    Cache(String),
    /// `cef_initialize` failed.
    #[error("CEF initialization failed")]
    Initialize,
}

/// The native view the pages are placed in, and its size in points.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageParent {
    /// `NSView*` of the page area, as an integer (this crate stays free of
    /// raw pointers in its public API).
    pub view: usize,
    /// Width of the page area.
    pub width: i32,
    /// Height of the page area.
    pub height: i32,
}

pub(crate) struct Inner {
    pub(crate) views: ViewMap,
    sink: OnceLock<Arc<dyn EventSink>>,
    queue: Mutex<VecDeque<EngineCommand>>,
    /// Views the engine accepted, with the window each belongs to.
    known: Mutex<HashMap<ViewId, WindowId>>,
    /// Windows announced with `OpenWindow` and not closed yet.
    open_windows: Mutex<HashSet<WindowId>>,
    /// Views that show the error page, with the URL that failed (retried by
    /// "Try again" and by a reload). Left at the next real navigation.
    pub(crate) error_pages: Mutex<HashMap<ViewId, engine_api::Url>>,
    pub(crate) windows: Mutex<windows::Registry>,
    /// Permission requests waiting for the app's answer (see `permissions`).
    pub(crate) permissions: Mutex<permissions::Requests<permissions::Answer>>,
    /// Nonce of the login bridge script in each view's current page (see
    /// `login_bridge`); a view without an entry has no script.
    pub(crate) login_nonces: Mutex<HashMap<ViewId, String>>,
    /// Nonce of the cosmetic collector script in each view's current page
    /// (see `cosmetic`); a view without an entry has no collector.
    pub(crate) cosmetic_nonces: Mutex<HashMap<ViewId, String>>,
    /// Last whole-number load percent sent for each view (see
    /// `display_handler::next_percent`); cleared when a load starts.
    pub(crate) load_percents: Mutex<HashMap<ViewId, u8>>,
    downloads: Mutex<download_handler::Downloads>,
    pub(crate) slots: Mutex<resource::Slots>,
    pub(crate) policy: Mutex<Option<Arc<dyn RequestPolicy>>>,
    /// Main-frame navigation guard (dangerous sites), set by the app.
    pub(crate) guard: Mutex<Option<Arc<dyn NavigationGuard>>>,
    /// Warning pages showing and the hosts the user continued to (memory only).
    pub(crate) gate: Mutex<warning_page::Gate>,
    /// Display name of the app's search engine, for the context menu.
    pub(crate) search_engine: Mutex<String>,
    me: OnceLock<Weak<Inner>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Inner {
    /// Whether `view` is in a protected window (an unknown view is not).
    pub(crate) fn is_protected_view(&self, view: ViewId) -> bool {
        // Not held together: `known` is never locked while `windows` is.
        let window = lock(&self.known).get(&view).copied();
        window.is_some_and(|w| lock(&self.windows).is_protected(w))
    }

    pub(crate) fn emit(&self, event: EngineEvent) {
        if matches!(
            event,
            EngineEvent::ViewCreated { .. }
                | EngineEvent::LoadStarted { .. }
                | EngineEvent::LoadFinished { .. }
                | EngineEvent::TitleChanged { .. }
        ) {
            resource::diag(|| format!("event {event:?}"));
        }
        if let EngineEvent::ViewClosed { view } = &event {
            self.deny_view_permissions(*view);
            lock(&self.known).remove(view);
            lock(&self.error_pages).remove(view);
            lock(&self.login_nonces).remove(view);
            lock(&self.cosmetic_nonces).remove(view);
            lock(&self.load_percents).remove(view);
            lock(&self.gate).forget(*view);
            lock(&self.slots).remove(*view);
        }
        if let Some(sink) = self.sink.get() {
            sink.emit(event);
        }
    }

    /// An owning handle to this state, for handlers.
    pub(crate) fn shared(&self) -> Arc<Inner> {
        self.me
            .get()
            .and_then(Weak::upgrade)
            .expect("Inner is always created inside an Arc")
    }
}

/// Handle shared by the engine (core thread) and the app's UI loop.
#[derive(Clone)]
pub struct CefShared(Arc<Inner>);

impl CefShared {
    pub(crate) fn new() -> Self {
        let inner = Arc::new(Inner {
            views: ViewMap::new(),
            sink: OnceLock::new(),
            queue: Mutex::new(VecDeque::new()),
            known: Mutex::new(HashMap::new()),
            open_windows: Mutex::new(HashSet::new()),
            error_pages: Mutex::new(HashMap::new()),
            windows: Mutex::new(windows::Registry::default()),
            permissions: Mutex::new(permissions::Requests::default()),
            login_nonces: Mutex::new(HashMap::new()),
            cosmetic_nonces: Mutex::new(HashMap::new()),
            load_percents: Mutex::new(HashMap::new()),
            downloads: Mutex::new(download_handler::Downloads::default()),
            slots: Mutex::new(resource::Slots::default()),
            policy: Mutex::new(None),
            guard: Mutex::new(None),
            gate: Mutex::new(warning_page::Gate::default()),
            search_engine: Mutex::new(String::new()),
            me: OnceLock::new(),
        });
        let _ = inner.me.set(Arc::downgrade(&inner));
        Self(inner)
    }

    /// Tells the engine where the pages of `window` go. Views requested
    /// earlier for that window are created on the next [`CefShared::pump`].
    /// Ignored for a window that was closed.
    ///
    /// # Safety
    /// `parent.view` must be a valid `NSView*` that stays alive while any
    /// browser of the window exists (until [`CefRuntime::shutdown`]), because
    /// CEF later uses it as the native parent of every browser of the window.
    /// Must be called on the main (UI) thread.
    pub unsafe fn set_page_parent(&self, window: WindowId, parent: PageParent) {
        lock(&self.0.windows).set_parent(window, parent);
    }

    /// Runs queued commands and one round of CEF work. UI thread only; call
    /// it about every 33 ms (CEF's own scheduled pumps run in between).
    pub fn pump(&self) {
        self.0.expire_permissions();
        let batch = std::mem::take(&mut *lock(&self.0.queue));
        let mut waiting = VecDeque::new();
        for command in batch {
            match command {
                EngineCommand::OpenWindow {
                    window,
                    private,
                    protected,
                } => {
                    lock(&self.0.windows).open(window, private, protected);
                }
                EngineCommand::CloseWindow { window } => self.0.close_window(window),
                command => {
                    let window = self.0.window_of(&command);
                    let route = lock(&self.0.windows).route(window);
                    match route {
                        windows::Route::Run(parent) => self.0.run(command, parent),
                        windows::Route::Wait => waiting.push_back(command),
                        windows::Route::Drop => {}
                    }
                }
            }
        }
        if !waiting.is_empty() {
            // Back to the front, in order, ahead of what was queued meanwhile.
            let mut queue = lock(&self.0.queue);
            for command in waiting.into_iter().rev() {
                queue.push_front(command);
            }
        }
        message_pump::do_work();
    }

    pub(crate) fn close_all(&self) {
        // The private stores go before CEF shuts down; the browsers closing
        // below keep their own references until they are gone.
        lock(&self.0.windows).drop_contexts();
        for (_, browser) in self.0.views.all() {
            use cef::{ImplBrowser, ImplBrowserHost};
            if let Some(host) = browser.host() {
                // The tools window goes first; the browsers close next.
                host.close_dev_tools();
                host.close_browser(1);
            }
        }
    }

    pub(crate) fn is_idle(&self) -> bool {
        let idle = self.0.views.is_empty() && !lock(&self.0.slots).closing_for_discard();
        if idle {
            // Shutdown is waiting for this; CEF must not still hold our task manager.
            command_handler::release_task_manager();
        }
        idle
    }
}

/// The CEF engine; commands are queued for the UI thread.
pub struct CefEngine {
    shared: CefShared,
}

impl CefEngine {
    /// An engine that reports to `sink` and shows pages through `shared`.
    #[must_use]
    pub fn new(shared: CefShared, sink: Arc<dyn EventSink>) -> Self {
        let _ = shared.0.sink.set(sink);
        Self { shared }
    }
}

impl BrowserEngine for CefEngine {
    fn name(&self) -> &str {
        "cef"
    }

    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities {
            downloads: true,
            freeze: true,
            discard: true,
            memory_report: true,
            request_interception: true,
        }
    }

    fn execute(&self, command: EngineCommand) -> Result<(), EngineError> {
        let inner = &self.shared.0;
        {
            let mut known = lock(&inner.known);
            let mut windows = lock(&inner.open_windows);
            match &command {
                EngineCommand::OpenWindow { window, .. } => {
                    windows.insert(*window);
                }
                EngineCommand::CloseWindow { window } => {
                    if !windows.remove(window) {
                        return Err(EngineError::UnknownWindow(*window));
                    }
                }
                EngineCommand::CreateView { view, window, .. } => {
                    if !windows.contains(window) {
                        return Err(EngineError::UnknownWindow(*window));
                    }
                    if known.contains_key(view) {
                        return Err(EngineError::ViewExists(*view));
                    }
                    known.insert(*view, *window);
                }
                EngineCommand::Navigate { view, .. }
                | EngineCommand::Reload { view }
                | EngineCommand::Stop { view }
                | EngineCommand::GoBack { view }
                | EngineCommand::GoForward { view }
                | EngineCommand::Find { view, .. }
                | EngineCommand::StopFinding { view }
                | EngineCommand::SetZoom { view, .. }
                | EngineCommand::Print { view }
                | EngineCommand::ToggleDevTools { view, .. }
                | EngineCommand::SetMuted { view, .. }
                | EngineCommand::ExitFullscreen { view }
                | EngineCommand::FillLogin { view, .. }
                | EngineCommand::SetVisible { view, .. }
                | EngineCommand::Freeze { view }
                | EngineCommand::Unfreeze { view }
                | EngineCommand::Discard { view }
                | EngineCommand::CloseView { view } => {
                    if !known.contains_key(view) {
                        return Err(EngineError::UnknownView(*view));
                    }
                }
                EngineCommand::RequestMemoryReport | EngineCommand::ResolvePermission { .. } => {}
                EngineCommand::StartDownload {
                    view: Some(view), ..
                } => {
                    if !known.contains_key(view) {
                        return Err(EngineError::UnknownView(*view));
                    }
                }
                // Unknown ids are ignored when the command runs.
                EngineCommand::StartDownload { view: None, .. }
                | EngineCommand::SetDownloadPath { .. }
                | EngineCommand::PauseDownload { .. }
                | EngineCommand::ResumeDownload { .. }
                | EngineCommand::CancelDownload { .. } => {}
                _ => return Err(EngineError::Unsupported("unknown command")),
            }
        }
        lock(&inner.queue).push_back(command);
        Ok(())
    }

    fn set_request_policy(&self, policy: Option<Arc<dyn RequestPolicy>>) {
        *lock(&self.shared.0.policy) = policy;
    }

    fn set_navigation_guard(&self, guard: Option<Arc<dyn NavigationGuard>>) {
        *lock(&self.shared.0.guard) = guard;
    }

    fn set_search_engine_name(&self, name: &str) {
        name.clone_into(&mut lock(&self.shared.0.search_engine));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_api::Url;

    struct Null;
    impl EventSink for Null {
        fn emit(&self, _event: EngineEvent) {}
    }

    /// An engine with window 0 announced (views need a window).
    fn engine() -> CefEngine {
        let e = CefEngine::new(CefShared::new(), Arc::new(Null));
        e.execute(EngineCommand::OpenWindow {
            window: WindowId(0),
            private: false,
            protected: false,
        })
        .unwrap();
        e
    }

    fn url() -> Url {
        Url::parse("https://example.com/").unwrap()
    }

    #[test]
    fn offers_only_working_capabilities() {
        assert_eq!(
            engine().capabilities(),
            EngineCapabilities {
                downloads: true,
                freeze: true,
                discard: true,
                memory_report: true,
                request_interception: true,
            }
        );
        assert_eq!(engine().name(), "cef");
    }

    #[test]
    fn commands_are_validated_and_queued() {
        let e = engine();
        let v = ViewId(1);
        assert_eq!(
            e.execute(EngineCommand::CloseView { view: v }),
            Err(EngineError::UnknownView(v))
        );
        let create = EngineCommand::CreateView {
            view: v,
            window: WindowId(0),
            url: url(),
            visible: true,
        };
        assert!(e.execute(create.clone()).is_ok());
        assert_eq!(e.execute(create), Err(EngineError::ViewExists(v)));
        assert!(
            e.execute(EngineCommand::Navigate {
                view: v,
                url: url()
            })
            .is_ok()
        );
        assert_eq!(lock(&e.shared.0.queue).len(), 3);
    }

    #[test]
    fn navigation_commands_are_queued_for_known_views_only() {
        let e = engine();
        let v = ViewId(1);
        let all = |view| {
            [
                EngineCommand::Reload { view },
                EngineCommand::Stop { view },
                EngineCommand::GoBack { view },
                EngineCommand::GoForward { view },
            ]
        };
        for c in all(v) {
            assert_eq!(e.execute(c), Err(EngineError::UnknownView(v)));
        }
        assert!(
            e.execute(EngineCommand::CreateView {
                view: v,
                window: WindowId(0),
                url: url(),
                visible: true
            })
            .is_ok()
        );
        for c in all(v) {
            assert!(e.execute(c).is_ok());
        }
        assert_eq!(lock(&e.shared.0.queue).len(), 6);
    }

    #[test]
    fn resource_commands_are_queued_for_known_views_only() {
        let e = engine();
        let v = ViewId(1);
        for c in [
            EngineCommand::Freeze { view: v },
            EngineCommand::Unfreeze { view: v },
            EngineCommand::Discard { view: v },
        ] {
            assert_eq!(e.execute(c), Err(EngineError::UnknownView(v)));
        }
        assert!(e.execute(EngineCommand::RequestMemoryReport).is_ok());
        assert!(
            e.execute(EngineCommand::CreateView {
                view: v,
                window: WindowId(0),
                url: url(),
                visible: true
            })
            .is_ok()
        );
        for c in [
            EngineCommand::Freeze { view: v },
            EngineCommand::Freeze { view: v },
            EngineCommand::Unfreeze { view: v },
            EngineCommand::Discard { view: v },
            EngineCommand::Discard { view: v },
        ] {
            assert!(e.execute(c).is_ok());
        }
        assert_eq!(lock(&e.shared.0.queue).len(), 8);
    }

    #[test]
    fn download_commands_are_queued() {
        let e = engine();
        let id = engine_api::DownloadId(1);
        assert!(
            e.execute(EngineCommand::StartDownload {
                view: None,
                url: url()
            })
            .is_ok()
        );
        assert_eq!(
            e.execute(EngineCommand::StartDownload {
                view: Some(ViewId(9)),
                url: url()
            }),
            Err(EngineError::UnknownView(ViewId(9)))
        );
        assert!(e.execute(EngineCommand::PauseDownload { id }).is_ok());
        assert!(e.execute(EngineCommand::ResumeDownload { id }).is_ok());
        assert!(e.execute(EngineCommand::CancelDownload { id }).is_ok());
        assert!(
            e.execute(EngineCommand::SetDownloadPath {
                id,
                path: "/tmp/x".into()
            })
            .is_ok()
        );
        assert_eq!(lock(&e.shared.0.queue).len(), 6);
    }

    #[test]
    fn views_need_an_open_window_and_a_closed_window_is_unknown() {
        let e = engine();
        let (w0, w1) = (WindowId(0), WindowId(1));
        let create = |view, window| EngineCommand::CreateView {
            view,
            window,
            url: url(),
            visible: true,
        };
        assert_eq!(
            e.execute(create(ViewId(1), w1)),
            Err(EngineError::UnknownWindow(w1))
        );
        assert!(
            e.execute(EngineCommand::OpenWindow {
                window: w1,
                private: true,
                protected: false
            })
            .is_ok()
        );
        assert!(e.execute(create(ViewId(1), w1)).is_ok());
        assert!(e.execute(create(ViewId(2), w0)).is_ok());
        assert_eq!(
            lock(&e.shared.0.known).get(&ViewId(1)),
            Some(&w1),
            "the engine remembers the window of each view"
        );
        assert!(e.execute(EngineCommand::CloseWindow { window: w1 }).is_ok());
        assert_eq!(
            e.execute(EngineCommand::CloseWindow { window: w1 }),
            Err(EngineError::UnknownWindow(w1))
        );
        assert_eq!(
            e.execute(create(ViewId(3), w1)),
            Err(EngineError::UnknownWindow(w1))
        );
    }
}
