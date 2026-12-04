//! Engine-independent contract between the Tower core and any web engine package.

use std::path::PathBuf;
use std::sync::Arc;

use thiserror::Error;
pub use url::Url;
use zeroize::Zeroize;

/// The short product name as a literal, for use inside `concat!`. This is the
/// one place that spells the name; everything in [`brand`] comes from it.
#[macro_export]
macro_rules! product_name {
    () => {
        "Tower"
    };
}

/// The product's names.
pub mod brand {
    /// Visible app name; also the name of the main program.
    pub const PRODUCT_NAME: &str = crate::product_name!();
    /// Full product name.
    pub const FULL_NAME: &str = concat!(crate::product_name!(), " Browser");
    /// Lower-case id.
    pub const ID: &str = "tower";
    /// macOS bundle identifier.
    pub const BUNDLE_ID: &str = "app.tower.browser";
    /// File name of the macOS app bundle.
    pub const APP_BUNDLE_NAME: &str = concat!(crate::product_name!(), ".app");
}

/// Identifies one web view (one tab's page); allocated by the caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ViewId(pub u64);

/// Identifies one browser window; allocated by the caller. A window owns the
/// views created for it and, when private, one in-memory data store.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WindowId(pub u64);

/// Identifies one download; assigned by the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DownloadId(pub u64);

/// A secret text (a password) that never shows up in logs: its `Debug`
/// prints `<redacted>`, and its memory is overwritten when it is dropped.
/// Read it only where it must be used, with [`Secret::expose`].
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    /// Wraps `value`.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The secret text. Never log it.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Whether the secret is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// A decoded page icon (favicon): `width` x `height` pixels, 4 bytes per
/// pixel in the order red, green, blue, alpha, alpha NOT premultiplied,
/// rows top to bottom, no padding. The bytes are shared, so cloning is cheap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Favicon {
    /// Width in pixels (at least 1).
    pub width: u32,
    /// Height in pixels (at least 1).
    pub height: u32,
    /// `width * height * 4` bytes of RGBA pixels.
    pub rgba: Arc<[u8]>,
}

impl Favicon {
    /// Largest side accepted, in pixels; bigger icons are not icons.
    pub const MAX_SIDE: u32 = 256;

    /// Builds an icon; `None` when a side is 0 or above [`Self::MAX_SIDE`],
    /// or when `rgba` is not exactly `width * height * 4` bytes.
    #[must_use]
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Option<Self> {
        if width == 0 || height == 0 || width > Self::MAX_SIDE || height > Self::MAX_SIDE {
            return None;
        }
        let expected = usize::try_from(u64::from(width) * u64::from(height) * 4).ok()?;
        (rgba.len() == expected).then(|| Self {
            width,
            height,
            rgba: rgba.into(),
        })
    }
}

/// A permission a page can ask for. Only these four are ever put to the
/// user; the engine denies every other kind (screen sharing, clipboard, MIDI,
/// ...) without asking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum PermissionKind {
    /// Camera (video capture).
    Camera,
    /// Microphone (audio capture).
    Microphone,
    /// The device's location.
    Location,
    /// Showing notifications.
    Notifications,
}

impl PermissionKind {
    /// Stable lower-case name, used for storage and logs.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Camera => "camera",
            Self::Microphone => "microphone",
            Self::Location => "location",
            Self::Notifications => "notifications",
        }
    }

    /// The kind with stable name `name`, or `None`.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        [
            Self::Camera,
            Self::Microphone,
            Self::Location,
            Self::Notifications,
        ]
        .into_iter()
        .find(|k| k.name() == name)
    }
}

