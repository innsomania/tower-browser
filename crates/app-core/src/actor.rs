//! The actor task: sole owner of the tab manager, storage and engine.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

use core_filters::{DangerCache, FilterCache, UpdateReport};
use core_privacy::{PrivacyEngine, PrivacyMode, clean_url};
use core_resource::{Action, ResourceMode, Snapshot, SystemMemorySource, TabState, plan};
use core_storage::{Bookmark, BookmarkId, HistoryEntry, Storage};
use core_tabs::{Lifecycle, TabError, TabId, TabManager, WindowId};
use engine_api::{
    BrowserEngine, EngineCommand, EngineError, EngineEvent, MemoryReport, PermissionKind, Url,
    ViewId,
};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Interval, MissedTickBehavior};

use crate::input::resolve_input_for;
use crate::privacy::{self, DEFAULT_KEY, SITES_KEY};
use crate::search::{DEFAULT_TEMPLATE, SearchChoice, builtin_engines, search_url};
use crate::settings::{self, SettingInfo};
use crate::zoom::{self, SiteZoom, ZoomAction};
use crate::{
    AppError, BrowserConfig, DownloadInfo, FindStatus, LoginEntry, LoginSummary, SitePermission,
    TabInfo, WindowInfo,
};

mod downloads;
mod import;
mod passwords;
mod permissions;
mod windows;

use windows::Windows;

/// Settings key holding the chosen search engine.
pub(crate) const SEARCH_KEY: &str = "search.engine";

/// Settings key holding the resource mode.
pub(crate) const RESOURCE_KEY: &str = "resource.mode";

/// Settings key holding the downloads folder (an absolute path).
pub(crate) const DOWNLOADS_KEY: &str = "downloads.dir";

/// How many closed tabs ⌘⇧T can walk back through.
pub(crate) const CLOSED_LIMIT: usize = 25;

/// A tab that was closed, kept so it can be reopened.
#[derive(Clone, Debug)]
struct ClosedTab {
    /// Unique among the closed tabs of this run (never reused).
    id: u64,
    /// The page title when it was closed (may be empty).
    title: String,
    /// Wall-clock Unix ms when it was closed.
    closed_at: i64,
    url: Url,
    index: usize,
    pinned: bool,
    /// Closed in a private window: only a private window reopens it (and it is
    /// forgotten when the last private window closes).
    private: bool,
}

type Reply<T> = oneshot::Sender<Result<T, AppError>>;

/// A request from a [`crate::BrowserHandle`] to the actor.
pub(crate) enum Request {
    Open {
        input: String,
        activate: bool,
        window: Option<WindowId>,
        reply: Reply<TabId>,
    },
    NewWindow {
        private: bool,
        reply: Reply<WindowId>,
    },
    NewProtectedWindow {
        url: Url,
        reply: Reply<WindowId>,
    },
    CloseWindow {
        window: WindowId,
        reply: Reply<()>,
    },
    Windows {
        reply: Reply<Vec<WindowInfo>>,
    },
    Close {
        id: TabId,
        reply: Reply<()>,
    },
    Activate {
        id: TabId,
        reply: Reply<()>,
    },
    Navigate {
        id: TabId,
        input: String,
        reply: Reply<()>,
    },
    GoBack {
        id: TabId,
        reply: Reply<()>,
    },
    GoForward {
        id: TabId,
        reply: Reply<()>,
    },
    Reload {
        id: TabId,
        reply: Reply<()>,
    },
    Stop {
        id: TabId,
        reply: Reply<()>,
    },
    Find {
        id: TabId,
        text: String,
        forward: bool,
        find_next: bool,
        reply: Reply<()>,
    },
    StopFinding {
        id: TabId,
        reply: Reply<()>,
    },
    Print {
        id: TabId,
        reply: Reply<()>,
    },
    ToggleDevTools {
        id: TabId,
        reply: Reply<()>,
    },
    Zoom {
        id: TabId,
        action: ZoomAction,
        reply: Reply<()>,
    },
    ReopenClosed {
        window: Option<WindowId>,
        reply: Reply<Option<TabId>>,
    },
    ClosedTabs {
        window: WindowId,
        limit: usize,
        reply: Reply<Vec<crate::ClosedTabInfo>>,
    },
    ReopenClosedEntry {
        window: WindowId,
        entry: u64,
        reply: Reply<Option<TabId>>,
    },
    TopSites {
        limit: usize,
        reply: Reply<Vec<HistoryEntry>>,
    },
    MoveTab {
        id: TabId,
        index: usize,
        reply: Reply<()>,
    },
    SetPinned {
        id: TabId,
        pinned: bool,
        reply: Reply<()>,
    },
    SetMuted {
        id: TabId,
        muted: bool,
        reply: Reply<()>,
    },
    ExitFullscreen {
        id: TabId,
        reply: Reply<()>,
    },
    Freeze {
        id: TabId,
        reply: Reply<()>,
    },
    Discard {
        id: TabId,
        reply: Reply<()>,
    },
    Tabs {
        reply: Reply<Vec<TabInfo>>,
    },
    SearchHistory {
        query: String,
        limit: usize,
        reply: Reply<Vec<HistoryEntry>>,
    },
    RecentHistory {
        limit: usize,
        offset: usize,
        reply: Reply<Vec<HistoryEntry>>,
    },
    DeleteHistoryUrl {
        url: Url,
        reply: Reply<()>,
    },
    ClearHistory {
        range: crate::HistoryRange,
        utc_offset_ms: i64,
        reply: Reply<()>,
    },
    AddBookmark {
        title: String,
        url: Url,
        reply: Reply<BookmarkId>,
    },
    ToggleBookmark {
        id: TabId,
        reply: Reply<bool>,
    },
    Bookmarks {
        reply: Reply<Vec<Bookmark>>,
    },
    SearchBookmarks {
        query: String,
        limit: usize,
        reply: Reply<Vec<Bookmark>>,
    },
    ImportCheck {
        view: ViewId,
        reply: Reply<()>,
    },
    ImportBookmarks {
        view: ViewId,
        folder: String,
        items: Vec<core_import::ImportedBookmark>,
        reply: Reply<(usize, usize)>,
    },
    ImportVisits {
        view: ViewId,
        items: Vec<core_import::ImportedVisit>,
        reply: Reply<(usize, usize)>,
    },
    ImportLogins {
        view: ViewId,
        items: Vec<core_import::ImportedLogin>,
        reply: Reply<(usize, usize, usize)>,
    },
    SaveLogin {
        view: ViewId,
        url: String,
        username: String,
        password: String,
        reply: Reply<bool>,
    },
    LoginsFor {
        view: ViewId,
        url: String,
        reply: Reply<Vec<LoginEntry>>,
    },
    LoginPassword {
        view: ViewId,
        id: i64,
        url: String,
        reply: Reply<Option<String>>,
    },
    SaveLoginOffer {
        id: TabId,
        reply: Reply<bool>,
    },
    DismissLoginOffer {
        id: TabId,
        reply: Reply<()>,
    },
    FillLogin {
        id: TabId,
        login_id: i64,
        reply: Reply<bool>,
    },
    SavedLogins {
        reply: Reply<Vec<LoginSummary>>,
    },
    DeleteLogin {
        id: i64,
        reply: Reply<()>,
    },
    AnswerPermission {
        id: TabId,
        allow: bool,
        remember: bool,
        reply: Reply<()>,
    },
    SitePermissions {
        reply: Reply<Vec<SitePermission>>,
    },
    ResetSitePermission {
        origin: String,
        kind: PermissionKind,
        reply: Reply<()>,
    },
    ResetSitePermissions {
        origin: String,
        reply: Reply<()>,
    },
    SearchEngine {
        reply: Reply<SearchChoice>,
    },
    SetSearchEngine {
        choice: SearchChoice,
        reply: Reply<()>,
    },
    ResourceMode {
        reply: Reply<ResourceMode>,
    },
    SetResourceMode {
        mode: ResourceMode,
        reply: Reply<()>,
    },
    MemoryReport {
        reply: Reply<Option<MemoryReport>>,
    },
    ResourceTick {
        reply: Reply<Vec<Action>>,
    },
    PrivacyMode {
        host: Option<String>,
        reply: Reply<PrivacyMode>,
    },
    SetPrivacyMode {
        host: Option<String>,
        mode: PrivacyMode,
        reply: Reply<()>,
    },
    ClearPrivacyMode {
        host: String,
        reply: Reply<()>,
    },
    PrivacyOverrides {
        reply: Reply<Vec<(String, PrivacyMode)>>,
    },
    ListSettings {
        reply: Reply<Vec<SettingInfo>>,
    },
    GetSetting {
        key: String,
        reply: Reply<SettingInfo>,
    },
    SetSetting {
        key: String,
        value: String,
        reply: Reply<SettingInfo>,
    },
    ResetSetting {
        key: String,
        reply: Reply<SettingInfo>,
    },
    BlockedCounts {
        reply: Reply<(u64, Vec<(TabId, u64)>)>,
    },
    ShieldInfo {
        tab: TabId,
        top: usize,
        reply: Reply<crate::ShieldInfo>,
    },
    UpdateFilters {
        force: bool,
        reply: Reply<UpdateReport>,
    },
    Downloads {
        limit: usize,
        reply: Reply<Vec<DownloadInfo>>,
    },
    StartDownload {
        url: Url,
        reply: Reply<()>,
    },
    PauseDownload {
        row: i64,
        reply: Reply<()>,
    },
    ResumeDownload {
        row: i64,
        reply: Reply<()>,
    },
    CancelDownload {
        row: i64,
        reply: Reply<()>,
    },
    DownloadsDir {
        reply: Reply<PathBuf>,
    },
    SetDownloadsDir {
        path: PathBuf,
        reply: Reply<()>,
    },
    Shutdown {
        reply: Reply<()>,
    },
}

