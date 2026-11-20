//! Runs engine commands on the UI thread.

use std::ffi::c_void;

use cef::{
    BrowserSettings, CefString, ImplBrowser, ImplBrowserHost, ImplFrame, ImplTaskManager, Point,
    Rect, RuntimeStyle, TaskInfo, TaskManager, WindowInfo, browser_host_create_browser_sync,
    task_manager_get,
};
use engine_api::{EngineCommand, EngineEvent, Url, ViewId, WindowId};

use crate::resource::{self, TaskRow};
use crate::{Inner, PageParent, client, lock};

thread_local! {
    /// The task manager refreshes process memory only while an instance is
    /// alive, so one is kept on the UI thread from the first command until
    /// shutdown (a fresh one per report would always read 0).
    static TASK_MANAGER: std::cell::RefCell<Option<TaskManager>> =
        const { std::cell::RefCell::new(None) };
}

/// Drops the kept task manager. UI thread; call before CEF shuts down.
pub(crate) fn release_task_manager() {
    TASK_MANAGER.with(|m| m.borrow_mut().take());
}

fn task_manager() -> Option<TaskManager> {
    TASK_MANAGER.with(|m| {
        let mut m = m.borrow_mut();
        if m.is_none() {
            *m = task_manager_get();
        }
        m.clone()
    })
}

impl Inner {
    /// The window a queued command belongs to; `None` when it is not tied to
    /// one (or its view is already gone).
    pub(crate) fn window_of(&self, command: &EngineCommand) -> Option<WindowId> {
        let view = match command {
            EngineCommand::CreateView { window, .. } => return Some(*window),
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
            | EngineCommand::CloseView { view }
            | EngineCommand::StartDownload {
                view: Some(view), ..
            } => *view,
            _ => return None,
        };
        lock(&self.known).get(&view).copied()
    }

    /// `CloseWindow`: forgets the window (a private window's store goes with
    /// it) and closes the browsers it still has. A view without a browser
    /// is reported closed at once.
    pub(crate) fn close_window(&self, window: WindowId) {
        let views: Vec<ViewId> = lock(&self.known)
            .iter()
            .filter(|(_, w)| **w == window)
            .map(|(v, _)| *v)
            .collect();
        lock(&self.windows).close(window);
        for view in views {
            match self.views.browser(view).and_then(|b| b.host()) {
                Some(host) => {
                    host.close_dev_tools();
                    host.close_browser(1);
                }
                None => self.emit(EngineEvent::ViewClosed { view }),
            }
        }
    }