/// A command from the core to the engine.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EngineCommand {
    /// Announce a window. Sent once, before the first `CreateView` for it.
    /// A `private` window gets its own in-memory data store (cookies, cache,
    /// storage): nothing of it is written to the profile, and everything is
    /// dropped once the window closes. The engine ignores a window it already
    /// knows.
    ///
    /// A `protected` window (the opt-in "protected room", always `private`
    /// too) adds limits: no cookie is ever sent or saved, no permission
    /// (camera, microphone, location, notifications) is granted.
    OpenWindow {
        /// The new window.
        window: WindowId,
        /// Whether the window is private. Always true for a protected window.
        private: bool,
        /// Whether the window is a protected room (implies `private`).
        protected: bool,
    },
    /// The window is gone and all its views were closed: the engine drops
    /// what it kept for it (a private window's data store).
    CloseWindow {
        /// The window.
        window: WindowId,
    },
    /// Create a view in `window` and start loading `url`.
    CreateView {
        /// The new view.
        view: ViewId,
        /// The window the view belongs to (announced with `OpenWindow`).
        window: WindowId,
        /// Initial page.
        url: Url,
        /// Whether the view starts visible.
        visible: bool,
    },
    /// Navigate the view to `url`.
    Navigate {
        /// Target view.
        view: ViewId,
        /// Destination.
        url: Url,
    },
    /// Reload the current page.
    Reload {
        /// Target view.
        view: ViewId,
    },
    /// Stop loading.
    Stop {
        /// Target view.
        view: ViewId,
    },
    /// Go one entry back in history.
    GoBack {
        /// Target view.
        view: ViewId,
    },
    /// Go one entry forward in history.
    GoForward {
        /// Target view.
        view: ViewId,
    },
    /// Search the page for `text` (case-insensitive) and highlight every
    /// match. With `find_next` false a new search starts (the first match is
    /// selected); with `find_next` true the same text continues to the next
    /// (`forward`) or previous match. The engine answers with `FindResult`.
    Find {
        /// Target view.
        view: ViewId,
        /// Text to look for; the caller never sends an empty text.
        text: String,
        /// Direction of the search.
        forward: bool,
        /// Whether this continues the previous search for the same text.
        find_next: bool,
    },
    /// End the search: remove the highlights and the selection. Ignored if
    /// nothing was searched.
    StopFinding {
        /// Target view.
        view: ViewId,
    },
    /// Show the page at `percent` percent (100 is normal size). The engine
    /// applies it to this view only; the app keeps the per-site levels. A
    /// view that was discarded and revived starts at 100 again.
    SetZoom {
        /// Target view.
        view: ViewId,
        /// Zoom in percent, 25 to 500.
        percent: u16,
    },
    /// Print the page: the system print dialog opens (it also offers "Save as
    /// PDF"). Needs the view's window to be on screen.
    Print {
        /// Target view.
        view: ViewId,
    },
    /// Developer tools of the page. With `inspect_at` `None` this toggles: it
    /// closes the tools when they are open and opens them otherwise. With
    /// `Some((x, y))` the tools open (or stay open) and select the element at
    /// that point of the view (view coordinates, as the context menu reports
    /// them). The tools live in their own window; they are not a view or a
    /// tab and send no events. Views of a protected room refuse the command.
    ToggleDevTools {
        /// Target view.
        view: ViewId,
        /// Element point to inspect, or `None` to toggle.
        inspect_at: Option<(i32, i32)>,
    },
    /// Mute or unmute the page's sound. The engine applies it to this view
    /// only; a view that was discarded and revived starts unmuted.
    SetMuted {
        /// Target view.
        view: ViewId,
        /// Whether the sound is off.
        muted: bool,
    },
    /// Make the page leave full screen (the page asked for it with
    /// `requestFullscreen()` or a video's full-screen button, and the engine
    /// reported `FullscreenChanged { fullscreen: true }`). The engine then
    /// answers with `FullscreenChanged { fullscreen: false }`. Ignored when
    /// the view is not in full screen.
    ExitFullscreen {
        /// Target view.
        view: ViewId,
    },
    /// Fill the page's login form with a saved login. The engine fills only
    /// when the origin (scheme, host, port) of the view's main frame, read
    /// again by the engine itself, equals `origin`; otherwise it does nothing.
    /// It sets the first visible password field and its username field and
    /// sends the page `input` and `change` events. It never submits the form.
    /// Ignored in a protected view and when no field is found.
    FillLogin {
        /// Target view.
        view: ViewId,
        /// Origin the login belongs to, like `https://example.com`.
        origin: String,
        /// Username to put in the username field (may be empty).
        username: String,
        /// Password to put in the password field.
        password: Secret,
    },
    /// Answer a `PermissionRequested` event. `allow` grants exactly what was
    /// requested; otherwise the request is denied. An unknown or already
    /// answered `request_id` is ignored (a request also ends, denied, when
    /// its view closes, its page navigates, or after 60 seconds).
    ResolvePermission {
        /// Id from the `PermissionRequested` event.
        request_id: u64,
        /// Whether the page may have what it asked for.
        allow: bool,
    },
    /// Show or hide the view.
    SetVisible {
        /// Target view.
        view: ViewId,
        /// New visibility.
        visible: bool,
    },
    /// Stop scripts and timers, keep the page in memory with a reduced footprint.
    Freeze {
        /// Target view.
        view: ViewId,
    },
    /// Resume a frozen view.
    Unfreeze {
        /// Target view.
        view: ViewId,
    },
    /// Kill the renderer and free its memory; a later `Navigate` or `Reload` revives the view.
    Discard {
        /// Target view.
        view: ViewId,
    },
    /// Destroy the view.
    CloseView {
        /// Target view.
        view: ViewId,
    },
    /// Ask the engine for a per-process memory report.
    RequestMemoryReport,
    /// Download `url` without navigating, like "save link as". The engine
    /// answers with `DownloadRequested` (or `DownloadFailed`).
    StartDownload {
        /// View the request comes from, if any.
        view: Option<ViewId>,
        /// What to download.
        url: Url,
    },
    /// Tell the engine where to write the download. The engine writes
    /// exactly to this path and only starts after this command; it never
    /// renames or moves the file (the app does that after `DownloadFinished`).
    /// Ignored if the id is unknown, already has a path or has ended.
    SetDownloadPath {
        /// Target download.
        id: DownloadId,
        /// File to stream the bytes into.
        path: PathBuf,
    },
    /// Pause a download. Ignored if the id is unknown or not running.
    PauseDownload {
        /// Target download.
        id: DownloadId,
    },
    /// Resume a paused download, or a download that failed with
    /// `resumable: true`. Ignored if the id is unknown or nothing is paused
    /// or resumable.
    ResumeDownload {
        /// Target download.
        id: DownloadId,
    },
    /// Cancel a download and delete its partial file. Ignored if the id is
    /// unknown or the download already finished, failed for good or was cancelled.
    CancelDownload {
        /// Target download.
        id: DownloadId,
    },
}

