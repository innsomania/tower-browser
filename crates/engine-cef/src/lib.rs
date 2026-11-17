//! CEF implementation of the Oxira engine API (macOS).
//!
//! What works: starting CEF with an external message pump, one real browser
//! per `CreateView` as a native child of a parent view the app provides,
//! `Navigate`, `Reload`, `Stop`, `GoBack`, `GoForward`, `Find` / `StopFinding` (with the
//! `FindResult` event), `SetZoom`, `Print` (the system print dialog), `SetMuted` (`set_audio_muted`; the
//! `AudioStateChanged` event comes from the audio handler), `SetVisible` (needed so
//! only the active tab shows), `CloseView` (needed for shutdown), and the events
//! `ViewCreated`, `LoadStarted`, `LoadFinished`, `LoadFailed`, `UrlChanged`,
//! `TitleChanged`, `FaviconChanged` (decoded page icon, see the README),
//! `NavigationStateChanged` (back/forward availability),
//! `ViewClosed`. Closing a tab closes only its browser, never the Oxira window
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
//! Downloads work: see `download_handler`.
//!
//! Resource management works: see `resource` and the README (freeze,
//! unfreeze, discard with revive on `Navigate`/`Reload`, memory reports).
//!
//! Request policy works: every subresource request of a page goes through
//! the policy installed with `set_request_policy` (see `request_handler`);
//! blocked requests are cancelled and reported as `ResourceBlocked`.
//!
//! The app (UI thread) owns the pump: it creates a [`CefRuntime`], hands the
//! parent view to [`CefShared::set_page_parent`] and calls [`CefShared::pump`]
//! about 60 times a second. Commands from the core thread are queued and run
//! on the UI thread by `pump`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

use engine_api::{
    BrowserEngine, EngineCapabilities, EngineCommand, EngineError, EngineEvent, EventSink,
    RequestPolicy, ViewId,
};

mod audio_handler;
mod cef_init;
mod client;
mod command_handler;
mod context_menu;
mod context_menu_handler;
mod display_handler;
mod download_handler;
mod error_page;
mod favicon;
mod find_handler;
mod life_span_handler;
mod load_handler;
pub mod location;
mod message_pump;
#[cfg(target_os = "macos")]
mod native_mac;
mod request_handler;
mod resource;
mod view_map;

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
    known: Mutex<HashSet<ViewId>>,
    /// Views that show the error page, with the URL that failed (retried by
    /// "Try again" and by a reload). Left at the next real navigation.
    pub(crate) error_pages: Mutex<HashMap<ViewId, engine_api::Url>>,
    parent: Mutex<Option<PageParent>>,
    downloads: Mutex<download_handler::Downloads>,
    pub(crate) slots: Mutex<resource::Slots>,
    pub(crate) policy: Mutex<Option<Arc<dyn RequestPolicy>>>,
    /// Display name of the app's search engine, for the context menu.
    pub(crate) search_engine: Mutex<String>,
    me: OnceLock<Weak<Inner>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Inner {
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
            lock(&self.known).remove(view);
            lock(&self.error_pages).remove(view);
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
            known: Mutex::new(HashSet::new()),
            error_pages: Mutex::new(HashMap::new()),
            parent: Mutex::new(None),
            downloads: Mutex::new(download_handler::Downloads::default()),
            slots: Mutex::new(resource::Slots::default()),
            policy: Mutex::new(None),
            search_engine: Mutex::new(String::new()),
            me: OnceLock::new(),
        });
        let _ = inner.me.set(Arc::downgrade(&inner));
        Self(inner)
    }

    /// Tells the engine where pages go. Views requested earlier are created
    /// on the next [`CefShared::pump`].
    ///
    /// # Safety
    /// `parent.view` must be a valid `NSView*` that stays alive while any
    /// browser exists (until [`CefRuntime::shutdown`]), because CEF later uses
    /// it as the native parent of every browser. Must be called on the main
    /// (UI) thread.
    pub unsafe fn set_page_parent(&self, parent: PageParent) {
        *lock(&self.0.parent) = Some(parent);
    }

    /// Runs queued commands and one round of CEF work. UI thread only; call
    /// it about every 33 ms (CEF's own scheduled pumps run in between).
    pub fn pump(&self) {
        let parent = *lock(&self.0.parent);
        if let Some(parent) = parent {
            loop {
                let Some(command) = lock(&self.0.queue).pop_front() else {
                    break;
                };
                self.0.run(command, parent);
            }
        }
        message_pump::do_work();
    }

    pub(crate) fn close_all(&self) {
        for (_, browser) in self.0.views.all() {
            use cef::{ImplBrowser, ImplBrowserHost};
            if let Some(host) = browser.host() {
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
            match &command {
                EngineCommand::CreateView { view, .. } => {
                    if !known.insert(*view) {
                        return Err(EngineError::ViewExists(*view));
                    }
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
                | EngineCommand::SetMuted { view, .. }
                | EngineCommand::SetVisible { view, .. }
                | EngineCommand::Freeze { view }
                | EngineCommand::Unfreeze { view }
                | EngineCommand::Discard { view }
                | EngineCommand::CloseView { view } => {
                    if !known.contains(view) {
                        return Err(EngineError::UnknownView(*view));
                    }
                }
                EngineCommand::RequestMemoryReport => {}
                EngineCommand::StartDownload {
                    view: Some(view), ..
                } => {
                    if !known.contains(view) {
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

    fn engine() -> CefEngine {
        CefEngine::new(CefShared::new(), Arc::new(Null))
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
        assert_eq!(lock(&e.shared.0.queue).len(), 2);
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
                url: url(),
                visible: true
            })
            .is_ok()
        );
        for c in all(v) {
            assert!(e.execute(c).is_ok());
        }
        assert_eq!(lock(&e.shared.0.queue).len(), 5);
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
        assert_eq!(lock(&e.shared.0.queue).len(), 7);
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
        assert_eq!(lock(&e.shared.0.queue).len(), 5);
    }
}
