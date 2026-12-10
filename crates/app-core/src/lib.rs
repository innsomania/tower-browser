//! Async actor that owns the Tower core: tab manager, storage and the engine.
//!
//! [`Browser::start`] spawns one task that alone owns the [`TabManager`], the
//! [`Storage`] and the engine. Callers talk to it through the cloneable
//! [`BrowserHandle`]; engine events arrive through a [`ChannelSink`].
//!
//! # Resource management
//!
//! The actor also reclaims memory. On a timer ([`BrowserConfig::resource_tick`],
//! default 5 s, missed ticks skipped) or on demand ([`BrowserHandle::run_resource_tick`])
//! it sends `RequestMemoryReport` to the engine. When the report arrives it is stored
//! ([`BrowserHandle::memory_report`]), a `core_resource::Snapshot` is built (tab
//! lifecycles, wall-clock last-use times, system memory from the configured source, the
//! current [`ResourceMode`]) and `core_resource::plan` decides which tabs to freeze or
//! discard. The actions are applied through the tab manager and the resulting engine
//! commands executed. The active tab is never touched; `core-resource` guarantees that.
//! A tab whose state changed in the meantime is skipped (noted on stderr). Lifecycle is
//! not persisted, so the session is not saved after a tick.
//!
//! # Windows
//!
//! The app has one tab strip per window ([`BrowserHandle::new_window`],
//! [`BrowserHandle::close_window`]); tab ids are unique across all of them.
//! The session stores every normal window with its tabs, active tab and pinned
//! flags and restores them all at start (a session saved before there were
//! windows is one window). A private window is never stored and leaves no
//! history; its engine views use an in-memory data store.
//!
//! A protected window is the opt-in "protected room": a private window plus
//! engine limits (no cookies, no permissions). It is only opened when the user
//! picks "Open link in protected window" in a link's context menu
//! (`EngineEvent::ProtectedViewRequested`), or with
//! [`BrowserHandle::new_protected_window`]. It opens on that link, not on the
//! home page, is never saved or remembered (no history, downloads refused, its
//! closed tabs are not kept) and everything is dropped when it closes. The app
//! has no extension system, and it neither saves nor fills passwords (see
//! "Passwords").
//!
//! # Passwords
//!
//! Logins are stored encrypted (AES-256-GCM, `core-passwords`); the key comes
//! from [`BrowserConfig::key_store`] and is loaded on the first password call
//! ([`BrowserHandle::save_login`], [`BrowserHandle::logins_for`],
//! [`BrowserHandle::login_password`]). Only `https` pages (and `http` on
//! `localhost`) save or fill, a login only fills its exact origin, private
//! windows may fill but never save, protected windows do neither. Passwords
//! are never logged and never written to disk in plain text.
//!
//! Pages reach the core through two engine events: `LoginFormSeen` (the page
//! has a login form; with saved logins for its origin the tab gets
//! [`TabInfo::logins_available`]) and `LoginSubmitted` (the tab gets a
//! [`TabInfo::login_offer`] unless the window is private or protected, or the
//! same login is already saved). The pending password lives in the actor's
//! memory only; [`BrowserHandle::save_login_offer`] stores it,
//! [`BrowserHandle::dismiss_login_offer`] drops it, and the offer also ends
//! when the tab closes or goes to another origin. Nothing is ever filled
//! without [`BrowserHandle::fill_login`], which the user triggers.
//!
//! # Site permissions
//!
//! A page's request for camera, microphone, location or notifications arrives
//! as an engine event. If every asked kind has a remembered decision the core
//! answers at once (a block wins); otherwise [`TabInfo::permission_prompt`]
//! shows it and [`BrowserHandle::answer_permission`] answers. A private window
//! remembers only in memory, only for itself, and ignores the profile's
//! decisions; a protected window always denies and never asks. The list is
//! [`BrowserHandle::site_permissions`].
//!
//! # History
//!
//! A normal window records a visit when a page finishes loading. The handle
//! pages through it ([`BrowserHandle::recent_history`]), deletes one page
//! ([`BrowserHandle::delete_history_url`]) and clears a time range
//! ([`BrowserHandle::clear_history`], [`HistoryRange`]). Private and protected
//! windows record nothing, so nothing of them can show up there.
//!
//! The actor is a single task owning one SQLite connection and calls storage
//! synchronously; that is fine for M1 and keeps all state single-owner.

mod actor;
mod history;
mod input;
mod privacy;
mod profile_db;
mod search;
mod settings;
mod suggest;
mod zoom;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::{mpsc, oneshot, watch};