/// An event from the engine to the core.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EngineEvent {
    /// A view was created.
    ViewCreated {
        /// The view.
        view: ViewId,
    },
    /// A load began.
    LoadStarted {
        /// The view.
        view: ViewId,
        /// Requested URL.
        url: Url,
    },
    /// Load progress changed.
    LoadProgress {
        /// The view.
        view: ViewId,
        /// Progress from 0 to 100.
        percent: u8,
    },
    /// A load completed.
    LoadFinished {
        /// The view.
        view: ViewId,
        /// Loaded URL.
        url: Url,
    },
    /// A load failed.
    LoadFailed {
        /// The view.
        view: ViewId,
        /// URL that failed.
        url: Url,
        /// Human-readable error.
        error: String,
    },
    /// The view's URL changed.
    UrlChanged {
        /// The view.
        view: ViewId,
        /// New URL.
        url: Url,
    },
    /// The page title changed.
    TitleChanged {
        /// The view.
        view: ViewId,
        /// New title.
        title: String,
    },
    /// The page's icon was loaded (the engine downloaded and decoded it).
    /// Sent once per icon the page announces, for the main frame only; an icon
    /// that cannot be downloaded or decoded sends nothing. A navigation does
    /// not clear it: the core drops the old icon itself when the site changes.
    FaviconChanged {
        /// The view.
        view: ViewId,
        /// The decoded icon.
        favicon: Favicon,
    },
    /// The result of a search started with `Find` (only final results are
    /// sent): `count` matches in the page, the selected one is number `active`
    /// (1-based, 0 when there is no match).
    FindResult {
        /// The view.
        view: ViewId,
        /// Number of matches.
        count: u32,
        /// 1-based number of the selected match; 0 without matches.
        active: u32,
    },
    /// Back/forward availability changed.
    NavigationStateChanged {
        /// The view.
        view: ViewId,
        /// Whether back is possible.
        can_go_back: bool,
        /// Whether forward is possible.
        can_go_forward: bool,
    },
    /// The page entered or left full screen (a video's full-screen button,
    /// `element.requestFullscreen()`, or `ExitFullscreen`). The engine only
    /// reports it: the app makes the view fill the window and, when the page
    /// should leave full screen (Esc handled by the app, tab switch, window
    /// change), sends `ExitFullscreen`.
    FullscreenChanged {
        /// The view.
        view: ViewId,
        /// Whether the page is now in full screen.
        fullscreen: bool,
    },
    /// The main frame of the view has at least one visible password field (a
    /// login form). Sent at most once per page load, after the page's own
    /// scripts ran; the engine never reports it for a protected view or for a
    /// page that is not `http` or `https`. Iframes are not looked at.
    ///
    /// The report comes from a script inside the page, so a page can fake it;
    /// it only ever concerns the page's own origin.
    LoginFormSeen {
        /// The view.
        view: ViewId,
    },
    /// The user submitted a login form in the main frame of the view. Sent
    /// once per submit. `url` is the main frame's address, read by the engine
    /// itself (never taken from the page), so the login can only be offered
    /// for the origin the user is on. The page may have faked the rest.
    LoginSubmitted {
        /// The view.
        view: ViewId,
        /// Address of the main frame when the form was submitted.
        url: Url,
        /// Username as typed (may be empty).
        username: String,
        /// Password as typed (not empty); its `Debug` is redacted.
        password: Secret,
    },
    /// A page asks for camera, microphone, location or notifications. The
    /// engine holds the request until `ResolvePermission` (or until it ends,
    /// see there). Never sent for a protected view (denied by the engine) or
    /// for a request with any other kind (denied without asking). `origin` is
    /// the requesting origin (`scheme://host[:port]`, `https` or `localhost`),
    /// read by the engine itself, never taken from page text; for an iframe it
    /// is the frame's origin.
    PermissionRequested {
        /// The view whose page asks.
        view: ViewId,
        /// Id to answer with.
        request_id: u64,
        /// Requesting origin.
        origin: String,
        /// What is asked for, in a fixed order, no duplicates, not empty.
        kinds: Vec<PermissionKind>,
    },
    /// The page asked to open a new view (popup, target=_blank).
    NewViewRequested {
        /// View that asked.
        opener: ViewId,
        /// Requested URL.
        url: Url,
    },
    /// The user chose "Open link in protected window" in a page's context
    /// menu: the app opens a new protected window whose first tab loads `url`
    /// (only `http` and `https`).
    ProtectedViewRequested {
        /// View whose menu it was.
        opener: ViewId,
        /// The link to open.
        url: Url,
    },
    /// The user chose "Search ... for ..." in a page's context menu: the app
    /// opens a new tab with its chosen search engine for `text`, like a
    /// `NewViewRequested` from `opener`.
    SearchRequested {
        /// View whose menu it was.
        opener: ViewId,
        /// The selected text (not empty).
        text: String,
    },
    /// A subresource was blocked by the request policy.
    ResourceBlocked {
        /// The view.
        view: ViewId,
        /// Blocked URL.
        url: Url,
    },
    /// The view's renderer crashed.
    ViewCrashed {
        /// The view.
        view: ViewId,
    },
    /// The view was closed.
    ViewClosed {
        /// The view.
        view: ViewId,
    },
    /// Answer to `RequestMemoryReport`.
    MemoryReport(MemoryReport),
    /// A download was requested (page navigation or `StartDownload`); the
    /// engine waits for `SetDownloadPath` before writing anything.
    ///
    /// Rules for all download events: after `DownloadFinished`,
    /// `DownloadCancelled`, or `DownloadFailed` with `resumable: false`, the
    /// engine emits nothing more for that id. After `DownloadFailed` with
    /// `resumable: true` it emits nothing until `ResumeDownload`.
    DownloadRequested {
        /// The new download.
        id: DownloadId,
        /// View that triggered it, if any.
        view: Option<ViewId>,
        /// Download URL.
        url: Url,
        /// File name the server or page suggests (not yet sanitized).
        suggested_name: String,
        /// MIME type, if known.
        mime: Option<String>,
        /// Total size in bytes, if known.
        total_bytes: Option<u64>,
    },
    /// Bytes were written to disk.
    DownloadProgress {
        /// The download.
        id: DownloadId,
        /// Bytes written so far.
        received_bytes: u64,
        /// Total size in bytes, if known.
        total_bytes: Option<u64>,
    },
    /// The download was paused.
    DownloadPaused {
        /// The download.
        id: DownloadId,
    },
    /// The download continues from `received_bytes`.
    DownloadResumed {
        /// The download.
        id: DownloadId,
    },
    /// The download is complete.
    DownloadFinished {
        /// The download.
        id: DownloadId,
        /// File the bytes were written to (the path given by `SetDownloadPath`).
        path: PathBuf,
    },
    /// The download failed.
    DownloadFailed {
        /// The download.
        id: DownloadId,
        /// Human-readable error.
        error: String,
        /// Whether `ResumeDownload` can continue it.
        resumable: bool,
    },
    /// The download was cancelled and its partial file deleted.
    DownloadCancelled {
        /// The download.
        id: DownloadId,
    },
}

