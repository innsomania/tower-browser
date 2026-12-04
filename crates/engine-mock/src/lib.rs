//! Deterministic synchronous fake engine for tests.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use engine_api::{
    BrowserEngine, DownloadId, EngineCapabilities, EngineCommand, EngineError, EngineEvent,
    EventSink, MemoryReport, NavigationGuard, ProcessKind, ProcessMemory, RequestDecision,
    RequestPolicy, ResourceRequest, ResourceType, ViewId, WindowId,
};
use url::Url;

const MIB: u64 = 1024 * 1024;

/// Tunable behavior of the mock engine.
#[derive(Clone, Debug)]
pub struct MockConfig {
    /// Memory reported for the browser process.
    pub browser_bytes: u64,
    /// Memory reported per live renderer.
    pub renderer_bytes: u64,
    /// Percent of `renderer_bytes` a frozen renderer uses.
    pub frozen_percent: u8,
    /// Hosts whose loads fail.
    pub failing_hosts: HashSet<String>,
    /// Whether a failed load is followed by the events of an error page the
    /// engine shows itself, like the real engine: a `data:` page that starts,
    /// gets an address and a title, and finishes.
    pub error_pages: bool,
    /// Subresources requested when a page of the given host loads.
    pub subresources: HashMap<String, Vec<(Url, ResourceType)>>,
    /// URLs that are downloads instead of pages.
    pub downloads: HashMap<Url, MockDownload>,
}

/// A simulated download served by the mock engine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MockDownload {
    /// File name reported in `DownloadRequested`.
    pub suggested_name: String,
    /// MIME type reported in `DownloadRequested`.
    pub mime: Option<String>,
    /// The bytes of the file.
    pub body: Vec<u8>,
    /// Bytes written per `pump_downloads` call (0 is treated as 1).
    pub chunk: usize,
    /// Fail (resumably, once) as soon as this many bytes are written.
    /// Ignored if it is at or beyond the end of `body`.
    pub fail_after: Option<u64>,
}

impl MockDownload {
    /// A download of `body` named `suggested_name`, 1024 bytes per chunk,
    /// no MIME type, never failing.
    #[must_use]
    pub fn new(suggested_name: impl Into<String>, body: Vec<u8>) -> Self {
        Self {
            suggested_name: suggested_name.into(),
            mime: None,
            body,
            chunk: 1024,
            fail_after: None,
        }
    }

    /// Set the MIME type.
    #[must_use]
    pub fn with_mime(mut self, mime: impl Into<String>) -> Self {
        self.mime = Some(mime.into());
        self
    }

    /// Set the bytes written per pump.
    #[must_use]
    pub fn with_chunk(mut self, chunk: usize) -> Self {
        self.chunk = chunk;
        self
    }