    /// Runs one command. Must be called on the UI thread with the page
    /// parent set. Failures are reported to the log and, for loads, as events.
    pub(crate) fn run(&self, command: EngineCommand, parent: PageParent) {
        // Starts the memory refresh early, so the first report has numbers.
        let _ = task_manager();
        resource::diag(|| format!("run {command:?} window={:?}", self.window_of(&command)));
        match command {
            EngineCommand::CreateView {
                view, url, visible, ..
            } => {
                resource::diag(|| format!("create {view:?} {url} visible={visible}"));
                lock(&self.slots).create(view, &url, visible);
                self.create_view(view, &url, visible, parent);
            }
            EngineCommand::Navigate { view, url } => {
                lock(&self.slots).set_url(view, &url);
                if self.revive(view, Some(&url), parent) {
                    return;
                }
                match self.views.browser(view).and_then(|b| b.main_frame()) {
                    Some(frame) => frame.load_url(Some(&CefString::from(url.as_str()))),
                    None => tracing::warn!("navigate: view {view:?} has no browser"),
                }
            }
            EngineCommand::Reload { view } => {
                // A discarded view reloads its last committed URL in a new browser.
                if self.revive(view, None, parent) {
                    return;
                }
                // On the error page a reload retries the URL that failed.
                let failed = lock(&self.error_pages).remove(&view);
                match failed {
                    Some(url) => match self.views.browser(view).and_then(|b| b.main_frame()) {
                        Some(frame) => frame.load_url(Some(&CefString::from(url.as_str()))),
                        None => tracing::warn!("reload: view {view:?} has no browser"),
                    },
                    None => self.with_browser(view, "reload", |b| b.reload()),
                }
            }
            EngineCommand::Stop { view } => {
                self.with_browser(view, "stop", |b| b.stop_load());
            }
            EngineCommand::GoBack { view } => {
                self.with_browser(view, "go back", |b| b.go_back());
            }
            EngineCommand::GoForward { view } => {
                self.with_browser(view, "go forward", |b| b.go_forward());
            }
            EngineCommand::Find {
                view,
                text,
                forward,
                find_next,
            } => {
                // Case-insensitive; the highlights of every match come from CEF.
                self.with_browser_host(view, "find", |h| {
                    h.find(
                        Some(&CefString::from(text.as_str())),
                        i32::from(forward),
                        0,
                        i32::from(find_next),
                    );
                });
            }
            EngineCommand::StopFinding { view } => {
                // Clears the highlights and the selection.
                self.with_browser_host(view, "stop finding", |h| h.stop_finding(1));
            }
            EngineCommand::SetZoom { view, percent } => {
                self.with_browser_host(view, "zoom", |h| {
                    h.set_zoom_level(zoom_level(percent));
                });
            }
            EngineCommand::Print { view } => {
                // The system print dialog (with "Save as PDF") for this page.
                self.with_browser_host(view, "print", |h| h.print());
            }
            EngineCommand::ToggleDevTools { view, inspect_at } => {
                self.toggle_dev_tools(view, inspect_at);
            }
            EngineCommand::SetMuted { view, muted } => {
                self.with_browser_host(view, "mute", |h| h.set_audio_muted(i32::from(muted)));
            }
            EngineCommand::ExitFullscreen { view } => {
                // The page leaves full screen; `on_fullscreen_mode_change`
                // then reports it. `1`: the size changes, the app resizes.
                self.with_browser_host(view, "exit full screen", |h| h.exit_fullscreen(1));
            }
            EngineCommand::FillLogin {
                view,
                origin,
                username,
                password,
            } => self.fill_login(view, &origin, &username, &password),
            EngineCommand::SetVisible { view, visible } => {
                lock(&self.slots).set_visible(view, visible);
                if let Some(host) = self.views.browser(view).and_then(|b| b.host()) {
                    #[cfg(target_os = "macos")]
                    // SAFETY: `host` belongs to a browser still in the view map
                    // (not closed), so `window_handle` is its live `NSView*`;
                    // commands run on the main (CEF UI) thread from `pump`.
                    unsafe {
                        crate::native_mac::set_hidden(host.window_handle(), !visible);
                    }
                    host.was_hidden(i32::from(!visible));
                }
            }
            EngineCommand::CloseView { view } => {
                match self.views.browser(view).and_then(|b| b.host()) {
                    Some(host) => {
                        host.close_dev_tools();
                        host.close_browser(1);
                    }
                    // No browser (failed or never created): forget the view here.
                    None => self.emit(EngineEvent::ViewClosed { view }),
                }
            }
            EngineCommand::Freeze { view } => {
                if lock(&self.slots).freeze(view) {
                    resource::diag(|| format!("freeze {view:?}"));
                    self.with_browser_host(view, "freeze", |h| h.was_hidden(1));
                }
            }
            EngineCommand::Unfreeze { view } => {
                if lock(&self.slots).unfreeze(view) {
                    self.with_browser_host(view, "unfreeze", |h| h.was_hidden(0));
                }
            }
            EngineCommand::Discard { view } => self.discard(view),
            EngineCommand::RequestMemoryReport => self.memory_report(),
            EngineCommand::ResolvePermission { request_id, allow } => {
                self.resolve_permission(request_id, allow);
            }
            EngineCommand::StartDownload { view, url } => self.start_download(view, &url),
            EngineCommand::SetDownloadPath { id, path } => self.set_download_path(id, &path),
            EngineCommand::PauseDownload { id } => self.pause_download(id),
            EngineCommand::ResumeDownload { id } => self.resume_download(id),
            EngineCommand::CancelDownload { id } => self.cancel_download(id),
            // Everything else is rejected in `execute` before it is queued.
            _ => {}
        }
    }

    /// `FillLogin`: re-reads the main frame's URL and fills only when its
    /// origin is `origin` (see `login_bridge`). Never logs the values.
    fn fill_login(
        &self,
        view: ViewId,
        origin: &str,
        username: &str,
        password: &engine_api::Secret,
    ) {
        let Some(frame) = self.views.browser(view).and_then(|b| b.main_frame()) else {
            tracing::warn!("fill login: view {view:?} has no browser");
            return;
        };
        let url = CefString::from(&frame.url()).to_string();
        let protected = self.is_protected_view(view);
        match crate::login_bridge::fill_script_for(&url, origin, protected, username, password) {
            Some(script) => {
                frame.execute_java_script(Some(&CefString::from(script.as_str())), None, 0);
            }
            None => tracing::debug!("fill login refused for {view:?}: not the login's page"),
        }
    }

    fn with_browser(&self, view: ViewId, what: &str, f: impl FnOnce(&mut cef::Browser)) {
        match self.views.browser(view) {
            Some(mut browser) => f(&mut browser),
            None => tracing::warn!("{what}: view {view:?} has no browser"),
        }
    }

    fn with_browser_host(&self, view: ViewId, what: &str, f: impl FnOnce(&cef::BrowserHost)) {
        match self.views.browser(view).and_then(|b| b.host()) {
            Some(host) => f(&host),
            None => tracing::warn!("{what}: view {view:?} has no browser"),
        }
    }