/// Kind of engine process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ProcessKind {
    /// Main browser process.
    Browser,
    /// Page renderer process.
    Renderer,
    /// GPU process.
    Gpu,
    /// Other helper process.
    Utility,
}

/// Memory used by one engine process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessMemory {
    /// Process kind.
    pub kind: ProcessKind,
    /// Resident bytes.
    pub bytes: u64,
    /// Views hosted by this process.
    pub views: Vec<ViewId>,
}

/// Per-process memory snapshot (a renderer may host several views).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryReport {
    /// All engine processes.
    pub processes: Vec<ProcessMemory>,
}

impl MemoryReport {
    /// Sum of all process bytes, saturating on overflow.
    #[must_use]
    pub fn total_bytes(&self) -> u64 {
        self.processes
            .iter()
            .fold(0u64, |acc, p| acc.saturating_add(p.bytes))
    }
}

/// Type of a subresource request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ResourceType {
    /// Top-level or frame document.
    Document,
    /// Script.
    Script,
    /// Stylesheet.
    Stylesheet,
    /// Image.
    Image,
    /// Font.
    Font,
    /// Audio or video.
    Media,
    /// XHR or fetch.
    Xhr,
    /// Anything else.
    Other,
}

/// A subresource request the engine is about to make.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceRequest {
    /// Requesting view.
    pub view: ViewId,
    /// Requested URL.
    pub url: Url,
    /// Resource type.
    pub resource_type: ResourceType,
    /// URL of the top-level page, if known.
    pub first_party: Option<Url>,
}