pub use core_filters::{
    DangerSource, FilterList, ListOutcome, UpdateReport, default_danger_sources, default_lists,
    default_resources,
};
pub use core_import::{ChromiumKind, ImportError, Source as ImportSource};
#[cfg(target_os = "macos")]
pub use core_passwords::KeychainKeyStore;
pub use core_passwords::{Key, KeyStore, MemoryKeyStore, PasswordError};
pub use core_privacy::PrivacyMode;
pub use core_resource::{
    Action, FixedSource, ModeParams, ParseModeError, ResourceMode, SysinfoSource, SystemMemory,
    SystemMemorySource,
};
pub use core_storage::{
    Bookmark, BookmarkId, BookmarkKind, DownloadState, HistoryEntry, StorageError,
};
pub use core_tabs::{Lifecycle, TabError, TabId, WindowId};
pub use engine_api::{
    BrowserEngine, DownloadId, EngineError, EventSink, MemoryReport, PermissionKind, ProcessKind,
    ProcessMemory, Url, ViewId,
};
pub use history::HistoryRange;
pub use input::{input_is_address, resolve_input, resolve_input_for};
pub use search::{SearchChoice, SearchEngine, builtin_engines, default_engine, find, search_url};
pub use settings::{
    ACCENT_KEY, BAND_MOTION_KEY, MODE_KEY, NEWTAB_BLOCKED_KEY, NEWTAB_CLOCK_KEY, NEWTAB_CLOSED_KEY,
    NEWTAB_GLASS_KEY, NEWTAB_READING_KEY, NEWTAB_SHORTCUTS_KEY, NEWTAB_SPONSORED_KEY,
    NEWTAB_WALLPAPER_KEY, SUGGEST_KEY, SettingDef, SettingInfo, THEME_KEY, UPDATE_AUTO_CHECK_KEY,
    WALLPAPER_PRESETS, known_settings,
};
pub use suggest::{parse_suggestions, suggest_endpoint};
pub use zoom::{DEFAULT_PERCENT, STEPS as ZOOM_STEPS, ZoomAction, step_down, step_up};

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
    /// No window with this id is open.
    #[error("unknown window {0:?}")]
    UnknownWindow(WindowId),
    /// The engine rejected a command.
    #[error("engine: {0}")]
    Engine(#[from] EngineError),
    /// A custom search engine (or unknown built-in id) is not usable.
    #[error("invalid search engine: {0}")]
    InvalidSearchTemplate(String),
    /// A privacy setting (for example a host name) is not usable.
    #[error("invalid privacy setting: {0}")]
    InvalidPrivacy(String),
    /// Updating the filter lists could not even start.
    #[error("filters: {0}")]
    Filters(String),
    /// The downloads folder setting is unusable (for example a relative path).
    #[error("invalid downloads folder: {0}")]
    InvalidDownloadsDir(String),
    /// A download operation is not possible.
    #[error("download: {0}")]
    Download(String),
    /// The settings key is not a known setting.
    #[error("unknown setting: {0}")]
    UnknownSetting(String),
    /// The value is not valid for the settings key.
    #[error("invalid value for {key}: {reason}")]
    InvalidSetting {
        /// The settings key.
        key: String,
        /// Why the value was rejected.
        reason: String,
    },
    /// A protected window only opens `http` and `https` addresses.
    #[error("not a web address: {0}")]
    NotWebAddress(String),
    /// The page cannot be bookmarked (not a web or file page, or a protected window).
    #[error("cannot bookmark: {0}")]
    NotBookmarkable(String),
    /// The password key or a sealed password failed (for example the key
    /// store refused access).
    #[error("passwords: {0}")]
    Passwords(#[from] PasswordError),
    /// An import needs a normal window: a private or protected window never
    /// writes the normal profile.
    #[error("open a normal window to import")]
    ImportRefused,
    /// Reading the other browser's data failed.
    #[error("import: {0}")]
    Import(#[from] core_import::ImportError),
    /// The browser was shut down.
    #[error("browser is closed")]
    Closed,
}

/// Startup configuration.
#[derive(Clone)]
pub struct BrowserConfig {
    /// Directory holding the profile (`tower.db` lives here).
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
    /// Interval of the resource timer; `None` disables it (ticks then only run on demand
    /// through [`BrowserHandle::run_resource_tick`]).
    pub resource_tick: Option<Duration>,
    /// Creates the source of system memory figures, called once at start.
    /// Set it with [`BrowserConfig::with_memory_source`].
    pub memory_source: Arc<dyn Fn() -> Box<dyn SystemMemorySource> + Send + Sync>,
    /// Filter lists kept up to date in `<profile>/filters` (default: `EasyList`,
    /// `EasyPrivacy` and the uBlock Origin lists).
    pub filter_lists: Vec<FilterList>,
    /// Scriptlet resource file kept up to date next to the lists (default: the
    /// uBlock Origin resources). Tests that must not reach the network can point
    /// it at a local server.
    pub filter_resources: FilterList,
    /// Dangerous-site lists kept up to date in `<profile>/danger` (default: the open
    /// Phishing.Database list). Refreshed together with the filter lists; empty
    /// means only the built-in test site (`dangerous.tower.test`) is blocked.
    pub danger_sources: Vec<DangerSource>,
    /// Start one background `update_filters(false)` after startup (default `true`; the
    /// 24 h skip in the filter cache keeps it cheap). Startup itself never waits for the
    /// network.
    pub filter_auto_update: bool,
    /// Downloads folder override (for tests). When set it wins over the stored
    /// `downloads.dir` setting. Default `None`.
    pub downloads_dir: Option<PathBuf>,
    /// Where the password key lives. The default is a [`MemoryKeyStore`], so
    /// nothing touches the system keychain unless the caller passes a
    /// [`KeychainKeyStore`]. The key is loaded on the first password call,
    /// not at start. Set it with [`BrowserConfig::with_key_store`].
    pub key_store: Arc<dyn KeyStore>,
    /// The home folder other browsers' data is looked for in (importing).
    /// Defaults to `$HOME`; tests point it at a temporary folder. Set it with
    /// [`BrowserConfig::with_home_dir`].
    pub home_dir: PathBuf,
}

impl BrowserConfig {
    /// Defaults: home `about:blank`, DuckDuckGo search, system clock, a 5 s resource
    /// tick and the real system memory ([`SysinfoSource`]).
    #[must_use]
    pub fn new(profile_dir: PathBuf) -> Self {
        Self {
            profile_dir,
            home_url: input::about_blank(),
            search_template: "https://duckduckgo.com/?q={}".to_owned(),
            clock: Arc::new(system_millis),
            resource_tick: Some(Duration::from_secs(5)),
            memory_source: Arc::new(|| Box::new(SysinfoSource::new())),
            filter_lists: default_lists(),
            filter_resources: default_resources(),
            danger_sources: default_danger_sources(),
            filter_auto_update: true,
            downloads_dir: None,
            key_store: Arc::new(MemoryKeyStore::new()),
            home_dir: std::env::var_os("HOME")
                .map_or_else(|| PathBuf::from("/var/empty"), PathBuf::from),
        }
    }

    /// Look for other browsers' data below `home` instead of `$HOME`.
    #[must_use]
    pub fn with_home_dir(mut self, home: PathBuf) -> Self {
        self.home_dir = home;
        self
    }

    /// Use `store` for the password key (for example the macOS keychain).
    #[must_use]
    pub fn with_key_store(mut self, store: Arc<dyn KeyStore>) -> Self {
        self.key_store = store;
        self
    }

    /// Use `make` to create the system memory source (for example a [`FixedSource`] in
    /// tests).
    #[must_use]
    pub fn with_memory_source<S: SystemMemorySource + 'static>(
        mut self,
        make: impl Fn() -> S + Send + Sync + 'static,
    ) -> Self {
        self.memory_source = Arc::new(move || Box::new(make()));
        self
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

/// What the shield popover of one tab shows (in memory only, never stored).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShieldInfo {
    /// The tab's site (lowercase host); `None` for pages without one (`about:`, `file:`).
    pub host: Option<String>,
    /// Whether the tab is in a protected room (its privacy policy is fixed).
    pub protected: bool,
    /// Requests blocked since the tab's last top-level navigation.
    pub blocked_page: u64,
    /// Requests blocked since start.
    pub blocked_total: u64,
    /// The request hosts blocked most on this page, most first (see `top` of
    /// [`BrowserHandle::shield_info`]).
    pub top: Vec<(String, u64)>,
    /// The effective mode of the site; `None` without a host.
    pub mode: Option<PrivacyMode>,
    /// The mode of sites without an override.
    pub default_mode: PrivacyMode,
    /// The exact host has its own override.
    pub site_override: bool,
    /// Only a parent domain of the host has an override.
    pub inherited_override: bool,
}

/// Public view of one tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabInfo {
    /// The window the tab is in.
    pub window: WindowId,
    /// Whether that window is private (its tabs are never saved).
    pub private: bool,
    /// Whether that window is a protected room (also `private`).
    pub protected: bool,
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
    /// Load progress from 0 to 100 (memory only): 0 when a load starts, 100
    /// when it finishes; a stopped or failed load keeps its last value.
    pub progress: u8,
    /// Whether the tab can go back in its history.
    pub can_go_back: bool,
    /// Whether the tab can go forward in its history.
    pub can_go_forward: bool,
    /// Requests blocked since the tab's last top-level navigation (in memory only).
    pub blocked: u64,
    /// The page's icon, if the engine reported one for the current site (memory only).
    pub favicon: Option<engine_api::Favicon>,
    /// Zoom of the tab's site in percent (100 when never changed).
    pub zoom: u16,
    /// Result of the tab's find-in-page search, once the engine reported one.
    pub find: Option<FindStatus>,
    /// Whether the user muted the tab (memory only).
    pub muted: bool,
    /// Whether the page of this tab is in full screen (a video's full-screen
    /// button, `requestFullscreen()`). Only the active tab of a window can be
    /// in full screen: leaving the tab (switch, close) ends it, and the
    /// engine is told to make the page leave full screen.
    pub fullscreen: bool,
    /// Whether the tab's current address has a bookmark (the star is filled).
    pub bookmarked: bool,
    /// Whether the page showed a login form AND saved logins exist for its
    /// origin: the address pill offers the key button. Never true in a
    /// protected window. Reset when a new load starts or the origin changes
    /// (memory only).
    pub logins_available: bool,
    /// A login the user just submitted on this tab, waiting for "Save" or
    /// "Not now" (see [`BrowserHandle::save_login_offer`]). Never carries the
    /// password. Never set in a private or protected window.
    pub login_offer: Option<LoginOffer>,
    /// A page of this tab asks for a permission and waits for the user (see
    /// [`BrowserHandle::answer_permission`]). Only the first waiting request
    /// shows; the next one follows when it is answered. Never set in a
    /// protected window (everything is denied there).
    pub permission_prompt: Option<PermissionPrompt>,
}

/// A permission request the user is asked about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionPrompt {
    /// Id of the engine request (the answer uses the tab, not this).
    pub request_id: u64,
    /// The requesting origin (`https://example.com`), read by the engine.
    pub origin: String,
    /// What is asked for; never empty.
    pub kinds: Vec<PermissionKind>,
}