    /// Frees the view's renderer memory but keeps the view known: the
    /// browser is closed (without a `ViewClosed`) and a later `Navigate` or
    /// `Reload` creates a new one. The shared renderer process is not killed;
    /// it exits by itself when its last browser closes.
    fn discard(&self, view: ViewId) {
        let Some(browser) = self.views.browser(view) else {
            tracing::warn!("discard: view {view:?} has no browser");
            return;
        };
        // A view that shows the error page comes back at the URL that failed.
        let failed = lock(&self.error_pages).remove(&view);
        let committed = failed.or_else(|| {
            browser
                .main_frame()
                .and_then(|f| Url::parse(&CefString::from(&f.url()).to_string()).ok())
                .filter(|u| u.as_str() != "about:blank")
        });
        {
            let mut slots = lock(&self.slots);
            if !slots.discard(view, committed) {
                return;
            }
            slots.mark_discarding(browser.identifier());
        }
        // Out of the map first: commands and reports no longer see it.
        self.views.remove(view);
        resource::diag(|| format!("discard {view:?}"));
        if let Some(host) = browser.host() {
            host.close_dev_tools();
            host.close_browser(1);
        }
    }

    /// `ToggleDevTools`: opens the developer tools in their own window, or
    /// closes them (see `dev_tools`). Refused in a protected view. No client
    /// is passed, so the tools' browser sends the app no event; it uses the
    /// inspected browser's own request context (a private view's tools stay
    /// in its private store). A user closing the tools window needs nothing
    /// here: `has_dev_tools` then reports false.
    fn toggle_dev_tools(&self, view: ViewId, inspect_at: Option<(i32, i32)>) {
        let protected = self.is_protected_view(view);
        let Some(host) = self.views.browser(view).and_then(|b| b.host()) else {
            tracing::warn!("developer tools: view {view:?} has no browser");
            return;
        };
        match crate::dev_tools::step(protected, host.has_dev_tools() == 1, inspect_at) {
            crate::dev_tools::Step::Refuse => {
                tracing::info!("developer tools refused in a protected view");
            }
            crate::dev_tools::Step::Close => host.close_dev_tools(),
            crate::dev_tools::Step::Open(at) => {
                let window_info = WindowInfo {
                    runtime_style: RuntimeStyle::ALLOY,
                    bounds: Rect {
                        x: 0,
                        y: 0,
                        width: crate::dev_tools::WINDOW_WIDTH,
                        height: crate::dev_tools::WINDOW_HEIGHT,
                    },
                    ..WindowInfo::default()
                };
                let point = at.map(|(x, y)| Point { x, y });
                host.show_dev_tools(
                    Some(&window_info),
                    None,
                    Some(&BrowserSettings::default()),
                    point.as_ref(),
                );
            }
        }
    }

    /// If `view` is discarded, creates a new browser for it in the same
    /// native slot and returns true. `url` overrides the remembered URL.
    fn revive(&self, view: ViewId, url: Option<&Url>, parent: PageParent) -> bool {
        let Some(slot) = lock(&self.slots).begin_revive(view, url.cloned()) else {
            return false;
        };
        resource::diag(|| format!("revive {view:?} at {}", slot.url));
        self.create_view(view, &slot.url, slot.visible, parent);
        lock(&self.slots).take_reviving(view);
        true
    }

    /// Answers `RequestMemoryReport` from CEF's task manager (UI thread).
    fn memory_report(&self) {
        let Some(manager) = task_manager() else {
            tracing::warn!("memory report: no task manager");
            self.emit(EngineEvent::MemoryReport(
                engine_api::MemoryReport::default(),
            ));
            return;
        };
        let mut ids = vec![0_i64; manager.tasks_count()];
        manager.task_ids_list(Some(&mut ids));
        let tasks: Vec<TaskRow> = ids
            .into_iter()
            .filter_map(|id| read_task(&manager, id))
            .collect();
        let view_tasks: Vec<(ViewId, i64)> = self
            .views
            .all()
            .into_iter()
            .map(|(view, browser)| (view, manager.task_id_for_browser_id(browser.identifier())))
            .collect();
        let report = resource::build_report(&tasks, &view_tasks);
        resource::diag(|| format!("memory report {:?}", report.processes));
        self.emit(EngineEvent::MemoryReport(report));
    }