/// A local answer for a request, used instead of the network (for example a
/// no-op script or a 1x1 image standing in for a blocked ad resource).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Substitute {
    /// MIME type of `body` (for example `application/javascript`).
    pub mime: String,
    /// Response body.
    pub body: Vec<u8>,
}

/// Outcome of a request policy check.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RequestDecision {
    /// Let the request proceed.
    Allow,
    /// Cancel the request.
    Block,
    /// Do not send the request: the engine must answer it locally with the
    /// body as the given MIME type and status 200 (and must allow the
    /// response to be read cross-origin, as the network answer could be).
    Substitute(Substitute),
}

/// Decides whether a subresource request may proceed.
pub trait RequestPolicy: Send + Sync {
    /// Called synchronously for every subresource; must be fast.
    fn decide(&self, request: &ResourceRequest) -> RequestDecision;

    /// CSS selectors to hide on the page at `page` (the gaps blocked ads
    /// leave). `None` (the default) means nothing is hidden. Must be fast,
    /// must not use the network and must not store anything about the page.
    fn cosmetic_hiding(&self, _page: &Url) -> Option<CosmeticHiding> {
        None
    }

    /// Selectors for the generic rules that match the class and id names a
    /// page at `page` uses. `classes` and `ids` are names without `.` / `#`.
    /// The default returns nothing. Same limits as [`Self::cosmetic_hiding`]:
    /// fast, no network, nothing stored.
    fn generic_hiding(&self, _page: &Url, _classes: &[String], _ids: &[String]) -> Vec<String> {
        Vec::new()
    }
}

/// What to hide on one page, from [`RequestPolicy::cosmetic_hiding`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CosmeticHiding {
    /// CSS selectors specific to the page's host, each to be hidden with
    /// `display: none !important`. Already checked to be safe inside a rule.
    pub hide_selectors: Vec<String>,
    /// Class and id selectors the page's host excepts from generic rules;
    /// kept by the engine only to ask for generic selectors again.
    pub exceptions: Vec<String>,
    /// The page opted out of generic hiding: do not report class/id names.
    pub generichide: bool,
    /// The scriptlet JavaScript for this page, empty when none. To be run in
    /// the page before its own scripts.
    pub injected_script: String,
}

/// Decides whether opening a page in a view's main frame must be stopped and
/// replaced by a warning (known phishing / harmful sites).
pub trait NavigationGuard: Send + Sync {
    /// Called for every main-frame `http` / `https` navigation before any
    /// network request for it; must be fast and must not block.
    fn is_dangerous(&self, url: &Url) -> bool;
}

/// Receives engine events; the engine may call it from any thread.
pub trait EventSink: Send + Sync {
    /// Deliver one event.
    fn emit(&self, event: EngineEvent);
}

/// Optional features an engine supports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EngineCapabilities {
    /// Supports `Freeze`/`Unfreeze`.
    pub freeze: bool,
    /// Supports `Discard`.
    pub discard: bool,
    /// Supports request interception via `RequestPolicy`.
    pub request_interception: bool,
    /// Supports memory reports.
    pub memory_report: bool,
    /// Supports downloads.
    pub downloads: bool,
}