/// A remembered permission decision of the profile (for the settings list).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SitePermission {
    /// The origin the decision belongs to.
    pub origin: String,
    /// The permission.
    pub kind: PermissionKind,
    /// `true`: allowed; `false`: blocked.
    pub allow: bool,
}

/// A submitted login the app offers to save (or update). The password stays
/// inside the core; only the user's "Save" stores it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginOffer {
    /// The origin the login was typed on (`https://example.com`).
    pub origin: String,
    /// The user name (may be empty).
    pub username: String,
    /// True when this user name is already saved for the origin with another
    /// password ("Update password"); false for a new login ("Save password").
    pub update: bool,
}

/// A saved login offered for filling: the user name only, never the password.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginEntry {
    /// Storage id; [`BrowserHandle::login_password`] takes it.
    pub id: i64,
    /// The saved user name.
    pub username: String,
}

/// A saved login in the settings list: where it belongs and who it is for,
/// never the password.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginSummary {
    /// Storage id; [`BrowserHandle::delete_login`] takes it.
    pub id: i64,
    /// The origin (`https://example.com`).
    pub origin: String,
    /// The saved user name.
    pub username: String,
}

/// A closed tab that can be reopened (see [`BrowserHandle::closed_tabs`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClosedTabInfo {
    /// Identifies the entry for [`BrowserHandle::reopen_closed_entry`]; never reused
    /// within a run.
    pub id: u64,
    /// The address the tab had.
    pub url: url::Url,
    /// The page title when it was closed (may be empty).
    pub title: String,
    /// When it was closed, wall-clock Unix milliseconds ([`BrowserConfig::clock`]).
    pub closed_at_ms: i64,
}

/// Public view of one window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowInfo {
    /// Window id.
    pub id: WindowId,
    /// Whether the window is private (also true for a protected window).
    pub private: bool,
    /// Whether the window is a protected room.
    pub protected: bool,
    /// Number of tabs in it.
    pub tabs: usize,
}

/// Result of a find-in-page search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FindStatus {
    /// Number of matches in the page.
    pub count: u32,
    /// 1-based number of the selected match; 0 without matches.
    pub active: u32,
}

/// Public view of one download.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadInfo {
    /// Storage row id; the handle's download operations take it.
    pub row_id: i64,
    /// Download URL.
    pub url: String,
    /// File name chosen for the download.
    pub file_name: String,
    /// The final path once saved, else the `.part` path.
    pub path: Option<PathBuf>,
    /// Current state.
    pub state: DownloadState,
    /// Bytes received so far (live value while the download runs).
    pub received: u64,
    /// Total size in bytes, if known.
    pub total: Option<u64>,
    /// Error text, if any.
    pub error: Option<String>,
    /// Whether the download is active in this session (not only stored).
    pub live: bool,
}

/// What to bring over from another browser (see [`BrowserHandle::import`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImportWhat {
    /// Bookmarks (browsers only).
    pub bookmarks: bool,
    /// History (browsers only).
    pub history: bool,
    /// Passwords (a CSV file only).
    pub passwords: bool,
}

/// What an import added.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ImportReport {
    /// Bookmarks added.
    pub bookmarks: usize,
    /// History visits added.
    pub history: usize,
    /// Logins added.
    pub passwords: usize,
    /// Logins that existed with another password and were overwritten.
    pub passwords_updated: usize,
    /// Entries left out: not a web address, already there, or a row missing a
    /// value.
    pub skipped: usize,
}

