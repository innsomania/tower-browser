//! Async actor that owns the Oxira core: tab manager, storage and the engine.
//!
//! [`Browser::start`] spawns one task that alone owns the [`TabManager`], the
//! [`Storage`] and the engine. Callers talk to it through the cloneable
//! [`BrowserHandle`]; engine events arrive through a [`ChannelSink`].
//!
//! The actor is a single task owning one SQLite connection and calls storage
//! synchronously; that is fine for M1 and keeps all state single-owner.

mod actor;
mod input;
mod search;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::sync::{mpsc, oneshot};

pub use core_storage::{BookmarkId, HistoryEntry, StorageError};
pub use core_tabs::{Lifecycle, TabError, TabId};
pub use engine_api::{BrowserEngine, EngineError, EventSink, Url};
pub use input::{resolve_input, resolve_input_for};
pub use search::{SearchChoice, SearchEngine, builtin_engines, default_engine, find, search_url};

use actor::Request;

/// Errors returned by the app core.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum AppError {
    /// A storage failure.
    #[error("storage: {0}")]
    Storage(#[from] StorageError),
    /// A tab operation failed.
    #[error("tab: {0}")]
    Tab(#[from] TabError),
    /// The engine rejected a command.
    #[error("engine: {0}")]
    Engine(#[from] EngineError),
    /// A custom search engine (or unknown built-in id) is not usable.
    #[error("invalid search engine: {0}")]
    InvalidSearchTemplate(String),
    /// The browser was shut down.
    #[error("browser is closed")]
    Closed,
}

/// Startup configuration.
#[derive(Clone)]
pub struct BrowserConfig {
    /// Directory holding the profile (`oxira.db` lives here).
    pub profile_dir: PathBuf,
    /// URL of the tab opened when there is no saved session.
    pub home_url: Url,
    /// Explicit search URL template; `{}` is replaced by the encoded query.
    /// Leave it at the default (DuckDuckGo) to use the stored engine choice
    /// (settings key `search.engine`, changed with
    /// [`BrowserHandle::set_search_engine`]). Any other value is an explicit
    /// caller choice and wins over the stored setting at start; it is not
    /// written to storage. An invalid template falls back to the default engine.
    pub search_template: String,
    /// Clock returning Unix milliseconds.
    pub clock: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl BrowserConfig {
    /// Defaults: home `about:blank`, DuckDuckGo search, system clock.
    #[must_use]
    pub fn new(profile_dir: PathBuf) -> Self {
        Self {
            profile_dir,
            home_url: input::about_blank(),
            search_template: "https://duckduckgo.com/?q={}".to_owned(),
            clock: Arc::new(system_millis),
        }
    }
}

fn system_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// What happened during startup.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StartReport {
    /// Number of tabs restored from the saved session.
    pub restored_tabs: usize,
    /// Backup path of a corrupt database that was replaced, if any.
    pub recovered_db: Option<PathBuf>,
}

/// Public view of one tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabInfo {
    /// Tab id.
    pub id: TabId,
    /// Current URL.
    pub url: Url,
    /// Page title (may be empty).
    pub title: String,
    /// Resource state.
    pub lifecycle: Lifecycle,
    /// Whether the tab is pinned.
    pub pinned: bool,
    /// Whether a load is in progress.
    pub loading: bool,
}

/// [`EventSink`] that forwards engine events into the actor's channel.
///
/// `emit` is synchronous and may be called from any thread.
pub struct ChannelSink {
    tx: mpsc::UnboundedSender<engine_api::EngineEvent>,
}

impl EventSink for ChannelSink {
    fn emit(&self, event: engine_api::EngineEvent) {
        // The receiver is gone only after shutdown; dropping events is correct then.
        let _ = self.tx.send(event);
    }
}

/// Entry point: starts the core actor.
pub struct Browser;

impl Browser {
    /// Open storage, build the engine, restore (or create) the session and
    /// spawn the actor task.
    ///
    /// # Errors
    /// [`AppError::Storage`] if the database cannot be opened or the session
    /// cannot be loaded or saved; [`AppError::Engine`] if the initial view
    /// commands fail.
    pub async fn start(
        config: BrowserConfig,
        engine_factory: impl FnOnce(Arc<dyn EventSink>) -> Arc<dyn BrowserEngine>,
    ) -> Result<(BrowserHandle, StartReport), AppError> {
        let (storage, open) = core_storage::Storage::open(&config.profile_dir.join("oxira.db"))?;
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let engine = engine_factory(Arc::new(ChannelSink { tx: ev_tx }));
        let (cmd_tx, cmd_rx) = mpsc::channel(64);
        let mut actor = actor::Actor::new(config, storage, engine, ev_rx, cmd_rx);
        let restored_tabs = actor.init()?;
        tokio::spawn(actor.run());
        Ok((
            BrowserHandle { tx: cmd_tx },
            StartReport {
                restored_tabs,
                recovered_db: open.recovered_from,
            },
        ))
    }
}

/// Cloneable handle to the running core; every method is a request/reply.
#[derive(Clone)]
pub struct BrowserHandle {
    tx: mpsc::Sender<Request>,
}

impl BrowserHandle {
    async fn call<T>(
        &self,
        make: impl FnOnce(oneshot::Sender<Result<T, AppError>>) -> Request,
    ) -> Result<T, AppError> {
        let (tx, rx) = oneshot::channel();
        self.tx.send(make(tx)).await.map_err(|_| AppError::Closed)?;
        rx.await.map_err(|_| AppError::Closed)?
    }

    /// Open a tab for `input` (URL, domain or search words).
    ///
    /// # Errors
    /// [`AppError`] on engine or storage failure, or [`AppError::Closed`].
    pub async fn open_tab(&self, input: &str, activate: bool) -> Result<TabId, AppError> {
        let input = input.to_owned();
        self.call(|reply| Request::Open {
            input,
            activate,
            reply,
        })
        .await
    }

    /// Close a tab.
    ///
    /// # Errors
    /// [`AppError`] on unknown tab, engine or storage failure, or closed core.
    pub async fn close_tab(&self, id: TabId) -> Result<(), AppError> {
        self.call(|reply| Request::Close { id, reply }).await
    }

    /// Activate a tab.
    ///
    /// # Errors
    /// [`AppError`] on unknown tab, engine or storage failure, or closed core.
    pub async fn activate(&self, id: TabId) -> Result<(), AppError> {
        self.call(|reply| Request::Activate { id, reply }).await
    }

    /// Navigate a tab to `input` (URL, domain or search words).
    ///
    /// # Errors
    /// [`AppError`] on unknown tab, engine or storage failure, or closed core.
    pub async fn navigate(&self, id: TabId, input: &str) -> Result<(), AppError> {
        let input = input.to_owned();
        self.call(|reply| Request::Navigate { id, input, reply })
            .await
    }

    /// Go back in the tab's history.
    ///
    /// # Errors
    /// [`AppError`] on unknown tab or engine failure, or closed core.
    pub async fn go_back(&self, id: TabId) -> Result<(), AppError> {
        self.call(|reply| Request::GoBack { id, reply }).await
    }

    /// Go forward in the tab's history.
    ///
    /// # Errors
    /// [`AppError`] on unknown tab or engine failure, or closed core.
    pub async fn go_forward(&self, id: TabId) -> Result<(), AppError> {
        self.call(|reply| Request::GoForward { id, reply }).await
    }

    /// Reload a tab.
    ///
    /// # Errors
    /// [`AppError`] on unknown tab or engine failure, or closed core.
    pub async fn reload(&self, id: TabId) -> Result<(), AppError> {
        self.call(|reply| Request::Reload { id, reply }).await
    }

    /// Freeze a background tab.
    ///
    /// # Errors
    /// [`AppError`] on unknown tab, invalid transition or engine failure.
    pub async fn freeze(&self, id: TabId) -> Result<(), AppError> {
        self.call(|reply| Request::Freeze { id, reply }).await
    }

    /// Discard a background or frozen tab.
    ///
    /// # Errors
    /// [`AppError`] on unknown tab, invalid transition or engine failure.
    pub async fn discard(&self, id: TabId) -> Result<(), AppError> {
        self.call(|reply| Request::Discard { id, reply }).await
    }

    /// All tabs in strip order.
    ///
    /// # Errors
    /// [`AppError::Closed`] after shutdown.
    pub async fn tabs(&self) -> Result<Vec<TabInfo>, AppError> {
        self.call(|reply| Request::Tabs { reply }).await
    }

    /// Search the history by url and title.
    ///
    /// # Errors
    /// [`AppError::Storage`] or [`AppError::Closed`].
    pub async fn search_history(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<HistoryEntry>, AppError> {
        let query = query.to_owned();
        self.call(|reply| Request::SearchHistory {
            query,
            limit,
            reply,
        })
        .await
    }

    /// Add a bookmark at the root level.
    ///
    /// # Errors
    /// [`AppError::Storage`] or [`AppError::Closed`].
    pub async fn add_bookmark(&self, title: &str, url: &Url) -> Result<BookmarkId, AppError> {
        let title = title.to_owned();
        let url = url.clone();
        self.call(|reply| Request::AddBookmark { title, url, reply })
            .await
    }

    /// All built-in search engines.
    #[must_use]
    pub fn search_engines(&self) -> Vec<SearchEngine> {
        builtin_engines().to_vec()
    }

    /// The current search engine.
    ///
    /// # Errors
    /// [`AppError::Closed`] after shutdown.
    pub async fn search_engine(&self) -> Result<SearchChoice, AppError> {
        self.call(|reply| Request::SearchEngine { reply }).await
    }

    /// Choose the search engine. It is validated, stored (key `search.engine`:
    /// a built-in id, or `custom:<name>|<template>`) and used at once by
    /// `open_tab` and `navigate`. On error the previous choice stays.
    ///
    /// # Errors
    /// [`AppError::InvalidSearchTemplate`] for an invalid choice,
    /// [`AppError::Storage`] if saving fails, or [`AppError::Closed`].
    pub async fn set_search_engine(&self, choice: SearchChoice) -> Result<(), AppError> {
        self.call(|reply| Request::SetSearchEngine { choice, reply })
            .await
    }

    /// Save the session and stop the actor; later calls return [`AppError::Closed`].
    ///
    /// # Errors
    /// [`AppError::Storage`] if the final save fails, or [`AppError::Closed`].
    pub async fn shutdown(&self) -> Result<(), AppError> {
        self.call(|reply| Request::Shutdown { reply }).await
    }
}