/// Errors returned by an engine.
#[derive(Debug, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum EngineError {
    /// The view does not exist or was closed.
    #[error("unknown view {0:?}")]
    UnknownView(ViewId),
    /// The window was never announced with `OpenWindow`, or is closed.
    #[error("unknown window {0:?}")]
    UnknownWindow(WindowId),
    /// A view with this id already exists.
    #[error("view {0:?} already exists")]
    ViewExists(ViewId),
    /// The engine does not support this operation.
    #[error("unsupported: {0}")]
    Unsupported(&'static str),
    /// Engine-specific failure.
    #[error("engine error: {0}")]
    Engine(String),
}

/// A web engine package; the event sink is supplied at construction.
pub trait BrowserEngine: Send + Sync {
    /// Engine name, e.g. "cef".
    fn name(&self) -> &str;
    /// Features this engine supports.
    fn capabilities(&self) -> EngineCapabilities;
    /// Execute a command.
    ///
    /// # Errors
    /// Returns an [`EngineError`] if the command cannot be carried out.
    fn execute(&self, command: EngineCommand) -> Result<(), EngineError>;
    /// Set or clear the subresource request policy (default: allow all).
    fn set_request_policy(&self, policy: Option<Arc<dyn RequestPolicy>>);
    /// Set or clear the main-frame navigation guard (default: none). A dangerous
    /// navigation is cancelled before any request and the view shows a warning
    /// page; the user can continue anyway for that site in that view. Engines
    /// that cannot guard navigations ignore it.
    fn set_navigation_guard(&self, _guard: Option<Arc<dyn NavigationGuard>>) {}
    /// Tell the engine the display name of the app's search engine, for the
    /// "Search ... for ..." item of its context menu. The app calls it at
    /// start and whenever the choice changes. Default: ignored.
    fn set_search_engine_name(&self, _name: &str) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_redacted_in_debug_output() {
        let secret = Secret::new("hunter2-secret");
        assert_eq!(secret.expose(), "hunter2-secret");
        assert!(!format!("{secret:?}").contains("hunter2"));
        let submitted = EngineEvent::LoginSubmitted {
            view: ViewId(1),
            url: Url::parse("https://example.com/").unwrap(),
            username: "ann".into(),
            password: Secret::new("hunter2-secret"),
        };
        assert!(!format!("{submitted:?}").contains("hunter2"));
        let fill = EngineCommand::FillLogin {
            view: ViewId(1),
            origin: "https://example.com".into(),
            username: "ann".into(),
            password: Secret::new("hunter2-secret"),
        };
        assert!(!format!("{fill:?}").contains("hunter2"));
        assert!(!format!("{:#?}", fill.clone()).contains("hunter2"));
    }

    #[test]
    fn total_bytes_sums_processes() {
        let report = MemoryReport {
            processes: vec![
                ProcessMemory {
                    kind: ProcessKind::Browser,
                    bytes: 10,
                    views: vec![],
                },
                ProcessMemory {
                    kind: ProcessKind::Renderer,
                    bytes: 5,
                    views: vec![ViewId(1)],
                },
            ],
        };
        assert_eq!(report.total_bytes(), 15);
        assert_eq!(MemoryReport::default().total_bytes(), 0);
    }

    #[test]
    fn total_bytes_saturates() {
        let p = |bytes| ProcessMemory {
            kind: ProcessKind::Utility,
            bytes,
            views: vec![],
        };
        let report = MemoryReport {
            processes: vec![p(u64::MAX), p(1)],
        };
        assert_eq!(report.total_bytes(), u64::MAX);
    }

    #[test]
    fn download_id_orders() {
        assert!(DownloadId(1) < DownloadId(2));
        assert!(!EngineCapabilities::default().downloads);
    }

    #[test]
    fn favicon_checks_its_size() {
        let ok = Favicon::new(2, 1, vec![0; 8]).expect("valid icon");
        assert_eq!((ok.width, ok.height, ok.rgba.len()), (2, 1, 8));
        assert!(Favicon::new(2, 1, vec![0; 7]).is_none());
        assert!(Favicon::new(0, 1, vec![]).is_none());
        assert!(Favicon::new(1, 0, vec![]).is_none());
        let big = Favicon::MAX_SIDE + 1;
        assert!(Favicon::new(big, 1, vec![0; big as usize * 4]).is_none());
    }

    #[test]
    fn view_id_orders() {
        assert!(ViewId(1) < ViewId(2));
        assert!(WindowId(1) < WindowId(2));
    }
}
