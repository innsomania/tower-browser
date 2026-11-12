//! Runs engine commands on the UI thread.

use std::ffi::c_void;

use cef::{
    BrowserSettings, CefString, ImplBrowser, ImplBrowserHost, ImplFrame, Rect, RuntimeStyle,
    WindowInfo, browser_host_create_browser_sync,
};
use engine_api::{EngineCommand, EngineEvent, Url, ViewId};

use crate::{Inner, PageParent, client};

impl Inner {
    /// Runs one command. Must be called on the UI thread with the page
    /// parent set. Failures are reported to the log and, for loads, as events.
    pub(crate) fn run(&self, command: EngineCommand, parent: PageParent) {
        match command {
            EngineCommand::CreateView { view, url, visible } => {
                self.create_view(view, &url, visible, parent);
            }
            EngineCommand::Navigate { view, url } => {
                match self.views.browser(view).and_then(|b| b.main_frame()) {
                    Some(frame) => frame.load_url(Some(&CefString::from(url.as_str()))),
                    None => tracing::warn!("navigate: view {view:?} has no browser"),
                }
            }
            EngineCommand::Reload { view } => {
                self.with_browser(view, "reload", |b| b.reload());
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
            EngineCommand::SetVisible { view, visible } => {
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
                    Some(host) => host.close_browser(1),
                    // No browser (failed or never created): forget the view here.
                    None => self.emit(EngineEvent::ViewClosed { view }),
                }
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

    fn with_browser(&self, view: ViewId, what: &str, f: impl FnOnce(&mut cef::Browser)) {
        match self.views.browser(view) {
            Some(mut browser) => f(&mut browser),
            None => tracing::warn!("{what}: view {view:?} has no browser"),
        }
    }

    fn create_view(&self, view: ViewId, url: &Url, visible: bool, parent: PageParent) {
        let mut window_info = WindowInfo {
            runtime_style: RuntimeStyle::ALLOY,
            ..WindowInfo::default()
        }
        .set_as_child(
            parent.view as *mut c_void,
            &Rect {
                x: 0,
                y: 0,
                width: parent.width,
                height: parent.height,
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
            None,
        );
        match created {
            // `on_after_created` normally stored it already; this makes it certain.
            Some(browser) => self.views.set_browser(view, browser),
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