    fn create_view(&self, view: ViewId, url: &Url, visible: bool, parent: PageParent) {
        // A private window's pages use its own in-memory store. If that store
        // does not exist, nothing is created: the shared one would keep the
        // page's data in the profile.
        let window = lock(&self.known).get(&view).copied();
        let (private, mut context) = window
            .and_then(|w| {
                lock(&self.windows)
                    .get(w)
                    .map(|s| (s.private, s.context.clone()))
            })
            .unwrap_or((false, None));
        if private && context.is_none() {
            tracing::error!("no private data store for {view:?}; no browser created");
            self.emit(EngineEvent::LoadFailed {
                view,
                url: url.clone(),
                error: "the engine could not create a private data store".to_owned(),
            });
            self.emit(EngineEvent::ViewClosed { view });
            return;
        }
        // Size of the container now, not when the app started: the window may
        // have been resized since.
        // SAFETY: `parent.view` is the page container, alive for the process
        // (see `set_page_parent`); commands run on the main thread.
        let (width, height) = unsafe { crate::native_mac::view_size(parent.view as *mut c_void) }
            .unwrap_or((parent.width, parent.height));
        let mut window_info = WindowInfo {
            runtime_style: RuntimeStyle::ALLOY,
            ..WindowInfo::default()
        }
        .set_as_child(
            parent.view as *mut c_void,
            &Rect {
                x: 0,
                y: 0,
                width,
                height,
            },
        );
        window_info.hidden = i32::from(!visible);
        let mut client = client::new_client(view, &self.shared());
        let created = browser_host_create_browser_sync(
            Some(&window_info),
            Some(&mut client),
            Some(&CefString::from(url.as_str())),
            Some(&BrowserSettings::default()),
            None,
            context.as_mut(),
        );
        match created {
            // `on_after_created` normally stored it already; this makes it certain.
            Some(browser) => {
                if let Some(host) = browser.host() {
                    // SAFETY: the browser was just created and is open, so
                    // `window_handle` is its live `NSView*`; main thread.
                    unsafe { crate::native_mac::fill_parent(host.window_handle()) };
                    host.was_resized();
                    if visible {
                        // A browser that starts visible is shown explicitly,
                        // exactly as `SetVisible` does. A restored active tab is
                        // created before the window is key; without this its
                        // page stayed black until another tab was activated.
                        // SAFETY: same live `NSView*` as above; main thread.
                        #[cfg(target_os = "macos")]
                        unsafe {
                            crate::native_mac::set_hidden(host.window_handle(), false);
                        }
                        host.was_hidden(0);
                    } else {
                        // `window_info.hidden` is not honoured for a child
                        // NSView: a page-opened background tab was stacked on
                        // top of the active page and shown while core-tabs
                        // still counted it as Background (and then froze it).
                        // Hide the native view explicitly, as `SetVisible` does.
                        // SAFETY: same live `NSView*` as above; main thread.
                        #[cfg(target_os = "macos")]
                        unsafe {
                            crate::native_mac::set_hidden(host.window_handle(), true);
                        }
                    }
                }
                self.views.set_browser(view, browser);
            }
            None => {
                tracing::error!("CEF could not create a browser for {view:?}");
                self.emit(EngineEvent::LoadFailed {
                    view,
                    url: url.clone(),
                    error: "the engine could not create a browser".to_owned(),
                });
                // Nothing will ever close this view, so forget it now.
                self.emit(EngineEvent::ViewClosed { view });
            }
        }
    }
}

/// CEF's zoom level for a zoom in percent: Chromium's steps are powers of
/// 1.2 (level 0 is 100 %, level 1 is 120 %).
fn zoom_level(percent: u16) -> f64 {
    (f64::from(percent.clamp(25, 500)) / 100.0).ln() / 1.2_f64.ln()
}

/// Reads one task from the task manager.
///
/// `cef` 156's `ImplTaskManager::task_info` copies the struct it is given and
/// never writes the answer back (every field stays zero), so the C function
/// is called directly.
fn read_task(manager: &TaskManager, id: i64) -> Option<TaskRow> {
    let raw = manager.get_raw();
    // SAFETY: `raw` is the live `cef_task_manager_t` that `manager` keeps
    // alive; `get_task_info` is its own function pointer, called on the UI
    // thread with a properly sized (`size` set) out struct.
    let (ok, info) = unsafe {
        let get = (*raw).get_task_info?;
        let mut info: cef::sys::_cef_task_info_t = TaskInfo::default().into();
        let ok = get(raw, id, &mut info);
        (ok, TaskInfo::from(info))
    };
    (ok == 1).then(|| TaskRow {
        id,
        kind: resource::process_kind(info.type_),
        memory: info.memory,
    })
}

#[cfg(test)]
mod tests {
    use super::zoom_level;

    #[test]
    fn zoom_levels_are_powers_of_one_point_two() {
        assert!(zoom_level(100).abs() < 1e-9);
        assert!((zoom_level(120) - 1.0).abs() < 1e-9);
        assert!(zoom_level(50) < 0.0 && zoom_level(150) > 0.0);
        // Out-of-range values are held to the 25..500 steps.
        assert!((zoom_level(1) - zoom_level(25)).abs() < 1e-9);
        assert!((zoom_level(9000) - zoom_level(500)).abs() < 1e-9);
    }
}