/// How many history visits go to the actor in one request.
const IMPORT_VISIT_CHUNK: usize = 2000;
/// How many bookmarks or logins go to the actor in one request.
const IMPORT_CHUNK: usize = 500;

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
        // A database from before the product rename gets its new name first. On
        // failure nothing is opened, so no empty database can take its place.
        let database =
            profile_db::prepare(&config.profile_dir).map_err(core_storage::StorageError::Io)?;
        let (storage, open) = core_storage::Storage::open(&database)?;
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let engine = engine_factory(Arc::new(ChannelSink { tx: ev_tx }));
        let (cmd_tx, cmd_rx) = mpsc::channel(64);
        // Offline: only the compiled engine already on disk is read.
        let cache = core_filters::FilterCache::new(config.profile_dir.join("filters"));
        let loaded = tokio::task::spawn_blocking(move || cache.load_engine())
            .await
            .ok()
            .flatten();
        let privacy = Arc::new(loaded.unwrap_or_else(core_privacy::PrivacyEngine::empty));
        // The dangerous-site list also comes from the cache only.
        let danger_cache = core_filters::DangerCache::new(config.profile_dir.join("danger"));
        let sources = config.danger_sources.clone();
        let danger_list = tokio::task::spawn_blocking(move || danger_cache.load(&sources))
            .await
            .unwrap_or_default();
        let danger = Arc::new(privacy::DangerGuard::new(danger_list));
        let import_home = Arc::new(config.home_dir.clone());
        let mut actor = actor::Actor::new(config, storage, engine, privacy, danger, ev_rx, cmd_rx);
        let restored_tabs = actor.init()?;
        let tabs_rx = actor.watch_tabs();
        tokio::spawn(actor.run());
        Ok((
            BrowserHandle {
                tx: cmd_tx,
                tabs_rx,
                import_home,
            },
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
    tabs_rx: watch::Receiver<Vec<TabInfo>>,
    import_home: Arc<PathBuf>,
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

    /// Subscribe to tab changes. The receiver holds the current tab list (as
    /// [`BrowserHandle::tabs`] returns it) and is woken whenever that list
    /// changes, whether through a request or an engine event (title, url,
    /// loading, history flags, new tab requested). Nothing is polled; once the
    /// core stops, `changed()` returns an error.
    #[must_use]
    pub fn watch_tabs(&self) -> watch::Receiver<Vec<TabInfo>> {
        self.tabs_rx.clone()
    }

    /// Open a tab for `input` (URL, domain or search words) in the first
    /// normal window (the first window when only private ones are open).
    ///
    /// # Errors
    /// [`AppError`] on engine or storage failure, or [`AppError::Closed`].
    pub async fn open_tab(&self, input: &str, activate: bool) -> Result<TabId, AppError> {
        self.open(input, activate, None).await
    }

    /// Open a tab for `input` in `window` (a private window stays private).
    ///
    /// # Errors
    /// [`AppError::UnknownWindow`], or [`AppError`] on engine or storage
    /// failure, or [`AppError::Closed`].
    pub async fn open_tab_in(
        &self,
        window: WindowId,
        input: &str,
        activate: bool,
    ) -> Result<TabId, AppError> {
        self.open(input, activate, Some(window)).await
    }

    async fn open(
        &self,
        input: &str,
        activate: bool,
        window: Option<WindowId>,
    ) -> Result<TabId, AppError> {
        let input = input.to_owned();
        self.call(|reply| Request::Open {
            input,
            activate,
            window,
            reply,
        })
        .await
    }

    /// Open a new window with one blank tab. A `private` window keeps its
    /// cookies and cache in memory only and leaves no history, session entry
    /// or downloads-list entry; closing it drops all its data. Downloads from
    /// a private window are refused.
    ///
    /// # Errors
    /// [`AppError`] on engine or storage failure, or [`AppError::Closed`].
    pub async fn new_window(&self, private: bool) -> Result<WindowId, AppError> {
        self.call(|reply| Request::NewWindow { private, reply })
            .await
    }

    /// Open a protected window (the "protected room": private, plus no cookies
    /// and no permissions) whose first tab loads `url`. Only `http` and
    /// `https` addresses are accepted.
    ///
    /// # Errors
    /// [`AppError::NotWebAddress`] for any other scheme, [`AppError`] on
    /// engine failure, or [`AppError::Closed`].
    pub async fn new_protected_window(&self, url: Url) -> Result<WindowId, AppError> {
        self.call(|reply| Request::NewProtectedWindow { url, reply })
            .await
    }

    /// Close a window and all its tabs; other windows are untouched. Closing
    /// the last normal window keeps its tabs in the stored session (the next
    /// start restores them); closing any other normal window removes it from
    /// the session.
    ///
    /// # Errors
    /// [`AppError::UnknownWindow`], or [`AppError`] on engine or storage
    /// failure, or [`AppError::Closed`].
    pub async fn close_window(&self, window: WindowId) -> Result<(), AppError> {
        self.call(|reply| Request::CloseWindow { window, reply })
            .await
    }

    /// The open windows in the order they were opened.
    ///
    /// # Errors
    /// [`AppError::Closed`] after shutdown.
    pub async fn windows(&self) -> Result<Vec<WindowInfo>, AppError> {
        self.call(|reply| Request::Windows { reply }).await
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

    /// Stop the tab's load in progress.
    ///
    /// # Errors
    /// [`AppError`] on unknown tab or engine failure, or closed core.
    pub async fn stop(&self, id: TabId) -> Result<(), AppError> {
        self.call(|reply| Request::Stop { id, reply }).await
    }

    /// Search the tab's page for `text` (case-insensitive, all matches
    /// highlighted). `find_next` false starts a search; true continues the
    /// same text to the next (`forward`) or previous match. The result shows in
    /// [`TabInfo::find`]. An empty text ends the search like [`Self::stop_finding`].
    ///
    /// # Errors
    /// [`AppError`] on unknown tab or engine failure, or closed core.
    pub async fn find(
        &self,
        id: TabId,
        text: &str,
        forward: bool,
        find_next: bool,
    ) -> Result<(), AppError> {
        let text = text.to_owned();
        self.call(|reply| Request::Find {
            id,
            text,
            forward,
            find_next,
            reply,
        })
        .await
    }

    /// End the tab's search: highlights and [`TabInfo::find`] go away.
    ///
    /// # Errors
    /// [`AppError`] on unknown tab or engine failure, or closed core.
    pub async fn stop_finding(&self, id: TabId) -> Result<(), AppError> {
        self.call(|reply| Request::StopFinding { id, reply }).await
    }

    /// Print the tab's page: the system print dialog opens (it also offers
    /// "Save as PDF").
    ///
    /// # Errors
    /// [`AppError`] on unknown tab or engine failure, or closed core.
    pub async fn print(&self, id: TabId) -> Result<(), AppError> {
        self.call(|reply| Request::Print { id, reply }).await
    }

    /// Toggle the developer tools of the tab's page: they open in their own
    /// window, or close when they are open. In a protected window this does
    /// nothing and returns `Ok(())`: the protected room stays sealed.
    ///
    /// # Errors
    /// [`AppError`] on unknown tab or engine failure, or closed core.
    pub async fn toggle_dev_tools(&self, id: TabId) -> Result<(), AppError> {
        self.call(|reply| Request::ToggleDevTools { id, reply })
            .await
    }

    /// Change the zoom of the tab's site. Every tab on the same host follows,
    /// a page opened later on that host starts at that level, and the level is
    /// stored in the profile (setting `zoom.sites`, 100 % is not stored). A
    /// tab without a host (`about:blank`) has no zoom and ignores this.
    ///
    /// # Errors
    /// [`AppError`] on unknown tab, storage or engine failure, or closed core.
    pub async fn zoom(&self, id: TabId, action: ZoomAction) -> Result<(), AppError> {
        self.call(|reply| Request::Zoom { id, action, reply }).await
    }

    /// Reopen the most recently closed tab (the last 25 are kept) in the
    /// first normal window: same address, at its old place when possible,
    /// pinned as it was, and active. Every call goes one tab further back.
    /// `None` when nothing was closed.
    ///
    /// # Errors
    /// [`AppError`] on engine or storage failure, or closed core.
    pub async fn reopen_closed_tab(&self) -> Result<Option<TabId>, AppError> {
        self.call(|reply| Request::ReopenClosed {
            window: None,
            reply,
        })
        .await
    }

    /// Like [`Self::reopen_closed_tab`], into `window`. A private window only
    /// reopens tabs closed in private windows, a normal one only the others.
    ///
    /// # Errors
    /// [`AppError::UnknownWindow`], or [`AppError`] on engine or storage
    /// failure, or closed core.
    pub async fn reopen_closed_tab_in(&self, window: WindowId) -> Result<Option<TabId>, AppError> {
        self.call(|reply| Request::ReopenClosed {
            window: Some(window),
            reply,
        })
        .await
    }

    /// The tabs `window` could reopen, most recently closed first, at most `limit`:
    /// the same list ⌘⇧T walks back through (the last 25 closed tabs), filtered by
    /// the same rule as [`Self::reopen_closed_tab_in`] (a private window lists only
    /// tabs closed in private windows, a normal one only the others). A protected
    /// window lists none. Reads only.
    ///
    /// # Errors
    /// [`AppError::UnknownWindow`], or [`AppError::Closed`].
    pub async fn closed_tabs(
        &self,
        window: WindowId,
        limit: usize,
    ) -> Result<Vec<ClosedTabInfo>, AppError> {
        self.call(|reply| Request::ClosedTabs {
            window,
            limit,
            reply,
        })
        .await
    }

    /// Reopen the closed tab `entry` (a [`ClosedTabInfo::id`]) into `window`, the way
    /// [`Self::reopen_closed_tab_in`] does (old place, pinned as it was, active), but
    /// for that exact tab. `None` when it is not on this window's list any more
    /// (already reopened, forgotten, or closed in the other kind of window).
    ///
    /// # Errors
    /// [`AppError::UnknownWindow`], or [`AppError`] on engine or storage failure,
    /// or closed core.
    pub async fn reopen_closed_entry(
        &self,
        window: WindowId,
        entry: u64,
    ) -> Result<Option<TabId>, AppError> {
        self.call(|reply| Request::ReopenClosedEntry {
            window,
            entry,
            reply,
        })
        .await
    }

    /// Move a tab to `index` in the strip and save the order. Pinned tabs stay
    /// in the pinned block at the start and the others behind it, so the index
    /// is moved into the tab's own block.
    ///
    /// # Errors
    /// [`AppError`] on unknown tab or storage failure, or closed core.
    pub async fn move_tab(&self, id: TabId, index: usize) -> Result<(), AppError> {
        self.call(|reply| Request::MoveTab { id, index, reply })
            .await
    }

    /// Pin or unpin a tab and save it. A pinned tab goes behind the other
    /// pinned tabs; an unpinned one becomes the first of the rest.
    ///
    /// # Errors
    /// [`AppError`] on unknown tab or storage failure, or closed core.
    pub async fn set_pinned(&self, id: TabId, pinned: bool) -> Result<(), AppError> {
        self.call(|reply| Request::SetPinned { id, pinned, reply })
            .await
    }

    /// Make the page of a tab leave full screen (see [`TabInfo::fullscreen`]);
    /// does nothing when the tab is not in full screen.
    ///
    /// # Errors
    /// [`AppError`] on unknown tab or engine failure, or closed core.
    pub async fn exit_fullscreen(&self, id: TabId) -> Result<(), AppError> {
        self.call(|reply| Request::ExitFullscreen { id, reply })
            .await
    }

    /// Mute or unmute the sound of a tab (not saved: a restart unmutes).
    ///
    /// # Errors
    /// [`AppError`] on unknown tab or engine failure, or closed core.
    pub async fn set_muted(&self, id: TabId, muted: bool) -> Result<(), AppError> {
        self.call(|reply| Request::SetMuted { id, muted, reply })
            .await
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

    /// The history, most recently visited page first: at most `limit` pages
    /// after skipping the first `offset` (page through it by adding `limit` to
    /// `offset`). Private and protected windows never write to it; the shell
    /// does not show it in those windows.
    ///
    /// # Errors
    /// [`AppError::Storage`] or [`AppError::Closed`].
    pub async fn recent_history(
        &self,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<HistoryEntry>, AppError> {
        self.call(|reply| Request::RecentHistory {
            limit,
            offset,
            reply,
        })
        .await
    }

    /// The `limit` most visited sites of the history (see `Storage::top_sites`): one
    /// entry per host, `url` its home page, `visit_count` the visits of all its pages,
    /// most visited first; only `http` and `https` pages count. Reads only.
    ///
    /// # Errors
    /// [`AppError::Storage`] or [`AppError::Closed`].
    pub async fn top_sites(&self, limit: usize) -> Result<Vec<HistoryEntry>, AppError> {
        self.call(|reply| Request::TopSites { limit, reply }).await
    }

    /// Remove one page and all its visits from the history. An address that
    /// is not in the history is ignored.
    ///
    /// # Errors
    /// [`AppError::Storage`] or [`AppError::Closed`].
    pub async fn delete_history_url(&self, url: &Url) -> Result<(), AppError> {
        let url = url.clone();
        self.call(|reply| Request::DeleteHistoryUrl { url, reply })
            .await
    }

    /// Clear the visits of `range`; pages left without a visit disappear and
    /// the others keep their remaining visits. The range is measured from the
    /// actor's clock ([`BrowserConfig::clock`]); `utc_offset_ms` is the local
    /// time zone's offset from UTC, used by [`HistoryRange::Today`] (see
    /// [`HistoryRange::bounds`]).
    ///
    /// # Errors
    /// [`AppError::Storage`] or [`AppError::Closed`].
    pub async fn clear_history(
        &self,
        range: HistoryRange,
        utc_offset_ms: i64,
    ) -> Result<(), AppError> {
        self.call(|reply| Request::ClearHistory {
            range,
            utc_offset_ms,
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

    /// The star of a tab (Cmd+D): bookmarks the tab's page at the root level,
    /// or removes every bookmark with that exact address when it already has
    /// one. Returns whether the page is bookmarked afterwards. The tab's
    /// [`TabInfo::bookmarked`] follows.
    ///
    /// Only `http`, `https` and `file` pages qualify; a private window may
    /// bookmark, a protected window is refused and writes nothing.
    ///
    /// # Errors
    /// [`AppError::NotBookmarkable`], [`AppError::Tab`], [`AppError::Storage`]
    /// or [`AppError::Closed`].
    pub async fn toggle_bookmark(&self, tab: TabId) -> Result<bool, AppError> {
        self.call(|reply| Request::ToggleBookmark { id: tab, reply })
            .await
    }

    /// All bookmarks (folders skipped, nesting flattened), newest first.
    ///
    /// # Errors
    /// [`AppError::Storage`] or [`AppError::Closed`].
    pub async fn bookmarks(&self) -> Result<Vec<Bookmark>, AppError> {
        self.call(|reply| Request::Bookmarks { reply }).await
    }

    /// Bookmarks whose title or address contains `query` (case-insensitive),
    /// newest first, at most `limit`.
    ///
    /// # Errors
    /// [`AppError::Storage`] or [`AppError::Closed`].
    pub async fn search_bookmarks(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<Bookmark>, AppError> {
        let query = query.to_owned();
        self.call(|reply| Request::SearchBookmarks {
            query,
            limit,
            reply,
        })
        .await
    }

    /// The browsers found on this Mac that data can be imported from, in the
    /// order Chrome, Edge, Brave, Arc, Vivaldi, Safari, Firefox. A password
    /// CSV file is not listed (it is chosen by the user).
    pub async fn import_sources(&self) -> Vec<ImportSource> {
        let home = Arc::clone(&self.import_home);
        tokio::task::spawn_blocking(move || core_import::detect(&home))
            .await
            .unwrap_or_default()
    }

    /// Imports from `source` into the normal profile, called from a window
    /// that holds `view`.
    ///
    /// - Bookmarks go into the root folder `Imported from <Browser>`, keeping
    ///   the source's folders; an address that is already bookmarked anywhere
    ///   is skipped, so a second import adds nothing.
    /// - History keeps the original visit times (at most the newest 50,000
    ///   visits); a visit already stored is skipped.
    /// - Passwords come from a [`ImportSource::PasswordCsv`] file and are
    ///   sealed like logins saved from a page. A login that exists with the
    ///   same password is left alone; with another one it is overwritten.
    ///
    /// Files are read on a blocking thread, then written in small batches, so
    /// the core stays responsive. Everything is read before anything is
    /// written, so a failed read changes nothing. Passwords and file contents
    /// are never logged.
    ///
    /// # Errors
    /// [`AppError::ImportRefused`] from a private or protected window,
    /// [`AppError::Tab`] for an unknown view, [`AppError::Import`] when the
    /// data cannot be read (`ImportError::NeedsFullDiskAccess` for protected
    /// Safari files), [`AppError::Passwords`], [`AppError::Storage`] or
    /// [`AppError::Closed`].
    pub async fn import(
        &self,
        view: ViewId,
        source: ImportSource,
        what: ImportWhat,
    ) -> Result<ImportReport, AppError> {
        self.call(|reply| Request::ImportCheck { view, reply })
            .await?;
        let home = Arc::clone(&self.import_home);
        let read_source = source.clone();
        let read = tokio::task::spawn_blocking(move || {
            let bookmarks = if what.bookmarks {
                Some(core_import::read_bookmarks(&read_source, &home)?)
            } else {
                None
            };
            let history = if what.history {
                Some(core_import::read_history(&read_source, &home)?)
            } else {
                None
            };
            let logins = if what.passwords {
                Some(core_import::read_logins(&read_source)?)
            } else {
                None
            };
            Ok::<_, core_import::ImportError>((bookmarks, history, logins))
        })
        .await
        .map_err(|_| AppError::Closed)??;
        let (bookmarks, history, logins) = read;
        let mut report = ImportReport::default();
        if let Some(found) = bookmarks {
            report.skipped += found.skipped;
            let folder = format!("Imported from {}", source.name());
            for chunk in found.items.chunks(IMPORT_CHUNK) {
                let items = chunk.to_vec();
                let folder = folder.clone();
                let (added, skipped) = self
                    .call(|reply| Request::ImportBookmarks {
                        view,
                        folder,
                        items,
                        reply,
                    })
                    .await?;
                report.bookmarks += added;
                report.skipped += skipped;
            }
        }
        if let Some(found) = history {
            report.skipped += found.skipped;
            for chunk in found.items.chunks(IMPORT_VISIT_CHUNK) {
                let items = chunk.to_vec();
                let (added, skipped) = self
                    .call(|reply| Request::ImportVisits { view, items, reply })
                    .await?;
                report.history += added;
                report.skipped += skipped;
            }
        }
        if let Some(found) = logins {
            report.skipped += found.skipped;
            for chunk in found.items.chunks(IMPORT_CHUNK) {
                let items = chunk.to_vec();
                let (added, updated, skipped) = self
                    .call(|reply| Request::ImportLogins { view, items, reply })
                    .await?;
                report.passwords += added;
                report.passwords_updated += updated;
                report.skipped += skipped;
            }
        }
        Ok(report)
    }

    /// Saves a login typed on the page of `view` at `url`, encrypted with the
    /// password key (the key is loaded on this first call). The same origin and
    /// user name replace the earlier password. Returns `Ok(true)` when saved
    /// and `Ok(false)`, writing nothing, when it is refused: a private or
    /// protected window, an address that is not `https` (or `http` on
    /// `localhost` / `127.0.0.1`), or an empty password. The password is never
    /// logged.
    ///
    /// # Errors
    /// [`AppError::Tab`] for an unknown view, [`AppError::Passwords`] if the key
    /// is unavailable, [`AppError::Storage`] or [`AppError::Closed`].
    pub async fn save_login(
        &self,
        view: ViewId,
        url: &str,
        username: &str,
        password: &str,
    ) -> Result<bool, AppError> {
        let (url, username, password) = (url.to_owned(), username.to_owned(), password.to_owned());
        self.call(|reply| Request::SaveLogin {
            view,
            url,
            username,
            password,
            reply,
        })
        .await
    }

    /// The saved user names that can fill the page of `view` at `url` (exact
    /// origin match), newest first, without passwords. A protected view gets an
    /// empty list; a private view may read. Rows that no longer decrypt (for
    /// example after the keychain item was reset) are skipped and noted on
    /// stderr without their content.
    ///
    /// # Errors
    /// [`AppError::Tab`] for an unknown view, [`AppError::Passwords`] if the key
    /// is unavailable, [`AppError::Storage`] or [`AppError::Closed`].
    pub async fn logins_for(&self, view: ViewId, url: &str) -> Result<Vec<LoginEntry>, AppError> {
        let url = url.to_owned();
        self.call(|reply| Request::LoginsFor { view, url, reply })
            .await
    }

    /// The password of login `id` for the page of `view` at `url`: only when the
    /// login was saved for exactly that page's origin (otherwise, and for a
    /// protected view, `None`). A successful read records the use time. The
    /// password is never logged.
    ///
    /// # Errors
    /// [`AppError::Tab`] for an unknown view, [`AppError::Passwords`] if the key
    /// is unavailable, [`AppError::Storage`] or [`AppError::Closed`].
    pub async fn login_password(
        &self,
        view: ViewId,
        id: i64,
        url: &str,
    ) -> Result<Option<String>, AppError> {
        let url = url.to_owned();
        self.call(|reply| Request::LoginPassword {
            view,
            id,
            url,
            reply,
        })
        .await
    }

    /// Stores the login offered on tab `id` ([`TabInfo::login_offer`]) and
    /// clears the offer. `Ok(false)` (and the offer is dropped) when it cannot
    /// be saved or there is no offer.
    ///
    /// # Errors
    /// [`AppError::Tab`] for an unknown tab, [`AppError::Passwords`] if the key
    /// is unavailable, [`AppError::Storage`] or [`AppError::Closed`].
    pub async fn save_login_offer(&self, id: TabId) -> Result<bool, AppError> {
        self.call(|reply| Request::SaveLoginOffer { id, reply })
            .await
    }

    /// Drops the login offered on tab `id` without saving ("Not now").
    ///
    /// # Errors
    /// [`AppError::Closed`] when the core is shut down.
    pub async fn dismiss_login_offer(&self, id: TabId) -> Result<(), AppError> {
        self.call(|reply| Request::DismissLoginOffer { id, reply })
            .await
    }

    /// Answers the permission prompt of tab `id` ([`TabInfo::permission_prompt`]):
    /// `allow` grants exactly what the page asked for, else it is denied. With
    /// `remember` the decision is kept for every asked kind: in the profile for
    /// a normal window, in memory until the window closes for a private one
    /// (a private window starts with no decisions and never reads the
    /// profile's). A tab without a prompt is ignored. The next waiting request
    /// of the tab then shows, unless the new decision already settles it.
    ///
    /// # Errors
    /// [`AppError::Tab`] for an unknown tab, [`AppError::Storage`] when the
    /// decision could not be stored (the page was still answered), or
    /// [`AppError::Closed`].
    pub async fn answer_permission(
        &self,
        id: TabId,
        allow: bool,
        remember: bool,
    ) -> Result<(), AppError> {
        self.call(|reply| Request::AnswerPermission {
            id,
            allow,
            remember,
            reply,
        })
        .await
    }

    /// Every remembered permission decision of the profile, by origin.
    ///
    /// # Errors
    /// [`AppError::Storage`] or [`AppError::Closed`].
    pub async fn site_permissions(&self) -> Result<Vec<SitePermission>, AppError> {
        self.call(|reply| Request::SitePermissions { reply }).await
    }

    /// Forgets the remembered decision for `origin` and `kind`: the site asks
    /// again next time.
    ///
    /// # Errors
    /// [`AppError::Storage`] or [`AppError::Closed`].
    pub async fn reset_site_permission(
        &self,
        origin: &str,
        kind: PermissionKind,
    ) -> Result<(), AppError> {
        self.call(|reply| Request::ResetSitePermission {
            origin: origin.to_owned(),
            kind,
            reply,
        })
        .await
    }

    /// Forgets every remembered decision for `origin`.
    ///
    /// # Errors
    /// [`AppError::Storage`] or [`AppError::Closed`].
    pub async fn reset_site_permissions(&self, origin: &str) -> Result<(), AppError> {
        self.call(|reply| Request::ResetSitePermissions {
            origin: origin.to_owned(),
            reply,
        })
        .await
    }

    /// Fills saved login `login_id` into the page of tab `id`: the password is
    /// read only when the login belongs to the tab's current origin, and the
    /// engine fills only if the page still has that origin. `Ok(false)`
    /// when it is refused (protected window, other origin, unknown login,
    /// address that is not fillable). The form is never submitted.
    ///
    /// # Errors
    /// [`AppError::Tab`] for an unknown tab, [`AppError::Passwords`] if the key
    /// is unavailable, [`AppError::Storage`], [`AppError::Engine`] or
    /// [`AppError::Closed`].
    pub async fn fill_login(&self, id: TabId, login_id: i64) -> Result<bool, AppError> {
        self.call(|reply| Request::FillLogin {
            id,
            login_id,
            reply,
        })
        .await
    }

    /// Every saved login (origin and user name, no password), newest first,
    /// for a settings list. Does not load the key.
    ///
    /// # Errors
    /// [`AppError::Storage`] or [`AppError::Closed`].
    pub async fn saved_logins(&self) -> Result<Vec<LoginSummary>, AppError> {
        self.call(|reply| Request::SavedLogins { reply }).await
    }

    /// Deletes a saved login; an unknown id is not an error.
    ///
    /// # Errors
    /// [`AppError::Storage`] or [`AppError::Closed`].
    pub async fn delete_login(&self, id: i64) -> Result<(), AppError> {
        self.call(|reply| Request::DeleteLogin { id, reply }).await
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

    /// The current resource mode (settings key `resource.mode`; Balanced when missing
    /// or invalid).
    ///
    /// # Errors
    /// [`AppError::Closed`] after shutdown.
    pub async fn resource_mode(&self) -> Result<ResourceMode, AppError> {
        self.call(|reply| Request::ResourceMode { reply }).await
    }

    /// Choose the resource mode. It is stored first; the in-memory mode changes only
    /// if saving succeeded.
    ///
    /// # Errors
    /// [`AppError::Storage`] if saving fails, or [`AppError::Closed`].
    pub async fn set_resource_mode(&self, mode: ResourceMode) -> Result<(), AppError> {
        self.call(|reply| Request::SetResourceMode { mode, reply })
            .await
    }

    /// The last memory report received from the engine, if any.
    ///
    /// # Errors
    /// [`AppError::Closed`] after shutdown.
    pub async fn memory_report(&self) -> Result<Option<MemoryReport>, AppError> {
        self.call(|reply| Request::MemoryReport { reply }).await
    }

    /// Request a memory report, plan and apply the resulting actions now. Returns the
    /// actions that were applied (empty if no report arrived synchronously).
    ///
    /// # Errors
    /// [`AppError::Engine`] if the report request fails, or [`AppError::Closed`].
    pub async fn run_resource_tick(&self) -> Result<Vec<Action>, AppError> {
        self.call(|reply| Request::ResourceTick { reply }).await
    }

    /// The privacy mode of `host` (the default mode for `None`). For a host this is the
    /// effective mode: the override with the longest matching suffix, else the default.
    ///
    /// # Errors
    /// [`AppError::Closed`] after shutdown.
    pub async fn privacy_mode(&self, host: Option<&str>) -> Result<PrivacyMode, AppError> {
        let host = host.map(str::to_owned);
        self.call(|reply| Request::PrivacyMode { host, reply })
            .await
    }

    /// Set the default mode (`None`) or the override of `host`. It is stored first
    /// (`privacy.default` / `privacy.sites`), then applied to the live engine.
    ///
    /// # Errors
    /// [`AppError::InvalidPrivacy`] for an unusable host, [`AppError::Storage`] if saving
    /// fails (nothing changes then), or [`AppError::Closed`].
    pub async fn set_privacy_mode(
        &self,
        host: Option<&str>,
        mode: PrivacyMode,
    ) -> Result<(), AppError> {
        let host = host.map(str::to_owned);
        self.call(|reply| Request::SetPrivacyMode { host, mode, reply })
            .await
    }

    /// Remove the override of exactly `host` (no error if there is none).
    ///
    /// # Errors
    /// [`AppError::InvalidPrivacy`], [`AppError::Storage`] or [`AppError::Closed`].
    pub async fn clear_privacy_mode(&self, host: &str) -> Result<(), AppError> {
        let host = host.to_owned();
        self.call(|reply| Request::ClearPrivacyMode { host, reply })
            .await
    }

    /// Every per-site override, sorted by host.
    ///
    /// # Errors
    /// [`AppError::Closed`] after shutdown.
    pub async fn privacy_overrides(&self) -> Result<Vec<(String, PrivacyMode)>, AppError> {
        self.call(|reply| Request::PrivacyOverrides { reply }).await
    }

    /// Every known setting with its current value and default.
    ///
    /// # Errors
    /// [`AppError::Storage`] or [`AppError::Closed`].
    pub async fn list_settings(&self) -> Result<Vec<SettingInfo>, AppError> {
        self.call(|reply| Request::ListSettings { reply }).await
    }

    /// One known setting with its current value.
    ///
    /// # Errors
    /// [`AppError::UnknownSetting`], [`AppError::Storage`] or [`AppError::Closed`].
    pub async fn get_setting(&self, key: &str) -> Result<SettingInfo, AppError> {
        let key = key.to_owned();
        self.call(|reply| Request::GetSetting { key, reply }).await
    }

    /// Validate and store a setting, and apply it to the running browser. The value is
    /// stored in canonical form (for example site overrides sorted by host).
    ///
    /// # Errors
    /// [`AppError::UnknownSetting`] for an unknown key, [`AppError::InvalidSetting`] for a
    /// value the key does not accept (nothing changes), [`AppError::Storage`] or
    /// [`AppError::Closed`].
    pub async fn set_setting(&self, key: &str, value: &str) -> Result<SettingInfo, AppError> {
        let (key, value) = (key.to_owned(), value.to_owned());
        self.call(|reply| Request::SetSetting { key, value, reply })
            .await
    }

    /// Reset a setting to its default and apply it to the running browser.
    ///
    /// # Errors
    /// [`AppError::UnknownSetting`], [`AppError::Storage`] or [`AppError::Closed`].
    pub async fn reset_setting(&self, key: &str) -> Result<SettingInfo, AppError> {
        let key = key.to_owned();
        self.call(|reply| Request::ResetSetting { key, reply })
            .await
    }

    /// Blocked requests: the total since start and the count of each tab in strip order.
    /// In memory only; never stored or sent anywhere.
    ///
    /// # Errors
    /// [`AppError::Closed`] after shutdown.
    pub async fn blocked_counts(&self) -> Result<(u64, Vec<(TabId, u64)>), AppError> {
        self.call(|reply| Request::BlockedCounts { reply }).await
    }

    /// The shield popover data of `tab`: counts, the `top` most-blocked request hosts
    /// of its page, and the effective privacy mode of its site. Modes are shared by
    /// normal and private windows (one per-site table); a protected tab reports
    /// `protected` and its mode is not changed by the UI.
    ///
    /// # Errors
    /// [`AppError::Tab`] for an unknown tab, or [`AppError::Closed`].
    pub async fn shield_info(&self, tab: TabId, top: usize) -> Result<ShieldInfo, AppError> {
        self.call(|reply| Request::ShieldInfo { tab, top, reply })
            .await
    }

    /// Update the configured filter lists ([`BrowserConfig::filter_lists`]) and, when the
    /// compiled engine was rebuilt, swap it into the live engine (site modes and counters
    /// are kept). The download runs in its own task; the actor keeps serving requests.
    /// `force` ignores the 24 h skip.
    ///
    /// # Errors
    /// [`AppError::Filters`] if the HTTP client cannot be built, or [`AppError::Closed`].
    pub async fn update_filters(&self, force: bool) -> Result<UpdateReport, AppError> {
        self.call(|reply| Request::UpdateFilters { force, reply })
            .await
    }

    /// Stored downloads, newest first (at most `limit`). Active downloads show
    /// their live progress.
    ///
    /// # Errors
    /// [`AppError::Storage`] or [`AppError::Closed`].
    pub async fn downloads(&self, limit: usize) -> Result<Vec<DownloadInfo>, AppError> {
        self.call(|reply| Request::Downloads { limit, reply }).await
    }

    /// Start downloading `url` (like "save link as").
    ///
    /// # Errors
    /// [`AppError::Download`] if the engine refuses at once, [`AppError::Engine`]
    /// or [`AppError::Closed`].
    pub async fn start_download(&self, url: &Url) -> Result<(), AppError> {
        let url = url.clone();
        self.call(|reply| Request::StartDownload { url, reply })
            .await
    }

    /// Pause the live download with storage row `row`.
    ///
    /// # Errors
    /// [`AppError::Download`] if it is not active in this session.
    pub async fn pause_download(&self, row: i64) -> Result<(), AppError> {
        self.call(|reply| Request::PauseDownload { row, reply })
            .await
    }

    /// Resume a download. A live one continues; an interrupted one from an
    /// earlier session restarts from the beginning as a new download (the old
    /// row becomes cancelled and its part file is deleted).
    ///
    /// # Errors
    /// [`AppError::Download`] if the row is unknown or cannot be resumed.
    pub async fn resume_download(&self, row: i64) -> Result<(), AppError> {
        self.call(|reply| Request::ResumeDownload { row, reply })
            .await
    }

    /// Cancel a download and delete its part file.
    ///
    /// # Errors
    /// [`AppError::Download`] if the row is unknown or already ended.
    pub async fn cancel_download(&self, row: i64) -> Result<(), AppError> {
        self.call(|reply| Request::CancelDownload { row, reply })
            .await
    }

    /// The folder downloads are saved to (settings key `downloads.dir`; default
    /// `~/Downloads`, else `<profile>/downloads`). It is created when the first
    /// download starts.
    ///
    /// # Errors
    /// [`AppError::Closed`] after shutdown.
    pub async fn downloads_dir(&self) -> Result<PathBuf, AppError> {
        self.call(|reply| Request::DownloadsDir { reply }).await
    }

    /// Store the downloads folder.
    ///
    /// # Errors
    /// [`AppError::InvalidDownloadsDir`] for a relative path, [`AppError::Storage`]
    /// if saving fails, or [`AppError::Closed`].
    pub async fn set_downloads_dir(&self, path: &Path) -> Result<(), AppError> {
        let path = path.to_path_buf();
        self.call(|reply| Request::SetDownloadsDir { path, reply })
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