    /// Fail once after `bytes` bytes are written.
    #[must_use]
    pub fn with_fail_after(mut self, bytes: u64) -> Self {
        self.fail_after = Some(bytes);
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DownloadEnd {
    Finished,
    Failed { resumable: bool },
    Cancelled,
}

struct ActiveDownload {
    spec: MockDownload,
    path: Option<PathBuf>,
    received: u64,
    paused: bool,
    failed_once: bool,
    end: Option<DownloadEnd>,
}

#[derive(Default)]
struct DownloadTable {
    next_id: u64,
    items: BTreeMap<DownloadId, ActiveDownload>,
}

impl Default for MockConfig {
    fn default() -> Self {
        Self {
            browser_bytes: 80 * MIB,
            renderer_bytes: 150 * MIB,
            frozen_percent: 40,
            failing_hosts: HashSet::new(),
            error_pages: false,
            subresources: HashMap::new(),
            downloads: HashMap::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ViewState {
    Live,
    Frozen,
    Discarded,
}

struct MockView {
    history: Vec<Url>,
    index: usize,
    state: ViewState,
    visible: bool,
    /// Zoom in percent as last set (100 when never set).
    zoom: u16,
    /// The running search: its text and the selected match (1-based).
    find: Option<(String, u32)>,
}

impl MockView {
    fn current(&self) -> &Url {
        &self.history[self.index]
    }
}

/// Records emitted events; reusable by other crates' tests.
#[derive(Default)]
pub struct RecordingSink {
    events: Mutex<Vec<EngineEvent>>,
}

impl RecordingSink {
    /// Create an empty sink.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Remove and return all recorded events.
    pub fn take(&self) -> Vec<EngineEvent> {
        std::mem::take(&mut *lock(&self.events))
    }
}

impl EventSink for RecordingSink {
    fn emit(&self, event: EngineEvent) {
        lock(&self.events).push(event);
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Fake engine: events are emitted inside `execute` before it returns.
pub struct MockEngine {
    sink: Arc<dyn EventSink>,
    config: MockConfig,
    views: Mutex<BTreeMap<ViewId, MockView>>,
    policy: Mutex<Option<Arc<dyn RequestPolicy>>>,
    /// Main-frame navigation guard (dangerous sites).
    guard: Mutex<Option<Arc<dyn NavigationGuard>>>,
    /// Navigations the guard refused, in order: the view and the URL. The real
    /// engine shows a warning page for each; the mock loads nothing and emits
    /// no event (the view's page and history stay as they were).
    refused: Mutex<Vec<(ViewId, Url)>>,
    downloads: Mutex<DownloadTable>,
    /// `Find`, `StopFinding`, `SetZoom`, `Print`, `ToggleDevTools`, `SetMuted`, `ExitFullscreen`, `FillLogin` and `ResolvePermission` commands in the order they arrived.
    page_commands: Mutex<Vec<EngineCommand>>,
    /// Last name given to `set_search_engine_name`.
    search_name: Mutex<Option<String>>,
    /// Open windows and whether each is private.
    windows: Mutex<BTreeMap<WindowId, bool>>,
    /// The window each view was created in.
    view_windows: Mutex<BTreeMap<ViewId, WindowId>>,
}

impl MockEngine {
    /// Create a mock engine with default configuration.
    #[must_use]
    pub fn new(sink: Arc<dyn EventSink>) -> Self {
        Self::with_config(sink, MockConfig::default())
    }

    /// Create a mock engine with the given configuration.
    #[must_use]
    pub fn with_config(sink: Arc<dyn EventSink>, config: MockConfig) -> Self {
        Self {
            sink,
            config,
            views: Mutex::new(BTreeMap::new()),
            policy: Mutex::new(None),
            guard: Mutex::new(None),
            refused: Mutex::new(Vec::new()),
            downloads: Mutex::new(DownloadTable::default()),
            page_commands: Mutex::new(Vec::new()),
            search_name: Mutex::new(None),
            windows: Mutex::new(BTreeMap::new()),
            view_windows: Mutex::new(BTreeMap::new()),
        }
    }

    /// Test control: the open windows with their private flag.
    pub fn windows(&self) -> Vec<(WindowId, bool)> {
        lock(&self.windows).iter().map(|(w, p)| (*w, *p)).collect()
    }

    /// Test control: the window `view` was created in.
    pub fn window_of(&self, view: ViewId) -> Option<WindowId> {
        lock(&self.view_windows).get(&view).copied()
    }

    /// Test control: the search engine name the app last announced.
    pub fn search_engine_name(&self) -> Option<String> {
        lock(&self.search_name).clone()
    }

    /// Test control: the `Find`, `StopFinding`, `SetZoom`, `Print`, `ToggleDevTools`, `SetMuted`, `ExitFullscreen`, `FillLogin` and `ResolvePermission` commands this
    /// engine accepted, in order (a command for an unknown view is not kept).
    pub fn page_commands(&self) -> Vec<EngineCommand> {
        lock(&self.page_commands).clone()
    }

    /// Test control: the navigations the navigation guard refused, in order.
    pub fn refused_navigations(&self) -> Vec<(ViewId, Url)> {
        lock(&self.refused).clone()
    }

    /// Test control: the zoom of `view` in percent (`None` for an unknown view).
    pub fn zoom_of(&self, view: ViewId) -> Option<u16> {
        lock(&self.views).get(&view).map(|v| v.zoom)
    }

    /// Test control: advance every running download by one chunk.
    ///
    /// A download runs once it has a path, and until it is paused, failed,
    /// finished or cancelled. Each chunk is appended to the file (created if
    /// missing) and answered with `DownloadProgress`, then `DownloadFinished`
    /// or `DownloadFailed` when the end or `fail_after` is reached.
    pub fn pump_downloads(&self) {
        let mut out = Vec::new();
        {
            let mut table = lock(&self.downloads);
            for (id, d) in &mut table.items {
                pump_one(*id, d, &mut out);
            }
        }
        for event in out {
            self.sink.emit(event);
        }
    }

    /// Test control: pump until no download is running (paused, resumable
    /// failed and path-less downloads stay as they are).
    pub fn run_downloads_to_end(&self) {
        while lock(&self.downloads).items.values().any(is_running) {
            self.pump_downloads();
        }
    }

    /// Announce a download; the caller has found `spec` for `url`.
    fn request_download(
        &self,
        view: Option<ViewId>,
        url: &Url,
        spec: &MockDownload,
        out: &mut Vec<EngineEvent>,
    ) {
        let mut table = lock(&self.downloads);
        table.next_id += 1;
        let id = DownloadId(table.next_id);
        out.push(EngineEvent::DownloadRequested {
            id,
            view,
            url: url.clone(),
            suggested_name: spec.suggested_name.clone(),
            mime: spec.mime.clone(),
            total_bytes: Some(spec.body.len() as u64),
        });
        table.items.insert(
            id,
            ActiveDownload {
                spec: spec.clone(),
                path: None,
                received: 0,
                paused: false,
                failed_once: false,
                end: None,
            },
        );
    }

    fn download_command(&self, command: EngineCommand, out: &mut Vec<EngineEvent>) {
        let mut table = lock(&self.downloads);
        match command {
            EngineCommand::SetDownloadPath { id, path } => {
                if let Some(d) = table.items.get_mut(&id)
                    && d.end.is_none()
                    && d.path.is_none()
                {
                    d.path = Some(path);
                }
            }
            EngineCommand::PauseDownload { id } => {
                if let Some(d) = table.items.get_mut(&id)
                    && d.end.is_none()
                    && !d.paused
                {
                    d.paused = true;
                    out.push(EngineEvent::DownloadPaused { id });
                }
            }
            EngineCommand::ResumeDownload { id } => {
                if let Some(d) = table.items.get_mut(&id) {
                    if d.paused && d.end.is_none() {
                        d.paused = false;
                        out.push(EngineEvent::DownloadResumed { id });
                    } else if d.end == Some(DownloadEnd::Failed { resumable: true }) {
                        d.end = None;
                        out.push(EngineEvent::DownloadResumed { id });
                    }
                }
            }
            EngineCommand::CancelDownload { id } => {
                if let Some(d) = table.items.get_mut(&id)
                    && matches!(d.end, None | Some(DownloadEnd::Failed { resumable: true }))
                {
                    d.end = Some(DownloadEnd::Cancelled);
                    if let Some(path) = &d.path {
                        let _ = std::fs::remove_file(path);
                    }
                    out.push(EngineEvent::DownloadCancelled { id });
                }
            }
            _ => {}
        }
    }

    /// Append the events of loading the view's current entry.
    /// `url_changed` says whether the view's URL differs from before.
    fn load(
        &self,
        view: ViewId,
        v: &MockView,
        url_changed: bool,
        policy: Option<&Arc<dyn RequestPolicy>>,
        out: &mut Vec<EngineEvent>,
    ) {
        let url = v.current().clone();
        let host = url.host_str().unwrap_or("").to_owned();
        out.push(EngineEvent::LoadStarted {
            view,
            url: url.clone(),
        });
        if url_changed {
            out.push(EngineEvent::UrlChanged {
                view,
                url: url.clone(),
            });
        }
        if self.config.failing_hosts.contains(&host) {
            out.push(EngineEvent::LoadFailed {
                view,
                url,
                error: format!("mock: failed to load {host}"),
            });
            if self.config.error_pages {
                let page = Url::parse("data:text/html;charset=utf-8,error").expect("valid URL");
                out.push(EngineEvent::LoadStarted {
                    view,
                    url: page.clone(),
                });
                out.push(EngineEvent::UrlChanged {
                    view,
                    url: page.clone(),
                });
                out.push(EngineEvent::TitleChanged {
                    view,
                    title: format!("Mock: error page for {host}"),
                });
                out.push(EngineEvent::LoadFinished { view, url: page });
            }
            return;
        }
        if let (Some(policy), Some(subs)) = (policy, self.config.subresources.get(&host)) {
            for (sub_url, resource_type) in subs {
                let request = ResourceRequest {
                    view,
                    url: sub_url.clone(),
                    resource_type: *resource_type,
                    first_party: Some(url.clone()),
                };
                if policy.decide(&request) == RequestDecision::Block {
                    out.push(EngineEvent::ResourceBlocked {
                        view,
                        url: sub_url.clone(),
                    });
                }
            }
        }
        out.push(EngineEvent::TitleChanged {
            view,
            title: format!("Mock: {host}"),
        });
        out.push(EngineEvent::LoadProgress { view, percent: 100 });
        out.push(EngineEvent::LoadFinished { view, url });
        out.push(EngineEvent::NavigationStateChanged {
            view,
            can_go_back: v.index > 0,
            can_go_forward: v.index + 1 < v.history.len(),
        });
    }
}

fn is_running(d: &ActiveDownload) -> bool {
    d.end.is_none() && !d.paused && d.path.is_some()
}

/// Write one chunk of `d` and append the resulting events.
fn pump_one(id: DownloadId, d: &mut ActiveDownload, out: &mut Vec<EngineEvent>) {
    let Some(path) = d.path.clone().filter(|_| is_running(d)) else {
        return;
    };
    let total = d.spec.body.len() as u64;
    let mut end = d.received.saturating_add(d.spec.chunk.max(1) as u64);
    if let Some(limit) = d.spec.fail_after
        && !d.failed_once
        && limit < total
        && d.received < limit
    {
        end = end.min(limit);
    }
    let end = end.min(total);
    // `end` is at most `body.len()`, so the casts back to usize are lossless.
    let chunk = &d.spec.body[d.received as usize..end as usize];
    let written = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut f| f.write_all(chunk));
    if let Err(e) = written {
        d.end = Some(DownloadEnd::Failed { resumable: false });
        out.push(EngineEvent::DownloadFailed {
            id,
            error: format!("mock: write failed: {e}"),
            resumable: false,
        });
        return;
    }
    d.received = end;
    out.push(EngineEvent::DownloadProgress {
        id,
        received_bytes: d.received,
        total_bytes: Some(total),
    });
    if d.received >= total {
        d.end = Some(DownloadEnd::Finished);
        out.push(EngineEvent::DownloadFinished { id, path });
    } else if let Some(limit) = d.spec.fail_after
        && !d.failed_once
        && d.received >= limit
    {
        d.failed_once = true;
        d.end = Some(DownloadEnd::Failed { resumable: true });
        out.push(EngineEvent::DownloadFailed {
            id,
            error: "mock: connection lost".into(),
            resumable: true,
        });
    }
}

/// Number of case-insensitive, non-overlapping occurrences of `needle` in `hay`.
fn count_matches(hay: &str, needle: &str) -> u32 {
    if needle.is_empty() {
        return 0;
    }
    let (hay, needle) = (hay.to_lowercase(), needle.to_lowercase());
    u32::try_from(hay.matches(needle.as_str()).count()).unwrap_or(u32::MAX)
}

fn get(views: &mut BTreeMap<ViewId, MockView>, view: ViewId) -> Result<&mut MockView, EngineError> {
    views.get_mut(&view).ok_or(EngineError::UnknownView(view))
}

impl BrowserEngine for MockEngine {
    fn name(&self) -> &str {
        "mock"
    }

    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities {
            freeze: true,
            discard: true,
            request_interception: true,
            memory_report: true,
            downloads: true,
        }
    }

    fn execute(&self, command: EngineCommand) -> Result<(), EngineError> {
        let policy = lock(&self.policy).clone();
        let guard = lock(&self.guard).clone();
        let dangerous = |url: &Url| guard.as_ref().is_some_and(|g| g.is_dangerous(url));
        let mut out = Vec::new();
        {
            let mut views = lock(&self.views);
            match command {
                EngineCommand::OpenWindow {
                    window, private, ..
                } => {
                    lock(&self.windows).entry(window).or_insert(private);
                }
                EngineCommand::CloseWindow { window } => {
                    lock(&self.windows).remove(&window);
                    lock(&self.view_windows).retain(|_, w| *w != window);
                }
                EngineCommand::CreateView {
                    view,
                    window,
                    url,
                    visible,
                } => {
                    if views.contains_key(&view) {
                        return Err(EngineError::ViewExists(view));
                    }
                    lock(&self.view_windows).insert(view, window);
                    if let Some(spec) = self.config.downloads.get(&url) {
                        // A download opens no page: the view stays on about:blank.
                        let blank = Url::parse("about:blank").expect("valid url");
                        let v = MockView {
                            history: vec![blank],
                            index: 0,
                            state: ViewState::Live,
                            visible,
                            zoom: 100,
                            find: None,
                        };
                        out.push(EngineEvent::ViewCreated { view });
                        self.request_download(Some(view), &url, spec, &mut out);
                        views.insert(view, v);
                    } else if dangerous(&url) {
                        // Refused: the view stays on about:blank.
                        lock(&self.refused).push((view, url));
                        let blank = Url::parse("about:blank").expect("valid url");
                        out.push(EngineEvent::ViewCreated { view });
                        views.insert(
                            view,
                            MockView {
                                history: vec![blank],
                                index: 0,
                                state: ViewState::Live,
                                visible,
                                zoom: 100,
                                find: None,
                            },
                        );
                    } else {
                        let v = MockView {
                            history: vec![url],
                            index: 0,
                            state: ViewState::Live,
                            visible,
                            zoom: 100,
                            find: None,
                        };
                        out.push(EngineEvent::ViewCreated { view });
                        // A new view has no previous URL, so the URL counts as changed.
                        self.load(view, &v, true, policy.as_ref(), &mut out);
                        views.insert(view, v);
                    }
                }
                EngineCommand::Navigate { view, url } => {
                    let v = get(&mut views, view)?;
                    if let Some(spec) = self.config.downloads.get(&url) {
                        // A download leaves the page and its history untouched.
                        self.request_download(Some(view), &url, spec, &mut out);
                    } else if dangerous(&url) {
                        // Refused before any load: no event, history untouched.
                        lock(&self.refused).push((view, url));
                    } else {
                        let changed = *v.current() != url;
                        v.history.truncate(v.index + 1);
                        v.history.push(url);
                        v.index += 1;
                        if v.state == ViewState::Discarded {
                            v.state = ViewState::Live;
                        }
                        self.load(view, v, changed, policy.as_ref(), &mut out);
                    }
                }
                EngineCommand::Reload { view } => {
                    let v = get(&mut views, view)?;
                    if v.state == ViewState::Discarded {
                        v.state = ViewState::Live;
                    }
                    self.load(view, v, false, policy.as_ref(), &mut out);
                }
                EngineCommand::GoBack { view } => {
                    let v = get(&mut views, view)?;
                    if v.index > 0 {
                        let before = v.current().clone();
                        v.index -= 1;
                        let changed = *v.current() != before;
                        self.load(view, v, changed, policy.as_ref(), &mut out);
                    }
                }
                EngineCommand::GoForward { view } => {
                    let v = get(&mut views, view)?;
                    if v.index + 1 < v.history.len() {
                        let before = v.current().clone();
                        v.index += 1;
                        let changed = *v.current() != before;
                        self.load(view, v, changed, policy.as_ref(), &mut out);
                    }
                }
                EngineCommand::Stop { view } => {
                    get(&mut views, view)?;
                }
                EngineCommand::Find {
                    view,
                    text,
                    forward,
                    find_next,
                } => {
                    let v = get(&mut views, view)?;
                    lock(&self.page_commands).push(EngineCommand::Find {
                        view,
                        text: text.clone(),
                        forward,
                        find_next,
                    });
                    // The page's text is its address: matches are the
                    // case-insensitive occurrences of `text` in it.
                    let count = count_matches(v.current().as_str(), &text);
                    let selected = match (&v.find, find_next, count) {
                        (_, _, 0) => 0,
                        (Some((old, at)), true, n) if *old == text => {
                            if forward {
                                at % n + 1
                            } else {
                                (at + n - 2) % n + 1
                            }
                        }
                        _ => 1,
                    };
                    v.find = Some((text, selected));
                    out.push(EngineEvent::FindResult {
                        view,
                        count,
                        active: selected,
                    });
                }
                EngineCommand::StopFinding { view } => {
                    get(&mut views, view)?.find = None;
                    lock(&self.page_commands).push(EngineCommand::StopFinding { view });
                }
                EngineCommand::SetZoom { view, percent } => {
                    get(&mut views, view)?.zoom = percent;
                    lock(&self.page_commands).push(EngineCommand::SetZoom { view, percent });
                }
                EngineCommand::Print { view } => {
                    get(&mut views, view)?;
                    lock(&self.page_commands).push(EngineCommand::Print { view });
                }
                EngineCommand::ToggleDevTools { view, inspect_at } => {
                    get(&mut views, view)?;
                    lock(&self.page_commands)
                        .push(EngineCommand::ToggleDevTools { view, inspect_at });
                }
                EngineCommand::SetMuted { view, muted } => {
                    get(&mut views, view)?;
                    lock(&self.page_commands).push(EngineCommand::SetMuted { view, muted });
                }
                EngineCommand::ExitFullscreen { view } => {
                    get(&mut views, view)?;
                    lock(&self.page_commands).push(EngineCommand::ExitFullscreen { view });
                }
                EngineCommand::FillLogin {
                    view,
                    origin,
                    username,
                    password,
                } => {
                    // The mock has no page: it only records the fill.
                    get(&mut views, view)?;
                    lock(&self.page_commands).push(EngineCommand::FillLogin {
                        view,
                        origin,
                        username,
                        password,
                    });
                }
                EngineCommand::ResolvePermission { request_id, allow } => {
                    // The mock has no page: it only records the answer.
                    lock(&self.page_commands)
                        .push(EngineCommand::ResolvePermission { request_id, allow });
                }
                EngineCommand::SetVisible { view, visible } => {
                    get(&mut views, view)?.visible = visible;
                }
                EngineCommand::Freeze { view } => {
                    let v = get(&mut views, view)?;
                    if v.state == ViewState::Live {
                        v.state = ViewState::Frozen;
                    }
                }
                EngineCommand::Unfreeze { view } => {
                    let v = get(&mut views, view)?;
                    if v.state == ViewState::Frozen {
                        v.state = ViewState::Live;
                    }
                }
                EngineCommand::Discard { view } => {
                    get(&mut views, view)?.state = ViewState::Discarded;
                }
                EngineCommand::CloseView { view } => {
                    if views.remove(&view).is_none() {
                        return Err(EngineError::UnknownView(view));
                    }
                    out.push(EngineEvent::ViewClosed { view });
                }
                EngineCommand::RequestMemoryReport => {
                    let mut processes = vec![ProcessMemory {
                        kind: ProcessKind::Browser,
                        bytes: self.config.browser_bytes,
                        views: Vec::new(),
                    }];
                    for (id, v) in views.iter() {
                        let bytes = match v.state {
                            ViewState::Live => self.config.renderer_bytes,
                            ViewState::Frozen => {
                                self.config.renderer_bytes / 100
                                    * u64::from(self.config.frozen_percent)
                                    + self.config.renderer_bytes % 100
                                        * u64::from(self.config.frozen_percent)
                                        / 100
                            }
                            ViewState::Discarded => continue,
                        };
                        processes.push(ProcessMemory {
                            kind: ProcessKind::Renderer,
                            bytes,
                            views: vec![*id],
                        });
                    }
                    out.push(EngineEvent::MemoryReport(MemoryReport { processes }));
                }
                EngineCommand::StartDownload { view, url } => {
                    if let Some(view) = view {
                        get(&mut views, view)?;
                    }
                    if let Some(spec) = self.config.downloads.get(&url) {
                        self.request_download(view, &url, spec, &mut out);
                    } else {
                        let mut table = lock(&self.downloads);
                        table.next_id += 1;
                        let id = DownloadId(table.next_id);
                        out.push(EngineEvent::DownloadFailed {
                            id,
                            error: format!("mock: no download at {url}"),
                            resumable: false,
                        });
                    }
                }
                command @ (EngineCommand::SetDownloadPath { .. }
                | EngineCommand::PauseDownload { .. }
                | EngineCommand::ResumeDownload { .. }
                | EngineCommand::CancelDownload { .. }) => {
                    self.download_command(command, &mut out);
                }
                #[allow(unreachable_patterns)]
                _ => return Err(EngineError::Unsupported("command")),
            }
        }
        // Emit after releasing locks so a sink may call back into the engine.
        for event in out {
            self.sink.emit(event);
        }
        Ok(())
    }

    fn set_request_policy(&self, policy: Option<Arc<dyn RequestPolicy>>) {
        *lock(&self.policy) = policy;
    }

    fn set_navigation_guard(&self, guard: Option<Arc<dyn NavigationGuard>>) {
        *lock(&self.guard) = guard;
    }

    fn set_search_engine_name(&self, name: &str) {
        *lock(&self.search_name) = Some(name.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    fn setup(config: MockConfig) -> (MockEngine, Arc<RecordingSink>) {
        let sink = Arc::new(RecordingSink::new());
        (MockEngine::with_config(sink.clone(), config), sink)
    }

    fn create(e: &MockEngine, id: u64, url: &str) {
        e.execute(EngineCommand::CreateView {
            view: ViewId(id),
            window: WindowId(0),
            url: u(url),
            visible: true,
        })
        .unwrap();
    }

    fn report(e: &MockEngine, sink: &RecordingSink) -> MemoryReport {
        sink.take();
        e.execute(EngineCommand::RequestMemoryReport).unwrap();
        match sink.take().pop() {
            Some(EngineEvent::MemoryReport(r)) => r,
            other => panic!("expected report, got {other:?}"),
        }
    }

    struct BlockHost(&'static str);
    impl RequestPolicy for BlockHost {
        fn decide(&self, r: &ResourceRequest) -> RequestDecision {
            if r.url.host_str() == Some(self.0) {
                RequestDecision::Block
            } else {
                RequestDecision::Allow
            }
        }
    }

    struct DangerHost(&'static str);
    impl NavigationGuard for DangerHost {
        fn is_dangerous(&self, url: &Url) -> bool {
            url.host_str() == Some(self.0)
        }
    }

    #[test]
    fn guard_refuses_dangerous_navigation_and_clearing_it_allows() {
        let (e, sink) = setup(MockConfig::default());
        e.set_navigation_guard(Some(Arc::new(DangerHost("bad.test"))));
        create(&e, 1, "https://a.test/");
        sink.take();
        e.execute(EngineCommand::Navigate {
            view: ViewId(1),
            url: u("https://bad.test/x"),
        })
        .unwrap();
        // Nothing loads, no event, the history is untouched.
        assert!(sink.take().is_empty());
        assert_eq!(
            e.refused_navigations(),
            vec![(ViewId(1), u("https://bad.test/x"))]
        );
        e.execute(EngineCommand::GoBack { view: ViewId(1) })
            .unwrap();
        assert!(sink.take().is_empty());
        // A dangerous first URL leaves the view on about:blank.
        create(&e, 2, "https://bad.test/");
        assert_eq!(e.refused_navigations().len(), 2);
        // Other sites still load.
        sink.take();
        e.execute(EngineCommand::Navigate {
            view: ViewId(1),
            url: u("https://ok.test/"),
        })
        .unwrap();
        assert!(!sink.take().is_empty());
        e.set_navigation_guard(None);
        e.execute(EngineCommand::Navigate {
            view: ViewId(1),
            url: u("https://bad.test/"),
        })
        .unwrap();
        assert!(!sink.take().is_empty());
        assert_eq!(e.refused_navigations().len(), 2);
    }

    #[test]
    fn successful_navigation_event_order() {
        let (e, sink) = setup(MockConfig::default());
        create(&e, 1, "https://a.test/");
        let v = ViewId(1);
        assert_eq!(
            sink.take(),
            vec![
                EngineEvent::ViewCreated { view: v },
                EngineEvent::LoadStarted {
                    view: v,
                    url: u("https://a.test/")
                },
                EngineEvent::UrlChanged {
                    view: v,
                    url: u("https://a.test/")
                },
                EngineEvent::TitleChanged {
                    view: v,
                    title: "Mock: a.test".into()
                },
                EngineEvent::LoadProgress {
                    view: v,
                    percent: 100
                },
                EngineEvent::LoadFinished {
                    view: v,
                    url: u("https://a.test/")
                },
                EngineEvent::NavigationStateChanged {
                    view: v,
                    can_go_back: false,
                    can_go_forward: false
                },
            ]
        );
        e.execute(EngineCommand::Navigate {
            view: v,
            url: u("https://b.test/"),
        })
        .unwrap();
        let ev = sink.take();
        assert_eq!(ev.len(), 6);
        assert!(matches!(ev[0], EngineEvent::LoadStarted { .. }));
        assert!(matches!(ev[1], EngineEvent::UrlChanged { .. }));
        assert!(matches!(
            ev[5],
            EngineEvent::NavigationStateChanged {
                can_go_back: true,
                can_go_forward: false,
                ..
            }
        ));
        e.execute(EngineCommand::Reload { view: v }).unwrap();
        assert!(
            !sink
                .take()
                .iter()
                .any(|x| matches!(x, EngineEvent::UrlChanged { .. }))
        );
    }

    #[test]
    fn failing_host_emits_load_failed_only() {
        let mut cfg = MockConfig::default();
        cfg.failing_hosts.insert("bad.test".into());
        let (e, sink) = setup(cfg);
        create(&e, 1, "https://bad.test/");
        let ev = sink.take();
        assert!(
            ev.iter()
                .any(|x| matches!(x, EngineEvent::LoadFailed { .. }))
        );
        assert!(
            !ev.iter()
                .any(|x| matches!(x, EngineEvent::LoadFinished { .. }))
        );
        assert!(matches!(ev.last(), Some(EngineEvent::LoadFailed { .. })));
    }

    #[test]
    fn back_forward_truncate_and_edges() {
        let (e, sink) = setup(MockConfig::default());
        let v = ViewId(1);
        create(&e, 1, "https://a.test/");
        for h in ["https://b.test/", "https://c.test/"] {
            e.execute(EngineCommand::Navigate { view: v, url: u(h) })
                .unwrap();
        }
        sink.take();
        e.execute(EngineCommand::GoBack { view: v }).unwrap();
        let ev = sink.take();
        assert!(ev.contains(&EngineEvent::UrlChanged {
            view: v,
            url: u("https://b.test/")
        }));
        assert!(matches!(
            ev.last(),
            Some(EngineEvent::NavigationStateChanged {
                can_go_back: true,
                can_go_forward: true,
                ..
            })
        ));
        // Navigate truncates forward history.
        e.execute(EngineCommand::Navigate {
            view: v,
            url: u("https://d.test/"),
        })
        .unwrap();
        sink.take();
        e.execute(EngineCommand::GoForward { view: v }).unwrap();
        assert!(sink.take().is_empty());
        e.execute(EngineCommand::GoBack { view: v }).unwrap();
        e.execute(EngineCommand::GoBack { view: v }).unwrap();
        sink.take();
        e.execute(EngineCommand::GoBack { view: v }).unwrap();
        assert!(sink.take().is_empty());
    }

    #[test]
    fn freeze_reduces_and_discard_removes_then_navigate_revives() {
        let (e, sink) = setup(MockConfig::default());
        let v = ViewId(1);
        create(&e, 1, "https://a.test/");
        let live = report(&e, &sink);
        assert_eq!(live.total_bytes(), 230 * MIB);
        e.execute(EngineCommand::Freeze { view: v }).unwrap();
        e.execute(EngineCommand::Freeze { view: v }).unwrap();
        let frozen = report(&e, &sink);
        assert_eq!(frozen.total_bytes(), 80 * MIB + 60 * MIB);
        e.execute(EngineCommand::Unfreeze { view: v }).unwrap();
        assert_eq!(report(&e, &sink).total_bytes(), 230 * MIB);
        e.execute(EngineCommand::Discard { view: v }).unwrap();
        e.execute(EngineCommand::Discard { view: v }).unwrap();
        let discarded = report(&e, &sink);
        assert_eq!(discarded.processes.len(), 1);
        assert_eq!(discarded.total_bytes(), 80 * MIB);
        e.execute(EngineCommand::Unfreeze { view: v }).unwrap();
        assert_eq!(report(&e, &sink).processes.len(), 1);
        e.execute(EngineCommand::Navigate {
            view: v,
            url: u("https://b.test/"),
        })
        .unwrap();
        let revived = report(&e, &sink);
        assert_eq!(revived.processes.len(), 2);
        assert_eq!(revived.processes[1].views, vec![v]);
        e.execute(EngineCommand::Discard { view: v }).unwrap();
        e.execute(EngineCommand::Reload { view: v }).unwrap();
        assert_eq!(report(&e, &sink).processes.len(), 2);
    }

    #[test]
    fn unknown_view_and_duplicate_create() {
        let (e, _sink) = setup(MockConfig::default());
        let v = ViewId(9);
        assert_eq!(
            e.execute(EngineCommand::Reload { view: v }),
            Err(EngineError::UnknownView(v))
        );
        create(&e, 9, "https://a.test/");
        assert_eq!(
            e.execute(EngineCommand::CreateView {
                view: v,
                window: WindowId(0),
                url: u("https://a.test/"),
                visible: false
            }),
            Err(EngineError::ViewExists(v))
        );
    }

    #[test]
    fn policy_blocks_and_default_allows() {
        let mut cfg = MockConfig::default();
        cfg.subresources.insert(
            "a.test".into(),
            vec![
                (u("https://ads.test/x.js"), ResourceType::Script),
                (u("https://cdn.test/y.png"), ResourceType::Image),
            ],
        );
        let (e, sink) = setup(cfg);
        let v = ViewId(1);
        create(&e, 1, "https://a.test/");
        assert!(
            !sink
                .take()
                .iter()
                .any(|x| matches!(x, EngineEvent::ResourceBlocked { .. }))
        );
        e.set_request_policy(Some(Arc::new(BlockHost("ads.test"))));
        e.execute(EngineCommand::Reload { view: v }).unwrap();
        let ev = sink.take();
        let blocked: Vec<_> = ev
            .iter()
            .filter(|x| matches!(x, EngineEvent::ResourceBlocked { .. }))
            .collect();
        assert_eq!(
            blocked,
            vec![&EngineEvent::ResourceBlocked {
                view: v,
                url: u("https://ads.test/x.js")
            }]
        );
        assert!(
            ev.iter()
                .any(|x| matches!(x, EngineEvent::LoadFinished { .. }))
        );
        e.set_request_policy(None);
        e.execute(EngineCommand::Reload { view: v }).unwrap();
        assert!(
            !sink
                .take()
                .iter()
                .any(|x| matches!(x, EngineEvent::ResourceBlocked { .. }))
        );
    }

    #[test]
    fn closed_view_is_unknown() {
        let (e, sink) = setup(MockConfig::default());
        let v = ViewId(1);
        create(&e, 1, "https://a.test/");
        sink.take();
        e.execute(EngineCommand::CloseView { view: v }).unwrap();
        assert_eq!(sink.take(), vec![EngineEvent::ViewClosed { view: v }]);
        for c in [
            EngineCommand::Reload { view: v },
            EngineCommand::Freeze { view: v },
            EngineCommand::CloseView { view: v },
        ] {
            assert_eq!(e.execute(c), Err(EngineError::UnknownView(v)));
        }
    }

    #[test]
    fn capabilities_all_true() {
        let (e, _) = setup(MockConfig::default());
        let c = e.capabilities();
        assert!(c.freeze && c.discard && c.request_interception && c.memory_report && c.downloads);
        assert_eq!(e.name(), "mock");
    }

    // ---- downloads ----

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static N: AtomicU64 = AtomicU64::new(0);
            let n = N.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("tower-mock-dl-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn file(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const DL: &str = "https://files.test/a.bin";

    fn body() -> Vec<u8> {
        (0..=255u8).cycle().take(1000).collect()
    }

    fn dl_setup(spec: MockDownload) -> (MockEngine, Arc<RecordingSink>) {
        let mut cfg = MockConfig::default();
        cfg.downloads.insert(u(DL), spec);
        setup(cfg)
    }

    fn start(e: &MockEngine, sink: &RecordingSink) -> DownloadId {
        e.execute(EngineCommand::StartDownload {
            view: None,
            url: u(DL),
        })
        .unwrap();
        match sink.take().as_slice() {
            [EngineEvent::DownloadRequested { id, .. }] => *id,
            other => panic!("expected one request, got {other:?}"),
        }
    }

    fn set_path(e: &MockEngine, id: DownloadId, path: &Path) {
        e.execute(EngineCommand::SetDownloadPath {
            id,
            path: path.to_path_buf(),
        })
        .unwrap();
    }

    fn cmd(e: &MockEngine, c: EngineCommand) {
        e.execute(c).unwrap();
    }

    fn received(ev: &[EngineEvent]) -> Vec<u64> {
        ev.iter()
            .filter_map(|x| match x {
                EngineEvent::DownloadProgress { received_bytes, .. } => Some(*received_bytes),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn download_runs_to_end_with_monotonic_progress() {
        let dir = TempDir::new();
        let path = dir.file("a.bin");
        let spec = MockDownload::new("a.bin", body())
            .with_mime("application/octet-stream")
            .with_chunk(300);
        let (e, sink) = dl_setup(spec);
        e.execute(EngineCommand::StartDownload {
            view: None,
            url: u(DL),
        })
        .unwrap();
        let ev = sink.take();
        let id = DownloadId(1);
        assert_eq!(
            ev,
            vec![EngineEvent::DownloadRequested {
                id,
                view: None,
                url: u(DL),
                suggested_name: "a.bin".into(),
                mime: Some("application/octet-stream".into()),
                total_bytes: Some(1000),
            }]
        );
        set_path(&e, id, &path);
        e.run_downloads_to_end();
        let ev = sink.take();
        assert_eq!(received(&ev), vec![300, 600, 900, 1000]);
        assert_eq!(
            ev.last(),
            Some(&EngineEvent::DownloadFinished {
                id,
                path: path.clone()
            })
        );
        assert_eq!(std::fs::read(&path).unwrap(), body());
        // Nothing more after Finished.
        e.pump_downloads();
        assert!(sink.take().is_empty());
    }

    #[test]
    fn nothing_written_before_set_path() {
        let dir = TempDir::new();
        let path = dir.file("a.bin");
        let (e, sink) = dl_setup(MockDownload::new("a.bin", body()));
        let id = start(&e, &sink);
        e.pump_downloads();
        e.run_downloads_to_end();
        assert!(sink.take().is_empty());
        assert!(!path.exists());
        set_path(&e, id, &path);
        assert!(!path.exists());
        assert!(sink.take().is_empty());
        e.pump_downloads();
        assert!(path.exists());
    }

    #[test]
    fn pause_stops_progress_and_resume_completes_identically() {
        let dir = TempDir::new();
        let path = dir.file("a.bin");
        let (e, sink) = dl_setup(MockDownload::new("a.bin", body()).with_chunk(400));
        let id = start(&e, &sink);
        set_path(&e, id, &path);
        e.pump_downloads();
        cmd(&e, EngineCommand::PauseDownload { id });
        sink.take();
        e.pump_downloads();
        e.run_downloads_to_end();
        assert!(sink.take().is_empty());
        assert_eq!(std::fs::read(&path).unwrap(), body()[..400]);
        // A second pause is ignored.
        cmd(&e, EngineCommand::PauseDownload { id });
        assert!(sink.take().is_empty());
        cmd(&e, EngineCommand::ResumeDownload { id });
        assert_eq!(sink.take(), vec![EngineEvent::DownloadResumed { id }]);
        e.run_downloads_to_end();
        let ev = sink.take();
        assert_eq!(received(&ev), vec![800, 1000]);
        assert!(matches!(
            ev.last(),
            Some(EngineEvent::DownloadFinished { .. })
        ));
        assert_eq!(std::fs::read(&path).unwrap(), body());
    }

    #[test]
    fn resumable_failure_then_resume_completes_identically() {
        let dir = TempDir::new();
        let path = dir.file("a.bin");
        let spec = MockDownload::new("a.bin", body())
            .with_chunk(300)
            .with_fail_after(450);
        let (e, sink) = dl_setup(spec);
        let id = start(&e, &sink);
        set_path(&e, id, &path);
        e.run_downloads_to_end();
        let ev = sink.take();
        assert_eq!(received(&ev), vec![300, 450]);
        assert!(matches!(
            ev.last(),
            Some(EngineEvent::DownloadFailed {
                resumable: true,
                ..
            })
        ));
        assert_eq!(std::fs::read(&path).unwrap(), body()[..450]);
        // Silent until resumed.
        e.pump_downloads();
        assert!(sink.take().is_empty());
        cmd(&e, EngineCommand::ResumeDownload { id });
        assert_eq!(sink.take(), vec![EngineEvent::DownloadResumed { id }]);
        e.run_downloads_to_end();
        let ev = sink.take();
        assert_eq!(received(&ev), vec![750, 1000]);
        assert!(matches!(
            ev.last(),
            Some(EngineEvent::DownloadFinished { .. })
        ));
        assert_eq!(std::fs::read(&path).unwrap(), body());
    }

    #[test]
    fn cancel_deletes_partial_file_and_stops_events() {
        let dir = TempDir::new();
        let path = dir.file("a.bin");
        let (e, sink) = dl_setup(MockDownload::new("a.bin", body()).with_chunk(100));
        let id = start(&e, &sink);
        set_path(&e, id, &path);
        e.pump_downloads();
        assert!(path.exists());
        sink.take();
        cmd(&e, EngineCommand::CancelDownload { id });
        assert_eq!(sink.take(), vec![EngineEvent::DownloadCancelled { id }]);
        assert!(!path.exists());
        e.run_downloads_to_end();
        for c in [
            EngineCommand::PauseDownload { id },
            EngineCommand::ResumeDownload { id },
            EngineCommand::CancelDownload { id },
        ] {
            cmd(&e, c);
        }
        assert!(sink.take().is_empty());
        assert!(!path.exists());
    }

    #[test]
    fn unknown_ids_are_ignored() {
        let dir = TempDir::new();
        let (e, sink) = setup(MockConfig::default());
        let id = DownloadId(77);
        for c in [
            EngineCommand::SetDownloadPath {
                id,
                path: dir.file("x"),
            },
            EngineCommand::PauseDownload { id },
            EngineCommand::ResumeDownload { id },
            EngineCommand::CancelDownload { id },
        ] {
            cmd(&e, c);
        }
        e.pump_downloads();
        e.run_downloads_to_end();
        assert!(sink.take().is_empty());
        assert!(!dir.file("x").exists());
    }

    #[test]
    fn start_download_unknown_url_fails_for_good() {
        let (e, sink) = setup(MockConfig::default());
        cmd(
            &e,
            EngineCommand::StartDownload {
                view: None,
                url: u("https://nope.test/f"),
            },
        );
        let ev = sink.take();
        assert!(matches!(
            ev.as_slice(),
            [EngineEvent::DownloadFailed {
                resumable: false,
                ..
            }]
        ));
        let Some(EngineEvent::DownloadFailed { id, .. }) = ev.first() else {
            unreachable!()
        };
        cmd(&e, EngineCommand::ResumeDownload { id: *id });
        assert!(sink.take().is_empty());
    }

    #[test]
    fn navigating_to_download_keeps_page_and_records_no_load() {
        let (e, sink) = dl_setup(MockDownload::new("a.bin", body()));
        let v = ViewId(1);
        create(&e, 1, "https://a.test/");
        sink.take();
        e.execute(EngineCommand::Navigate {
            view: v,
            url: u(DL),
        })
        .unwrap();
        let ev = sink.take();
        assert!(matches!(
            ev.as_slice(),
            [EngineEvent::DownloadRequested { view: Some(w), .. }] if *w == v
        ));
        // History is untouched: back is not possible, reload reloads a.test.
        e.execute(EngineCommand::GoBack { view: v }).unwrap();
        assert!(sink.take().is_empty());
        e.execute(EngineCommand::Reload { view: v }).unwrap();
        assert!(sink.take().contains(&EngineEvent::LoadFinished {
            view: v,
            url: u("https://a.test/")
        }));
        // Memory report still works and the view still has its renderer.
        assert_eq!(report(&e, &sink).processes.len(), 2);
    }

    #[test]
    fn creating_a_view_on_a_download_url_requests_it() {
        let (e, sink) = dl_setup(MockDownload::new("a.bin", body()));
        create(&e, 1, DL);
        let ev = sink.take();
        assert_eq!(ev.len(), 2);
        assert_eq!(ev[0], EngineEvent::ViewCreated { view: ViewId(1) });
        assert!(matches!(
            ev[1],
            EngineEvent::DownloadRequested {
                view: Some(ViewId(1)),
                ..
            }
        ));
    }

    #[test]
    fn find_counts_matches_in_the_address_and_steps_through_them() {
        let (e, sink) = setup(MockConfig::default());
        let v = ViewId(1);
        e.execute(EngineCommand::CreateView {
            view: v,
            window: WindowId(0),
            url: u("https://wiki.example.com/wiki/Wiki"),
            visible: true,
        })
        .unwrap();
        sink.take();
        let find = |text: &str, forward, find_next| EngineCommand::Find {
            view: v,
            text: text.to_owned(),
            forward,
            find_next,
        };
        let result = |count, active| EngineEvent::FindResult {
            view: v,
            count,
            active,
        };
        e.execute(find("WIKI", true, false)).unwrap();
        assert_eq!(sink.take(), vec![result(3, 1)]);
        e.execute(find("WIKI", true, true)).unwrap();
        e.execute(find("WIKI", true, true)).unwrap();
        e.execute(find("WIKI", true, true)).unwrap();
        assert_eq!(sink.take(), vec![result(3, 2), result(3, 3), result(3, 1)]);
        e.execute(find("WIKI", false, true)).unwrap();
        assert_eq!(sink.take(), vec![result(3, 3)]);
        e.execute(find("nothing", true, false)).unwrap();
        assert_eq!(sink.take(), vec![result(0, 0)]);
        e.execute(EngineCommand::StopFinding { view: v }).unwrap();
        e.execute(EngineCommand::SetZoom {
            view: v,
            percent: 150,
        })
        .unwrap();
        assert_eq!(e.zoom_of(v), Some(150));
        assert_eq!(e.page_commands().len(), 8);
        e.execute(EngineCommand::Print { view: v }).unwrap();
        assert_eq!(
            e.page_commands().last(),
            Some(&EngineCommand::Print { view: v })
        );
        e.execute(EngineCommand::ToggleDevTools {
            view: v,
            inspect_at: Some((3, 4)),
        })
        .unwrap();
        assert_eq!(
            e.page_commands().last(),
            Some(&EngineCommand::ToggleDevTools {
                view: v,
                inspect_at: Some((3, 4))
            })
        );
        assert_eq!(
            e.execute(EngineCommand::Print { view: ViewId(9) }),
            Err(EngineError::UnknownView(ViewId(9)))
        );
        assert_eq!(
            e.execute(EngineCommand::StopFinding { view: ViewId(9) }),
            Err(EngineError::UnknownView(ViewId(9)))
        );
        assert_eq!(e.zoom_of(ViewId(9)), None);
        // Mute is recorded for a known view and refused for an unknown one.
        e.execute(EngineCommand::SetMuted {
            view: v,
            muted: true,
        })
        .unwrap();
        assert_eq!(
            e.page_commands().last(),
            Some(&EngineCommand::SetMuted {
                view: v,
                muted: true
            })
        );
        assert_eq!(
            e.execute(EngineCommand::SetMuted {
                view: ViewId(9),
                muted: true
            }),
            Err(EngineError::UnknownView(ViewId(9)))
        );
    }
}