/// Read the stored privacy default and site overrides. Missing or invalid values fall
/// back (balanced / no overrides); this never fails startup.
fn initial_privacy(storage: &Storage) -> (PrivacyMode, BTreeMap<String, PrivacyMode>) {
    let default = match storage.get_setting(DEFAULT_KEY) {
        Ok(None) => PrivacyMode::Balanced,
        Ok(Some(value)) => value.parse().unwrap_or_else(|err| {
            eprintln!("tower: invalid stored privacy default `{value}` ({err}); using balanced");
            PrivacyMode::Balanced
        }),
        Err(err) => {
            eprintln!("tower: reading privacy default failed: {err}");
            PrivacyMode::Balanced
        }
    };
    let sites = match storage.get_setting(SITES_KEY) {
        Ok(None) => BTreeMap::new(),
        Ok(Some(value)) => privacy::parse_sites(&value),
        Err(err) => {
            eprintln!("tower: reading privacy sites failed: {err}");
            BTreeMap::new()
        }
    };
    (default, sites)
}

/// Read the stored per-site zoom levels; a missing or unreadable value means none.
fn initial_zoom(storage: &Storage) -> SiteZoom {
    match storage.get_setting(zoom::SITES_KEY) {
        Ok(Some(value)) => SiteZoom::parse(&value),
        Ok(None) => SiteZoom::default(),
        Err(err) => {
            eprintln!("tower: reading zoom levels failed: {err}");
            SiteZoom::default()
        }
    }
}

/// Read the stored resource mode; missing or invalid means Balanced.
fn initial_mode(storage: &Storage) -> ResourceMode {
    match storage.get_setting(RESOURCE_KEY) {
        Ok(None) => ResourceMode::Balanced,
        Ok(Some(value)) => value.parse().unwrap_or_else(|err| {
            eprintln!("tower: invalid stored resource mode `{value}` ({err}); using balanced");
            ResourceMode::Balanced
        }),
        Err(err) => {
            eprintln!("tower: reading resource mode setting failed: {err}");
            ResourceMode::Balanced
        }
    }
}

fn to_ms(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

/// Pick the search engine at start. A `search_template` in the config that
/// differs from the default is an explicit caller choice and wins; otherwise
/// the stored setting is used, and a missing or invalid one means the default.
fn initial_search(config: &BrowserConfig, storage: &Storage) -> SearchChoice {
    if config.search_template != DEFAULT_TEMPLATE {
        let choice = builtin_engines()
            .iter()
            .find(|e| e.template == config.search_template)
            .map_or_else(
                || SearchChoice::Custom {
                    name: "Custom".to_owned(),
                    template: config.search_template.clone(),
                },
                |e| SearchChoice::BuiltIn(e.id.to_owned()),
            );
        if choice.validate().is_ok() {
            return choice;
        }
        eprintln!("tower: invalid search_template in config; using default");
        return SearchChoice::default();
    }
    match storage.get_setting(SEARCH_KEY) {
        Ok(None) => SearchChoice::default(),
        Ok(Some(value)) => SearchChoice::from_setting(&value).unwrap_or_else(|| {
            eprintln!("tower: invalid stored search engine `{value}`; using default");
            SearchChoice::default()
        }),
        Err(err) => {
            eprintln!("tower: reading search engine setting failed: {err}");
            SearchChoice::default()
        }
    }
}

pub(crate) struct Actor {
    config: BrowserConfig,
    search: SearchChoice,
    windows: Windows,
    storage: Storage,
    engine: Arc<dyn BrowserEngine>,
    events: mpsc::UnboundedReceiver<EngineEvent>,
    requests: mpsc::Receiver<Request>,
    mode: ResourceMode,
    source: Box<dyn SystemMemorySource>,
    /// Wall-clock ms of the last use of each tab.
    last_use: HashMap<TabId, u64>,
    started_ms: u64,
    report: Option<MemoryReport>,
    /// Actions applied since the last time this was taken (see `run_resource_tick`).
    applied: Vec<Action>,
    privacy: Arc<PrivacyEngine>,
    /// The dangerous-site list the engine asks about main-frame navigations.
    danger: Arc<privacy::DangerGuard>,
    privacy_default: PrivacyMode,
    privacy_sites: BTreeMap<String, PrivacyMode>,
    /// Serializes filter updates so two runs never write the cache at once.
    update_lock: Arc<tokio::sync::Mutex<()>>,
    downloads: downloads::Downloads,
    /// Zoom level of each site (stored in `zoom.sites`).
    zoom: SiteZoom,
    /// Zoom levels of the private windows: a copy of `zoom` made when the
    /// first private window opened; never stored, dropped with the last one.
    zoom_private: SiteZoom,
    /// The zoom each view was last told, so a view is told only what differs.
    zoom_sent: HashMap<ViewId, u16>,
    /// Latest find-in-page result of each view.
    find: HashMap<ViewId, FindStatus>,
    /// Closed tabs, the most recent last (at most [`CLOSED_LIMIT`]).
    closed: VecDeque<ClosedTab>,
    /// Source of [`ClosedTab::id`].
    next_closed_id: u64,
    /// Views the user muted; sent again after a load because a revived view
    /// starts unmuted.
    muted: HashSet<ViewId>,
    /// Views whose page is in full screen. Only an active tab stays in it
    /// (see [`Actor::sync_fullscreen`]).
    fullscreen: HashSet<ViewId>,
    /// Addresses that have at least one bookmark (kept in step with storage so
    /// the tab list never queries the database).
    bookmarked: HashSet<String>,
    /// The password key, loaded from the key store on the first password call.
    password_key: Option<core_passwords::Key>,
    /// Origins that have at least one saved login (kept in step with storage,
    /// so the tab list never queries it and never needs the key).
    login_origins: HashSet<String>,
    /// Views whose page reported a login form, with the origin it was on.
    login_forms: HashMap<ViewId, String>,
    /// Logins waiting for the user's "Save" (passwords stay in memory only).
    login_offers: HashMap<ViewId, passwords::PendingLogin>,
    /// Permission requests waiting for the user, per view (the first one shows).
    perm_waiting: HashMap<ViewId, VecDeque<permissions::Waiting>>,
    /// Decisions remembered by each private window (memory only).
    perm_private: HashMap<WindowId, permissions::PrivateDecisions>,
    /// Current tab list for [`crate::BrowserHandle::watch_tabs`].
    tabs_tx: watch::Sender<Vec<TabInfo>>,
}

impl Actor {
    pub(crate) fn new(
        config: BrowserConfig,
        storage: Storage,
        engine: Arc<dyn BrowserEngine>,
        privacy: Arc<PrivacyEngine>,
        danger: Arc<privacy::DangerGuard>,
        events: mpsc::UnboundedReceiver<EngineEvent>,
        requests: mpsc::Receiver<Request>,
    ) -> Self {
        let (privacy_default, privacy_sites) = initial_privacy(&storage);
        privacy.set_default_mode(privacy_default);
        for (host, mode) in &privacy_sites {
            privacy.set_site_mode(host, *mode);
        }
        engine.set_request_policy(Some(privacy.clone()));
        // Every window, private ones included, uses the same guard.
        engine.set_navigation_guard(Some(danger.clone()));
        let search = initial_search(&config, &storage);
        engine.set_search_engine_name(&search.name());
        let mode = initial_mode(&storage);
        let source = (config.memory_source)();
        let started_ms = to_ms((config.clock)());
        Self {
            mode,
            source,
            last_use: HashMap::new(),
            started_ms,
            report: None,
            applied: Vec::new(),
            privacy,
            danger,
            privacy_default,
            privacy_sites,
            update_lock: Arc::default(),
            downloads: downloads::Downloads::default(),
            zoom: initial_zoom(&storage),
            zoom_private: SiteZoom::default(),
            zoom_sent: HashMap::new(),
            find: HashMap::new(),
            closed: VecDeque::new(),
            next_closed_id: 0,
            muted: HashSet::new(),
            fullscreen: HashSet::new(),
            bookmarked: bookmarked_set(&storage),
            password_key: None,
            login_origins: passwords::login_origins_of(&storage),
            login_forms: HashMap::new(),
            login_offers: HashMap::new(),
            perm_waiting: HashMap::new(),
            perm_private: HashMap::new(),
            tabs_tx: watch::channel(Vec::new()).0,
            config,
            search,
            windows: Windows::default(),
            storage,
            engine,
            events,
            requests,
        }
    }

    /// Restore the saved session lazily (every saved window gets its tabs
    /// back), or open one window with the home tab. Returns the number of
    /// restored tabs.
    pub(crate) fn init(&mut self) -> Result<usize, AppError> {
        // A quit or crash leaves in_progress and paused rows behind.
        self.storage.mark_unfinished_interrupted()?;
        let mut restored = 0;
        for snapshot in self.storage.load_windows()?.unwrap_or_default() {
            if snapshot.tabs.is_empty() {
                continue;
            }
            restored += snapshot.tabs.len();
            let window = self.add_window(false, false)?;
            let cmds = self.strip(window)?.restore(snapshot);
            self.exec(cmds)?;
        }
        if self.windows.all().is_empty() {
            let window = self.add_window(false, false)?;
            let home = self.config.home_url.clone();
            let (_, cmds) = self.strip(window)?.open(home, true);
            self.exec(cmds)?;
        }
        self.save()?;
        Ok(restored)
    }

    /// The tab strip of `window`.
    fn strip(&mut self, window: WindowId) -> Result<&mut TabManager, AppError> {
        self.windows
            .get_mut(window)
            .map(|w| &mut w.tabs)
            .ok_or(AppError::UnknownWindow(window))
    }

    /// The window a request goes to: the named one, else the default one.
    fn window_or_default(&self, window: Option<WindowId>) -> Result<WindowId, AppError> {
        match window {
            Some(id) if self.windows.get(id).is_some() => Ok(id),
            Some(id) => Err(AppError::UnknownWindow(id)),
            None => self
                .windows
                .default_window()
                .ok_or(AppError::Tab(TabError::IndexOutOfRange(0))),
        }
    }

    /// Opens a window and tells the engine. On an engine error the window is
    /// removed again.
    fn add_window(&mut self, private: bool, protected: bool) -> Result<WindowId, AppError> {
        let private = private || protected;
        let had_private = self.windows.has_private();
        let id = self.windows.add(private, protected);
        if let Err(err) = self.exec(vec![EngineCommand::OpenWindow {
            window: id,
            private,
            protected,
        }]) {
            self.windows.remove(id);
            return Err(err);
        }
        if private && !had_private {
            self.zoom_private = self.zoom.clone();
        }
        Ok(id)
    }

    /// Opens a window with one blank (home) tab, active.
    fn new_window(&mut self, private: bool) -> Result<WindowId, AppError> {
        let home = self.config.home_url.clone();
        self.open_window_at(private, false, home)
    }

    /// Opens a protected window (also private) whose first tab loads `url`.
    fn new_protected_window(&mut self, url: Url) -> Result<WindowId, AppError> {
        let url = self.clean(url);
        self.open_window_at(true, true, url)
    }

    /// Opens a window with one active tab loading `first`.
    fn open_window_at(
        &mut self,
        private: bool,
        protected: bool,
        first: Url,
    ) -> Result<WindowId, AppError> {
        let id = self.add_window(private, protected)?;
        let (tab, cmds) = self.strip(id)?.open(first, true);
        self.touch(tab);
        let executed = self.exec(cmds);
        let saved = self.save();
        executed.and(saved).map(|()| id)
    }

    /// Closes a window and all its tabs. The strip of the last normal window
    /// stays in the stored session (see [`Actor::save`]), so quitting after it
    /// restores it; closing another normal window drops it from the session.
    /// A private window's data goes with it.
    fn close_window(&mut self, window: WindowId) -> Result<(), AppError> {
        let Some(mut gone) = self.windows.remove(window) else {
            return Err(AppError::UnknownWindow(window));
        };
        let mut cmds = Vec::new();
        let ids: Vec<TabId> = gone.tabs.tabs().iter().map(|t| t.id).collect();
        for id in ids {
            if let Ok(more) = gone.tabs.close(id) {
                cmds.extend(more);
            }
            self.last_use.remove(&id);
            self.privacy.reset_view(id.view());
            let view = id.view();
            self.zoom_sent.remove(&view);
            self.find.remove(&view);
            self.muted.remove(&view);
            // The views are closed with the window: nothing to tell them.
            self.fullscreen.remove(&view);
            self.forget_login_state(view);
            self.deny_waiting(view);
        }
        self.perm_private.remove(&window);
        cmds.push(EngineCommand::CloseWindow { window });
        if gone.private && !self.windows.has_private() {
            self.closed.retain(|c| !c.private);
            self.zoom_private = SiteZoom::default();
        }
        let executed = self.exec(cmds);
        let saved = self.save();
        executed.and(saved)
    }

    fn window_infos(&self) -> Vec<WindowInfo> {
        self.windows
            .all()
            .iter()
            .map(|w| WindowInfo {
                id: w.id,
                private: w.private,
                protected: w.protected,
                tabs: w.tabs.len(),
            })
            .collect()
    }

    /// Publish the current tabs and return a receiver for later changes.
    pub(crate) fn watch_tabs(&self) -> watch::Receiver<Vec<TabInfo>> {
        self.publish_tabs();
        self.tabs_tx.subscribe()
    }

    /// Ends the full screen of every view whose tab is no longer the active
    /// one of its window (tab switch, discard) or no longer exists (closed
    /// tab or window). A view that still exists is told to leave full screen;
    /// a closed one is just forgotten.
    fn sync_fullscreen(&mut self) {
        if self.fullscreen.is_empty() {
            return;
        }
        let stale: Vec<(ViewId, bool)> = self
            .fullscreen
            .iter()
            .filter_map(|&view| match self.windows.tab_of_view(view) {
                None => Some((view, false)),
                Some(t) if t.lifecycle != Lifecycle::Active => Some((view, true)),
                Some(_) => None,
            })
            .collect();
        for (view, exists) in stale {
            self.fullscreen.remove(&view);
            if exists && let Err(err) = self.exec(vec![EngineCommand::ExitFullscreen { view }]) {
                eprintln!("tower: leaving full screen failed: {err}");
            }
        }
    }

    /// Ends stale full screens, then publishes the tab list.
    fn settle(&mut self) {
        self.sync_fullscreen();
        self.publish_tabs();
    }

    /// Wake subscribers only when the tab list differs from the published one.
    fn publish_tabs(&self) {
        let current = self.tab_infos();
        self.tabs_tx.send_if_modified(|published| {
            if *published == current {
                false
            } else {
                *published = current;
                true
            }
        });
    }

    /// Start one update on its own task. With `reply` the caller gets the report;
    /// without it (auto-update) the outcome goes to stderr.
    fn spawn_update(&self, force: bool, reply: Option<Reply<UpdateReport>>) {
        let cache = FilterCache::new(self.config.profile_dir.join("filters"));
        let lists = self.config.filter_lists.clone();
        let resources = self.config.filter_resources.clone();
        let danger_cache = DangerCache::new(self.config.profile_dir.join("danger"));
        let sources = self.config.danger_sources.clone();
        let danger = Arc::clone(&self.danger);
        let privacy = Arc::clone(&self.privacy);
        let lock = Arc::clone(&self.update_lock);
        let now_ms = (self.config.clock)();
        tokio::spawn(async move {
            let _guard = lock.lock().await;
            let result = privacy::run_update(cache, lists, resources, privacy, now_ms, force).await;
            // Same schedule and same lock; a failure here never changes the reply.
            privacy::run_danger_update(danger_cache, sources, danger, now_ms, force).await;
            match reply {
                Some(reply) => {
                    let _ = reply.send(result);
                }
                None => {
                    if let Err(err) = result {
                        eprintln!("tower: filter update failed: {err}");
                    }
                }
            }
        });
    }

    /// Clean tracking parameters from a URL the user opens, unless its site is Off.
    fn clean(&self, url: Url) -> Url {
        let site = url.host_str().unwrap_or("");
        if self.privacy.site_mode(site) == PrivacyMode::Off {
            url
        } else {
            clean_url(&url)
        }
    }

    pub(crate) async fn run(mut self) {
        if self.config.filter_auto_update {
            self.spawn_update(false, None);
        }
        let mut events_open = true;
        let mut timer: Option<Interval> = self.config.resource_tick.map(|period| {
            let period = period.max(std::time::Duration::from_millis(1));
            let mut interval =
                tokio::time::interval_at(tokio::time::Instant::now() + period, period);
            interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
            interval
        });
        loop {
            tokio::select! {
                () = async {
                    match timer.as_mut() {
                        Some(interval) => { interval.tick().await; }
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    self.drain_events();
                    if let Err(err) = self.request_report() {
                        eprintln!("tower: requesting memory report failed: {err}");
                    }
                }
                request = self.requests.recv() => match request {
                    // Every handle was dropped: persist and stop.
                    None => {
                        self.drain_events();
                        self.log_save();
                        break;
                    }
                    Some(request) => {
                        // Engines may emit events synchronously inside `execute`; applying
                        // them first makes replies reflect all earlier commands.
                        self.drain_events();
                        if self.handle(request) {
                            self.settle();
                            break;
                        }
                    }
                },
                event = self.events.recv(), if events_open => match event {
                    Some(event) => self.on_event(event),
                    None => events_open = false,
                },
            }
            self.settle();
        }
    }

    /// The view and address of tab `id`.
    fn tab_page(&self, id: TabId) -> Result<(ViewId, Url), AppError> {
        self.windows
            .tab(id)
            .map(|t| (id.view(), t.url.clone()))
            .ok_or(AppError::Tab(TabError::UnknownTab(id)))
    }

    fn find_in_tab(
        &mut self,
        id: TabId,
        text: String,
        forward: bool,
        find_next: bool,
    ) -> Result<(), AppError> {
        if text.is_empty() {
            return self.stop_finding(id);
        }
        let (view, _) = self.tab_page(id)?;
        self.exec(vec![EngineCommand::Find {
            view,
            text,
            forward,
            find_next,
        }])
    }

    /// The user asked the page of `id` to leave full screen (the window left
    /// it, or Esc): the engine is told and the tab is no longer in full
    /// screen at once. Nothing happens when the tab is not in full screen.
    fn exit_fullscreen(&mut self, id: TabId) -> Result<(), AppError> {
        let (view, _) = self.tab_page(id)?;
        if self.fullscreen.remove(&view) {
            self.exec(vec![EngineCommand::ExitFullscreen { view }])
        } else {
            Ok(())
        }
    }

    fn stop_finding(&mut self, id: TabId) -> Result<(), AppError> {
        let (view, _) = self.tab_page(id)?;
        self.find.remove(&view);
        self.exec(vec![EngineCommand::StopFinding { view }])
    }

    /// The strips keep pinned tabs first; this is how many the strip of
    /// `window` has.
    fn pinned_count(&self, window: WindowId) -> usize {
        self.windows
            .get(window)
            .map_or(0, |w| w.tabs.tabs().iter().filter(|t| t.pinned).count())
    }

    /// Where `index` may be for a tab: pinned tabs stay in the pinned block at
    /// the start, the others after it. `len` is the number of tabs.
    fn clamp_index(pinned: bool, index: usize, len: usize, pinned_others: usize) -> usize {
        if pinned {
            index.min(pinned_others)
        } else {
            index.clamp(pinned_others, len.saturating_sub(1))
        }
    }

    /// Move tab `id` to `index` (kept inside its block) and save the order.
    fn move_tab(&mut self, id: TabId, index: usize) -> Result<(), AppError> {
        let window = self.window_of(id)?;
        let pinned = self
            .windows
            .tab(id)
            .ok_or(AppError::Tab(TabError::UnknownTab(id)))?
            .pinned;
        let len = self.strip(window)?.len();
        let pinned_others = self.pinned_count(window) - usize::from(pinned);
        let target = Self::clamp_index(pinned, index, len, pinned_others);
        self.strip(window)?.move_tab(id, target)?;
        self.save()
    }

    /// The window that holds tab `id`.
    fn window_of(&self, id: TabId) -> Result<WindowId, AppError> {
        self.windows
            .window_of(id)
            .map(|w| w.id)
            .ok_or(AppError::Tab(TabError::UnknownTab(id)))
    }

    /// Pin or unpin tab `id`. A pinned tab goes to the end of the pinned
    /// block, an unpinned one to the start of the others.
    fn set_pinned(&mut self, id: TabId, pinned: bool) -> Result<(), AppError> {
        let window = self.window_of(id)?;
        let tab = self
            .windows
            .tab(id)
            .ok_or(AppError::Tab(TabError::UnknownTab(id)))?;
        if tab.pinned == pinned {
            return Ok(());
        }
        self.strip(window)?.set_pinned(id, pinned)?;
        let pinned_others = self.pinned_count(window) - usize::from(pinned);
        // Pinned: after the other pinned tabs. Unpinned: first of the rest.
        self.strip(window)?.move_tab(id, pinned_others)?;
        self.save()
    }

    /// Mute or unmute the sound of tab `id`.
    fn mute_tab(&mut self, id: TabId, muted: bool) -> Result<(), AppError> {
        let (view, _) = self.tab_page(id)?;
        if muted {
            self.muted.insert(view);
        } else {
            self.muted.remove(&view);
        }
        self.exec(vec![EngineCommand::SetMuted { view, muted }])
    }

    /// Reopen the most recently closed tab of the same kind (normal or
    /// private) as `window`, at its old place in that window, and activate it.
    fn reopen_closed(&mut self, window: Option<WindowId>) -> Result<Option<TabId>, AppError> {
        let window = self.window_or_default(window)?;
        // A protected window remembers and reopens nothing.
        if self.windows.get(window).is_some_and(|w| w.protected) {
            return Ok(None);
        }
        let private = self.windows.get(window).is_some_and(|w| w.private);
        let Some(at) = self.closed.iter().rposition(|c| c.private == private) else {
            return Ok(None);
        };
        self.reopen_closed_at(window, at)
    }

    /// The closed tabs `window` may reopen (same kind rule as [`Self::reopen_closed`]),
    /// most recently closed first, at most `limit`. A protected window lists none.
    fn closed_tabs(
        &self,
        window: WindowId,
        limit: usize,
    ) -> Result<Vec<crate::ClosedTabInfo>, AppError> {
        let window = self.window_or_default(Some(window))?;
        let Some(w) = self.windows.get(window) else {
            return Err(AppError::UnknownWindow(window));
        };
        if w.protected {
            return Ok(Vec::new());
        }
        Ok(self
            .closed
            .iter()
            .rev()
            .filter(|c| c.private == w.private)
            .take(limit)
            .map(|c| crate::ClosedTabInfo {
                id: c.id,
                url: c.url.clone(),
                title: c.title.clone(),
                closed_at_ms: c.closed_at,
            })
            .collect())
    }

    /// Reopen the closed tab with id `entry` in `window`, like [`Self::reopen_closed`]
    /// but for that exact tab. `None` when it is not listed for this window (gone,
    /// already reopened, or closed in the other kind of window).
    fn reopen_closed_entry(
        &mut self,
        window: WindowId,
        entry: u64,
    ) -> Result<Option<TabId>, AppError> {
        let window = self.window_or_default(Some(window))?;
        if self.windows.get(window).is_some_and(|w| w.protected) {
            return Ok(None);
        }
        let private = self.windows.get(window).is_some_and(|w| w.private);
        let Some(at) = self
            .closed
            .iter()
            .position(|c| c.id == entry && c.private == private)
        else {
            return Ok(None);
        };
        self.reopen_closed_at(window, at)
    }

    /// Takes the closed tab at `at` out of the list and opens it in `window`.
    fn reopen_closed_at(&mut self, window: WindowId, at: usize) -> Result<Option<TabId>, AppError> {
        let Some(closed) = self.closed.remove(at) else {
            return Ok(None);
        };
        let previous = self.active_id(window);
        let (id, cmds) = self.strip(window)?.open(closed.url, true);
        self.touch(id);
        if let Some(previous) = previous {
            self.touch(previous);
        }
        let executed = self.exec(cmds);
        if closed.pinned {
            self.strip(window)?.set_pinned(id, true)?;
        }
        let len = self.strip(window)?.len();
        let pinned_others = self.pinned_count(window) - usize::from(closed.pinned);
        let target = Self::clamp_index(closed.pinned, closed.index, len, pinned_others);
        self.strip(window)?.move_tab(id, target)?;
        let saved = self.save();
        executed.and(saved).map(|()| Some(id))
    }

    fn print_tab(&mut self, id: TabId) -> Result<(), AppError> {
        let (view, _) = self.tab_page(id)?;
        self.exec(vec![EngineCommand::Print { view }])
    }

    /// Toggles the developer tools of tab `id`; a protected window refuses
    /// silently (nothing is sent to the engine).
    fn toggle_dev_tools_tab(&mut self, id: TabId) -> Result<(), AppError> {
        let (view, _) = self.tab_page(id)?;
        if self.windows.is_protected_view(view) {
            return Ok(());
        }
        self.exec(vec![EngineCommand::ToggleDevTools {
            view,
            inspect_at: None,
        }])
    }

    /// Changes the zoom of the site of tab `id` and tells every tab on it.
    fn zoom_tab(&mut self, id: TabId, action: ZoomAction) -> Result<(), AppError> {
        let (_, url) = self.tab_page(id)?;
        let Some(host) = zoom::host_of(&url) else {
            return Ok(());
        };
        let private = self.windows.is_private_view(id.view());
        let old = self.zoom_level(private, &host);
        let new = action.apply(old);
        if new == old {
            return Ok(());
        }
        // A private window's levels stay in memory; only normal ones are stored.
        let saved = if private {
            self.zoom_private.set(&host, new);
            Ok(())
        } else {
            self.zoom.set(&host, new);
            let stored = self.zoom.format();
            if stored.is_empty() {
                self.storage.delete_setting(zoom::SITES_KEY)
            } else {
                self.storage.set_setting(zoom::SITES_KEY, &stored)
            }
        };
        let views: Vec<ViewId> = self
            .windows
            .all()
            .iter()
            .filter(|w| w.private == private)
            .flat_map(|w| w.tabs.tabs())
            .filter(|t| zoom::host_of(&t.url).as_deref() == Some(host.as_str()))
            .map(|t| t.id.view())
            .collect();
        let mut cmds = Vec::new();
        for view in views {
            self.zoom_sent.insert(view, new);
            cmds.push(EngineCommand::SetZoom { view, percent: new });
        }
        let executed = self.exec(cmds);
        executed.and(saved.map_err(AppError::from))
    }

    /// The zoom of `host` for a private or a normal window.
    fn zoom_level(&self, private: bool, host: &str) -> u16 {
        if private {
            self.zoom_private.level(host)
        } else {
            self.zoom.level(host)
        }
    }

    /// Gives `view` the zoom of its site when it differs from what the view
    /// was last told. After a finished load the level is sent again when it is
    /// not 100 %, because a revived view starts at 100 %.
    fn sync_zoom(&mut self, view: ViewId, loaded: bool) {
        let Some(tab) = self.windows.tab_of_view(view) else {
            return;
        };
        let private = self.windows.is_private_view(view);
        let wanted =
            zoom::host_of(&tab.url).map_or(zoom::DEFAULT_PERCENT, |h| self.zoom_level(private, &h));
        let sent = self
            .zoom_sent
            .get(&view)
            .copied()
            .unwrap_or(zoom::DEFAULT_PERCENT);
        if wanted == sent && !(loaded && wanted != zoom::DEFAULT_PERCENT) {
            return;
        }
        self.zoom_sent.insert(view, wanted);
        if let Err(err) = self.exec(vec![EngineCommand::SetZoom {
            view,
            percent: wanted,
        }]) {
            eprintln!("tower: setting the zoom failed: {err}");
        }
    }

    /// A revived view starts unmuted: tell it again once it has loaded.
    fn resend_mute(&self, view: ViewId) {
        if self.muted.contains(&view)
            && let Err(err) = self.exec(vec![EngineCommand::SetMuted { view, muted: true }])
        {
            eprintln!("tower: muting the tab failed: {err}");
        }
    }

    fn touch(&mut self, id: TabId) {
        let now = to_ms((self.config.clock)());
        self.last_use.insert(id, now);
    }

    /// The active tab of `window`.
    fn active_id(&self, window: WindowId) -> Option<TabId> {
        self.windows
            .get(window)?
            .tabs
            .tabs()
            .iter()
            .find(|t| t.lifecycle == Lifecycle::Active)
            .map(|t| t.id)
    }

    fn request_report(&self) -> Result<(), AppError> {
        self.exec(vec![EngineCommand::RequestMemoryReport])
    }

    /// Plan from a fresh report and apply the actions. A tab that changed meanwhile
    /// is skipped.
    fn on_memory_report(&mut self, report: MemoryReport) {
        self.report = Some(report.clone());
        self.applied.clear();
        let now_ms = to_ms((self.config.clock)());
        let tabs = self
            .windows
            .tabs()
            .into_iter()
            .map(|t| {
                let last = self.last_use.get(&t.id).copied().unwrap_or(self.started_ms);
                TabState::from_tab(t, last)
            })
            .collect();
        let snapshot = Snapshot {
            now_ms,
            mode: self.mode,
            system: self.source.sample(),
            tabs,
            memory: Some(report),
        };
        for action in plan(&snapshot) {
            let result = match action {
                Action::Freeze(id) => self.windows.strip_of(id).and_then(|t| t.freeze(id)),
                Action::Discard(id) => self.windows.strip_of(id).and_then(|t| t.discard(id)),
            };
            match result {
                Ok(cmds) => {
                    if let Err(err) = self.exec(cmds) {
                        eprintln!("tower: applying {action:?} failed in the engine: {err}");
                    }
                    self.applied.push(action);
                }
                Err(err) => eprintln!("tower: skipping {action:?}: {err}"),
            }
        }
    }

    fn drain_events(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            self.on_event(event);
        }
    }

    /// Execute every command in order. A failing command does not stop the rest
    /// (the tab state already changed, so skipping would desynchronize the engine
    /// further); the first error is returned and the caller reports it.
    fn exec(&self, cmds: Vec<EngineCommand>) -> Result<(), AppError> {
        let mut first: Option<EngineError> = None;
        for cmd in cmds {
            if let Err(err) = self.engine.execute(cmd) {
                first.get_or_insert(err);
            }
        }
        first.map_or(Ok(()), |err| Err(AppError::Engine(err)))
    }

    /// Stores the strips of the normal windows. Private windows are never
    /// stored. With no normal window left (its last one was closed) the stored
    /// session stays as it is, so the next start restores it.
    fn save(&mut self) -> Result<(), AppError> {
        if self.windows.normal_count() == 0 {
            return Ok(());
        }
        self.storage.save_windows(&self.windows.snapshots())?;
        Ok(())
    }

    /// Used where no caller can receive the error (events, handle drop).
    fn log_save(&mut self) {
        if let Err(err) = self.save() {
            eprintln!("tower: saving session failed: {err}");
        }
    }

    /// Run an operation on the strip of tab `id`, execute its commands, and persist if `persist`.
    /// The save happens even when the engine failed, since tab state changed.
    fn tab_op(
        &mut self,
        persist: bool,
        id: TabId,
        op: impl FnOnce(&mut TabManager) -> Result<Vec<EngineCommand>, TabError>,
    ) -> Result<(), AppError> {
        let cmds = op(self.windows.strip_of(id)?)?;
        let executed = self.exec(cmds);
        let saved = if persist { self.save() } else { Ok(()) };
        executed.and(saved)
    }

    /// Returns `true` when the actor must stop.
    fn handle(&mut self, request: Request) -> bool {
        match request {
            Request::Open {
                input,
                activate,
                window,
                reply,
            } => {
                let _ = reply.send(self.open_tab(&input, activate, window));
            }
            Request::NewWindow { private, reply } => {
                let _ = reply.send(self.new_window(private));
            }
            Request::NewProtectedWindow { url, reply } => {
                let result = if matches!(url.scheme(), "http" | "https") {
                    self.new_protected_window(url)
                } else {
                    Err(AppError::NotWebAddress(url.to_string()))
                };
                let _ = reply.send(result);
            }
            Request::CloseWindow { window, reply } => {
                let _ = reply.send(self.close_window(window));
            }
            Request::Windows { reply } => {
                let _ = reply.send(Ok(self.window_infos()));
            }
            Request::Close { id, reply } => {
                if let Some(window) = self.windows.window_of(id)
                    && let Some(index) = window.tabs.tabs().iter().position(|t| t.id == id)
                {
                    let tab = &window.tabs.tabs()[index];
                    // A protected window keeps no record of what it showed.
                    if !window.protected {
                        self.next_closed_id += 1;
                        self.closed.push_back(ClosedTab {
                            id: self.next_closed_id,
                            title: tab.title.clone(),
                            closed_at: (self.config.clock)(),
                            url: tab.url.clone(),
                            index,
                            pinned: tab.pinned,
                            private: window.private,
                        });
                    }
                    while self.closed.len() > CLOSED_LIMIT {
                        self.closed.pop_front();
                    }
                }
                self.deny_waiting(id.view());
                let result = self.tab_op(true, id, |t| t.close(id));
                self.last_use.remove(&id);
                self.privacy.reset_view(id.view());
                self.forget_login_state(id.view());
                let _ = reply.send(result);
            }
            Request::Activate { id, reply } => {
                let previous = self
                    .windows
                    .window_of(id)
                    .and_then(|w| self.active_id(w.id));
                let result = self.tab_op(true, id, |t| t.activate(id));
                if self.windows.tab(id).is_some() {
                    self.touch(id);
                    if let Some(previous) = previous {
                        self.touch(previous);
                    }
                }
                let _ = reply.send(result);
            }
            Request::Navigate { id, input, reply } => {
                let url = self.clean(resolve_input_for(&input, &self.search));
                // Reset first: the engine may decide on subresources inside `execute`.
                self.privacy.reset_view(id.view());
                let result = self.tab_op(true, id, |t| t.navigate(id, url));
                if self.windows.tab(id).is_some() {
                    self.touch(id);
                }
                let _ = reply.send(result);
            }
            Request::GoBack { id, reply } => {
                self.privacy.reset_view(id.view());
                let _ = reply.send(self.tab_op(false, id, |t| t.go_back(id)));
            }
            Request::GoForward { id, reply } => {
                self.privacy.reset_view(id.view());
                let _ = reply.send(self.tab_op(false, id, |t| t.go_forward(id)));
            }
            Request::Reload { id, reply } => {
                self.privacy.reset_view(id.view());
                let _ = reply.send(self.tab_op(false, id, |t| t.reload(id)));
            }
            Request::Stop { id, reply } => {
                let _ = reply.send(self.tab_op(false, id, |t| t.stop(id)));
            }
            Request::Find {
                id,
                text,
                forward,
                find_next,
                reply,
            } => {
                let _ = reply.send(self.find_in_tab(id, text, forward, find_next));
            }
            Request::StopFinding { id, reply } => {
                let _ = reply.send(self.stop_finding(id));
            }
            Request::Print { id, reply } => {
                let _ = reply.send(self.print_tab(id));
            }
            Request::ToggleDevTools { id, reply } => {
                let _ = reply.send(self.toggle_dev_tools_tab(id));
            }
            Request::Zoom { id, action, reply } => {
                let _ = reply.send(self.zoom_tab(id, action));
            }
            Request::ReopenClosed { window, reply } => {
                let _ = reply.send(self.reopen_closed(window));
            }
            Request::ClosedTabs {
                window,
                limit,
                reply,
            } => {
                let _ = reply.send(self.closed_tabs(window, limit));
            }
            Request::ReopenClosedEntry {
                window,
                entry,
                reply,
            } => {
                let _ = reply.send(self.reopen_closed_entry(window, entry));
            }
            Request::TopSites { limit, reply } => {
                let result = self.storage.top_sites(limit);
                let _ = reply.send(result.map_err(AppError::from));
            }
            Request::MoveTab { id, index, reply } => {
                let _ = reply.send(self.move_tab(id, index));
            }
            Request::SetPinned { id, pinned, reply } => {
                let _ = reply.send(self.set_pinned(id, pinned));
            }
            Request::ExitFullscreen { id, reply } => {
                let _ = reply.send(self.exit_fullscreen(id));
            }
            Request::SetMuted { id, muted, reply } => {
                let _ = reply.send(self.mute_tab(id, muted));
            }
            Request::Freeze { id, reply } => {
                let _ = reply.send(self.tab_op(false, id, |t| t.freeze(id)));
            }
            Request::Discard { id, reply } => {
                let _ = reply.send(self.tab_op(false, id, |t| t.discard(id)));
            }
            Request::Tabs { reply } => {
                let _ = reply.send(Ok(self.tab_infos()));
            }
            Request::SearchHistory {
                query,
                limit,
                reply,
            } => {
                let result = self.storage.search_history(&query, limit);
                let _ = reply.send(result.map_err(AppError::from));
            }
            Request::RecentHistory {
                limit,
                offset,
                reply,
            } => {
                let result = self.storage.recent_history_page(limit, offset);
                let _ = reply.send(result.map_err(AppError::from));
            }
            Request::DeleteHistoryUrl { url, reply } => {
                let result = self.storage.delete_url(&url);
                let _ = reply.send(result.map_err(AppError::from));
            }
            Request::ClearHistory {
                range,
                utc_offset_ms,
                reply,
            } => {
                let (from, to) = range.bounds((self.config.clock)(), utc_offset_ms);
                let result = self.storage.clear_history(from, to);
                let _ = reply.send(result.map_err(AppError::from));
            }
            Request::AddBookmark { title, url, reply } => {
                let at = (self.config.clock)();
                let result = self.storage.add_bookmark(None, &title, &url, at);
                self.refresh_bookmarked();
                let _ = reply.send(result.map_err(AppError::from));
            }
            Request::ToggleBookmark { id, reply } => {
                let _ = reply.send(self.toggle_bookmark(id));
            }
            Request::Bookmarks { reply } => {
                let _ = reply.send(self.storage.all_bookmarks().map_err(AppError::from));
            }
            Request::SearchBookmarks {
                query,
                limit,
                reply,
            } => {
                let result = self.storage.search_bookmarks(&query, limit);
                let _ = reply.send(result.map_err(AppError::from));
            }
            Request::ImportCheck { view, reply } => {
                let _ = reply.send(self.import_check(view));
            }
            Request::ImportBookmarks {
                view,
                folder,
                items,
                reply,
            } => {
                let _ = reply.send(self.import_bookmarks(view, &folder, items));
            }
            Request::ImportVisits { view, items, reply } => {
                let _ = reply.send(self.import_visits(view, &items));
            }
            Request::ImportLogins { view, items, reply } => {
                let _ = reply.send(self.import_logins(view, &items));
            }
            Request::SaveLogin {
                view,
                url,
                username,
                password,
                reply,
            } => {
                let _ = reply.send(self.save_login(view, &url, &username, &password));
            }
            Request::LoginsFor { view, url, reply } => {
                let _ = reply.send(self.logins_for(view, &url));
            }
            Request::LoginPassword {
                view,
                id,
                url,
                reply,
            } => {
                let _ = reply.send(self.login_password(view, id, &url));
            }
            Request::SaveLoginOffer { id, reply } => {
                let _ = reply.send(self.save_login_offer(id));
            }
            Request::DismissLoginOffer { id, reply } => {
                self.login_offers.remove(&id.view());
                let _ = reply.send(Ok(()));
            }
            Request::FillLogin {
                id,
                login_id,
                reply,
            } => {
                let _ = reply.send(self.fill_login(id, login_id));
            }
            Request::AnswerPermission {
                id,
                allow,
                remember,
                reply,
            } => {
                let _ = reply.send(self.answer_permission(id, allow, remember));
            }
            Request::SitePermissions { reply } => {
                let _ = reply.send(self.site_permissions());
            }
            Request::ResetSitePermission {
                origin,
                kind,
                reply,
            } => {
                let _ = reply.send(
                    self.storage
                        .delete_site_permission(&origin, kind.name())
                        .map_err(AppError::from),
                );
            }
            Request::ResetSitePermissions { origin, reply } => {
                let _ = reply.send(
                    self.storage
                        .delete_site_permissions(&origin)
                        .map_err(AppError::from),
                );
            }
            Request::SavedLogins { reply } => {
                let _ = reply.send(self.saved_logins());
            }
            Request::DeleteLogin { id, reply } => {
                let result = self.storage.delete_login(id).map_err(AppError::from);
                self.refresh_login_origins();
                let _ = reply.send(result);
            }
            Request::SearchEngine { reply } => {
                let _ = reply.send(Ok(self.search.clone()));
            }
            Request::SetSearchEngine { choice, reply } => {
                let result = choice.validate().and_then(|()| {
                    self.storage
                        .set_setting(SEARCH_KEY, &choice.to_setting())
                        .map_err(AppError::from)
                });
                if result.is_ok() {
                    self.search = choice;
                    self.engine.set_search_engine_name(&self.search.name());
                }
                let _ = reply.send(result);
            }
            Request::ResourceMode { reply } => {
                let _ = reply.send(Ok(self.mode));
            }
            Request::SetResourceMode { mode, reply } => {
                let result = self
                    .storage
                    .set_setting(RESOURCE_KEY, &mode.to_string())
                    .map_err(AppError::from);
                if result.is_ok() {
                    self.mode = mode;
                }
                let _ = reply.send(result);
            }
            Request::MemoryReport { reply } => {
                let _ = reply.send(Ok(self.report.clone()));
            }
            Request::ResourceTick { reply } => {
                self.applied.clear();
                let result = self.request_report().map(|()| {
                    self.drain_events();
                    std::mem::take(&mut self.applied)
                });
                let _ = reply.send(result);
            }
            Request::PrivacyMode { host, reply } => {
                let result = match host {
                    None => Ok(self.privacy_default),
                    Some(host) => {
                        privacy::normalize_host(&host).map(|h| self.privacy.site_mode(&h))
                    }
                };
                let _ = reply.send(result);
            }
            Request::SetPrivacyMode { host, mode, reply } => {
                let _ = reply.send(self.set_privacy(host.as_deref(), mode));
            }
            Request::ClearPrivacyMode { host, reply } => {
                let _ = reply.send(self.clear_privacy(&host));
            }
            Request::ListSettings { reply } => {
                let _ = reply.send(settings::list(&self.storage));
            }
            Request::GetSetting { key, reply } => {
                let _ = reply.send(settings::get(&self.storage, &key));
            }
            Request::SetSetting { key, value, reply } => {
                let result = settings::set(&self.storage, &key, &value);
                if result.is_ok() {
                    self.apply_setting(&key);
                }
                let _ = reply.send(result);
            }
            Request::ResetSetting { key, reply } => {
                let result = settings::reset(&self.storage, &key);
                if result.is_ok() {
                    self.apply_setting(&key);
                }
                let _ = reply.send(result);
            }
            Request::PrivacyOverrides { reply } => {
                let all = self.privacy_sites.iter().map(|(h, m)| (h.clone(), *m));
                let _ = reply.send(Ok(all.collect()));
            }
            Request::BlockedCounts { reply } => {
                let per_tab = self
                    .windows
                    .tabs()
                    .into_iter()
                    .map(|t| (t.id, self.privacy.blocked_for(t.id.view())))
                    .collect();
                let _ = reply.send(Ok((self.privacy.blocked_total(), per_tab)));
            }
            Request::ShieldInfo { tab, top, reply } => {
                let _ = reply.send(self.shield_info(tab, top));
            }
            Request::UpdateFilters { force, reply } => self.spawn_update(force, Some(reply)),
            Request::Downloads { limit, reply } => {
                let _ = reply.send(self.download_infos(limit));
            }
            Request::StartDownload { url, reply } => {
                let _ = reply.send(self.start_download(&url));
            }
            Request::PauseDownload { row, reply } => {
                let _ = reply.send(self.pause_download(row));
            }
            Request::ResumeDownload { row, reply } => {
                let _ = reply.send(self.resume_download(row));
            }
            Request::CancelDownload { row, reply } => {
                let _ = reply.send(self.cancel_download(row));
            }
            Request::DownloadsDir { reply } => {
                let _ = reply.send(Ok(self.downloads_dir()));
            }
            Request::SetDownloadsDir { path, reply } => {
                let _ = reply.send(self.set_downloads_dir(&path));
            }
            Request::Shutdown { reply } => {
                self.drain_events();
                let _ = reply.send(self.save());
                return true;
            }
        }
        false
    }

    /// Bring the live state in line with the stored value of `key` after the settings
    /// registry changed it. `downloads.dir` is read on demand, so it needs nothing.
    fn apply_setting(&mut self, key: &str) {
        match key {
            DEFAULT_KEY => {
                let (default, _) = initial_privacy(&self.storage);
                self.privacy_default = default;
                self.privacy.set_default_mode(default);
            }
            SITES_KEY => {
                let (_, sites) = initial_privacy(&self.storage);
                for host in self.privacy_sites.keys() {
                    self.privacy.clear_site_mode(host);
                }
                for (host, mode) in &sites {
                    self.privacy.set_site_mode(host, *mode);
                }
                self.privacy_sites = sites;
            }
            SEARCH_KEY => {
                self.search = match self.storage.get_setting(SEARCH_KEY) {
                    Ok(Some(value)) => SearchChoice::from_setting(&value).unwrap_or_default(),
                    _ => SearchChoice::default(),
                };
                self.engine.set_search_engine_name(&self.search.name());
            }
            RESOURCE_KEY => self.mode = initial_mode(&self.storage),
            _ => {}
        }
    }

    /// Store first, then change the live engine; on a storage error nothing changes.
    fn set_privacy(&mut self, host: Option<&str>, mode: PrivacyMode) -> Result<(), AppError> {
        match host {
            None => {
                self.storage.set_setting(DEFAULT_KEY, mode.as_str())?;
                self.privacy_default = mode;
                self.privacy.set_default_mode(mode);
            }
            Some(host) => {
                let host = privacy::normalize_host(host)?;
                let mut sites = self.privacy_sites.clone();
                sites.insert(host.clone(), mode);
                self.storage
                    .set_setting(SITES_KEY, &privacy::format_sites(&sites))?;
                self.privacy_sites = sites;
                self.privacy.set_site_mode(&host, mode);
            }
        }
        Ok(())
    }

    /// What the shield popover shows for `tab`. Counts are read from the engine
    /// without changing them. The mode is the effective one for the tab's host:
    /// `site_override` when the exact host has its own entry, `inherited_override`
    /// when only a parent domain does. Pages without a host (`about:`, `file:`,
    /// `data:`) have no host and no mode.
    fn shield_info(&self, tab: TabId, top: usize) -> Result<crate::ShieldInfo, AppError> {
        let protected = self.windows.is_protected_view(tab.view());
        let url = self
            .windows
            .tab(tab)
            .ok_or(TabError::UnknownTab(tab))?
            .url
            .clone();
        let host = zoom::host_of(&url);
        let (mut site_override, mut inherited_override, mut mode) = (false, false, None);
        if let Some(h) = &host {
            mode = Some(self.privacy.site_mode(h));
            site_override = self.privacy_sites.contains_key(h);
            inherited_override = !site_override
                && h.match_indices('.').any(|(i, _)| {
                    let parent = &h[i + 1..];
                    !parent.is_empty() && self.privacy_sites.contains_key(parent)
                });
        }
        Ok(crate::ShieldInfo {
            host,
            protected,
            blocked_page: self.privacy.blocked_for(tab.view()),
            blocked_total: self.privacy.blocked_total(),
            top: self.privacy.top_blocked_for(tab.view(), top),
            mode,
            default_mode: self.privacy_default,
            site_override,
            inherited_override,
        })
    }

    fn clear_privacy(&mut self, host: &str) -> Result<(), AppError> {
        let host = privacy::normalize_host(host)?;
        let mut sites = self.privacy_sites.clone();
        if sites.remove(&host).is_none() {
            return Ok(());
        }
        if sites.is_empty() {
            self.storage.delete_setting(SITES_KEY)?;
        } else {
            self.storage
                .set_setting(SITES_KEY, &privacy::format_sites(&sites))?;
        }
        self.privacy_sites = sites;
        self.privacy.clear_site_mode(&host);
        Ok(())
    }

    /// Opens a tab for `input` in `window` (the default window when `None`).
    fn open_tab(
        &mut self,
        input: &str,
        activate: bool,
        window: Option<WindowId>,
    ) -> Result<TabId, AppError> {
        let window = self.window_or_default(window)?;
        let url = self.clean(resolve_input_for(input, &self.search));
        let previous = if activate {
            self.active_id(window)
        } else {
            None
        };
        let (id, cmds) = self.strip(window)?.open(url, activate);
        self.touch(id);
        if let Some(previous) = previous {
            self.touch(previous);
        }
        let executed = self.exec(cmds);
        let saved = self.save();
        executed.and(saved).map(|()| id)
    }

    /// Reloads the set of bookmarked addresses from storage.
    fn refresh_bookmarked(&mut self) {
        self.bookmarked = bookmarked_set(&self.storage);
    }

    /// The star of a tab: adds a bookmark for the tab's page, or removes every
    /// bookmark with that exact address. Returns whether the page is
    /// bookmarked afterwards.
    ///
    /// Only `http`, `https` and `file` pages can be bookmarked, and a protected
    /// window saves nothing, so it is refused. A private window may bookmark:
    /// it is the user's own explicit action. History is not touched.
    fn toggle_bookmark(&mut self, id: TabId) -> Result<bool, AppError> {
        if self.windows.is_protected_view(id.view()) {
            return Err(AppError::NotBookmarkable(
                "a protected window saves nothing".into(),
            ));
        }
        let tab = self.windows.tab(id).ok_or(TabError::UnknownTab(id))?;
        let (url, title) = (tab.url.clone(), tab.title.trim().to_owned());
        if !bookmarkable(&url) {
            return Err(AppError::NotBookmarkable(url.to_string()));
        }
        let existing = self.storage.bookmarks_for_url(&url)?;
        let now = existing.is_empty();
        if now {
            let title = if title.is_empty() {
                short_url(&url)
            } else {
                title
            };
            let at = (self.config.clock)();
            self.storage.add_bookmark(None, &title, &url, at)?;
        } else {
            for b in existing {
                self.storage.delete_bookmark(b.id)?;
            }
        }
        self.refresh_bookmarked();
        Ok(now)
    }

    fn tab_infos(&self) -> Vec<TabInfo> {
        self.windows
            .all()
            .iter()
            .flat_map(|w| w.tabs.tabs().iter().map(move |t| (w, t)))
            .map(|(w, t)| TabInfo {
                window: w.id,
                private: w.private,
                protected: w.protected,
                id: t.id,
                url: t.url.clone(),
                title: t.title.clone(),
                lifecycle: t.lifecycle,
                pinned: t.pinned,
                loading: t.loading,
                progress: w.tabs.progress(t.id),
                can_go_back: t.can_go_back,
                can_go_forward: t.can_go_forward,
                blocked: self.privacy.blocked_for(t.id.view()),
                favicon: w.tabs.favicon(t.id).cloned(),
                zoom: zoom::host_of(&t.url)
                    .map_or(zoom::DEFAULT_PERCENT, |h| self.zoom_level(w.private, &h)),
                find: self.find.get(&t.id.view()).copied(),
                muted: self.muted.contains(&t.id.view()),
                fullscreen: self.fullscreen.contains(&t.id.view()),
                bookmarked: self.bookmarked.contains(t.url.as_str()),
                logins_available: self.logins_available(w.protected, t.id.view(), &t.url),
                login_offer: self.login_offers.get(&t.id.view()).map(|p| p.offer()),
                permission_prompt: self.permission_prompt_of(t.id.view()),
            })
            .collect()
    }

    /// Apply an engine event. Errors have no caller, so they go to stderr.
    ///
    /// History: `LoadFinished` records a visit with the tab's current title.
    /// A `TitleChanged` after the load finished updates the stored title without
    /// counting another visit.
    /// `about:` URLs are never recorded.
    fn on_event(&mut self, event: EngineEvent) {
        // The engine's error page of a failed load is not a visit.
        let error_page = self.windows.is_error_page_event(&event);
        self.windows.apply_event(&event);
        self.on_download_event(&event);
        if error_page {
            return;
        }
        match &event {
            EngineEvent::ViewClosed { view } => {
                self.zoom_sent.remove(view);
                self.find.remove(view);
                self.muted.remove(view);
                self.fullscreen.remove(view);
                self.forget_login_state(*view);
                self.forget_waiting(*view);
            }
            EngineEvent::LoadStarted { view, .. } => {
                // The engine ends the page's waiting requests with the load.
                self.deny_waiting(*view);
                // A new page: its login form is not known yet.
                self.login_forms.remove(view);
                self.sync_login_state(*view);
            }
            EngineEvent::UrlChanged { view, .. } => {
                self.sync_zoom(*view, false);
                self.sync_login_state(*view);
                self.sync_permission_state(*view);
            }
            EngineEvent::LoadFinished { view, .. } => {
                self.sync_zoom(*view, true);
                self.resend_mute(*view);
            }
            _ => {}
        }
        match &event {
            // A private window leaves no history.
            EngineEvent::LoadFinished { view, url } if !self.windows.is_private_view(*view) => {
                let title = self.title_of(*view);
                self.record(url, &title);
            }
            EngineEvent::TitleChanged { view, title } => {
                let settled = self
                    .windows
                    .tab_of_view(*view)
                    .filter(|_| !self.windows.is_private_view(*view))
                    .and_then(|t| (!t.loading).then(|| t.url.clone()));
                if let Some(url) = settled
                    && let Err(err) = self.storage.update_title(&url, title)
                {
                    eprintln!("tower: updating history title failed: {err}");
                }
            }
            // A failed load changes the tab's address and title.
            EngineEvent::UrlChanged { .. } | EngineEvent::LoadFailed { .. } => self.log_save(),
            EngineEvent::MemoryReport(report) => self.on_memory_report(report.clone()),
            EngineEvent::FindResult {
                view,
                count,
                active,
            } => {
                self.find.insert(
                    *view,
                    FindStatus {
                        count: *count,
                        active: *active,
                    },
                );
            }
            EngineEvent::FullscreenChanged { view, fullscreen } => {
                if *fullscreen && self.windows.tab_of_view(*view).is_some() {
                    self.fullscreen.insert(*view);
                } else {
                    self.fullscreen.remove(view);
                }
            }
            EngineEvent::PermissionRequested {
                view,
                request_id,
                origin,
                kinds,
            } => self.on_permission_requested(*view, *request_id, origin, kinds),
            EngineEvent::LoginFormSeen { view } => self.on_login_form_seen(*view),
            EngineEvent::LoginSubmitted {
                view,
                url,
                username,
                password,
            } => self.on_login_submitted(*view, url, username, password),
            EngineEvent::NewViewRequested { opener, url } => {
                self.open_background(*opener, url.clone(), "requested view");
            }
            EngineEvent::ProtectedViewRequested { url, .. } => {
                // Only web links; the engine already filters, this is the
                // second check.
                if matches!(url.scheme(), "http" | "https")
                    && let Err(err) = self.new_protected_window(url.clone())
                {
                    eprintln!("tower: opening a protected window failed: {err}");
                }
            }
            EngineEvent::SearchRequested { opener, text } => {
                let url = self.clean(search_url(&self.search, text));
                self.open_background(*opener, url, "search tab");
            }
            _ => {}
        }
    }

    /// Opens `url` as a background tab in the window of the view `opener`
    /// (a private window stays private). A closed opener falls back to the
    /// default window. Errors go to stderr: nobody is waiting for the answer.
    fn open_background(&mut self, opener: ViewId, url: Url, what: &str) {
        let window = self
            .windows
            .window_of(TabId(opener.0))
            .map(|w| w.id)
            .or_else(|| self.windows.default_window());
        let Some(window) = window else { return };
        let Ok(strip) = self.strip(window) else {
            return;
        };
        let (id, cmds) = strip.open(url, false);
        self.touch(id);
        if let Err(err) = self.exec(cmds) {
            eprintln!("tower: opening {what} failed: {err}");
        }
        self.log_save();
    }

    fn title_of(&self, view: ViewId) -> String {
        self.windows
            .tab_of_view(view)
            .map(|t| t.title.clone())
            .unwrap_or_default()
    }

    fn record(&mut self, url: &Url, title: &str) {
        if url.scheme() == "about" {
            return;
        }
        let at = (self.config.clock)();
        if let Err(err) = self.storage.record_visit(url, title, at) {
            eprintln!("tower: recording history failed: {err}");
        }
    }
}

/// Whether a page can be bookmarked: web and local file pages only (not
/// `about:blank`, `data:` pages such as the dangerous-site warning, or engine
/// pages).
fn bookmarkable(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https" | "file")
}

/// A short readable form of an address, used when a page has no title.
fn short_url(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    let path = url.path().trim_end_matches('/');
    format!("{host}{path}")
}

/// Addresses of all stored bookmarks.
fn bookmarked_set(storage: &Storage) -> HashSet<String> {
    storage
        .all_bookmarks()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|b| b.url.map(|u| u.to_string()))
        .collect()
}
