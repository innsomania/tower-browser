//! Command handling for CEF engine (stub).

use std::sync::Arc;
use std::path::PathBuf;

use engine_api::{
    EngineCommand, EngineError, EngineEvent, ViewId, DownloadId, Url,
    ResourceRequest, ResourceType, RequestDecision,
};
use tokio::sync::mpsc;
use tracing::{debug, error, info, warn};

use crate::view_map::ViewMap;
use cef::{ImplBrowser, ImplDownloadItemCallback, ImplFrame};

use crate::NativeWindowHandle;

/// Handles commands from the core to the engine.
pub struct CommandHandler {
    view_map: Arc<ViewMap>,
    request_policy: Arc<std::sync::Mutex<Option<Arc<dyn engine_api::RequestPolicy>>>>,
    event_sink: Arc<dyn engine_api::EventSink>,
    download_sender: mpsc::UnboundedSender<DownloadCommand>,
    /// Native window handle for CEF browser creation (macOS: NSView*)
    native_window_handle: Arc<std::sync::Mutex<Option<Arc<NativeWindowHandle>>>>,
}

#[derive(Debug)]
enum DownloadCommand {
    SetPath { id: DownloadId, path: PathBuf },
    Pause { id: DownloadId },
    Resume { id: DownloadId },
    Cancel { id: DownloadId },
}

impl CommandHandler {
    pub fn new(
        view_map: Arc<ViewMap>,
        request_policy: Arc<std::sync::Mutex<Option<Arc<dyn engine_api::RequestPolicy>>>>,
        event_sink: Arc<dyn engine_api::EventSink>,
        native_window_handle: Arc<std::sync::Mutex<Option<Arc<NativeWindowHandle>>>>,
    ) -> Self {
        let (download_sender, mut download_receiver) = mpsc::unbounded_channel();

        // Spawn download command processor
        let view_map_clone = view_map.clone();
        let _event_sink_clone = event_sink.clone();
        tokio::spawn(async move {
            while let Some(cmd) = download_receiver.recv().await {
                match cmd {
                    DownloadCommand::SetPath { id, path } => {
                        view_map_clone.set_download_path(id, path);
                        // CEF will call on_before_download again with the path set
                    }
                    DownloadCommand::Pause { id } => {
                        if let Some(callback) = view_map_clone.get_download_callback(id) {
                            callback.pause();
                        }
                    }
                    DownloadCommand::Resume { id } => {
                        if let Some(callback) = view_map_clone.get_download_callback(id) {
                            callback.resume();
                        }
                    }
                    DownloadCommand::Cancel { id } => {
                        if let Some(callback) = view_map_clone.get_download_callback(id) {
                            callback.cancel();
                        }
                    }
                }
            }
        });

        Self {
            view_map,
            request_policy,
            event_sink,
            download_sender,
            native_window_handle,
        }
    }

    pub fn execute(&self, command: EngineCommand) -> Result<(), EngineError> {
        match command {
            EngineCommand::CreateView { view, url, visible: _visible } => {
                self.view_map.insert(view, url.clone(), None);
                self.emit(EngineEvent::ViewCreated { view });
                self.emit(EngineEvent::LoadStarted { view, url: url.clone() });
                Ok(())
            }
            EngineCommand::Navigate { view, url } => {
                if let Some(browser) = self.view_map.get_browser(view) {
                    if let Some(frame) = browser.main_frame() {
                        let cef_string: cef::CefStringUtf16 = url.to_string().as_str().into();
                        frame.load_url(Some(&cef_string));
                    }
                    self.view_map.update_url(view, url.clone());
                    self.emit(EngineEvent::LoadStarted { view, url });
                } else {
                    return Err(EngineError::UnknownView(view));
                }
                Ok(())
            }
            EngineCommand::Reload { view } => {
                if let Some(browser) = self.view_map.get_browser(view) {
                    browser.reload();
                    let url = self.view_map.get(view).map(|v| v.url).unwrap_or_else(|| Url::parse("about:blank").unwrap());
                    self.emit(EngineEvent::LoadStarted { view, url });
                } else {
                    return Err(EngineError::UnknownView(view));
                }
                Ok(())
            }
            EngineCommand::Stop { view } => {
                if let Some(browser) = self.view_map.get_browser(view) {
                    browser.stop_load();
                } else {
                    return Err(EngineError::UnknownView(view));
                }
                Ok(())
            }
            EngineCommand::GoBack { view } => {
                if let Some(browser) = self.view_map.get_browser(view) {
                    browser.go_back();
                } else {
                    return Err(EngineError::UnknownView(view));
                }
                Ok(())
            }
            EngineCommand::GoForward { view } => {
                if let Some(browser) = self.view_map.get_browser(view) {
                    browser.go_forward();
                } else {
                    return Err(EngineError::UnknownView(view));
                }
                Ok(())
            }
            EngineCommand::SetVisible { view, visible } => {
                self.view_map.set_visible(view, visible);
                Ok(())
            }
            EngineCommand::Freeze { view } => {
                self.view_map.freeze(view)
            }
            EngineCommand::Unfreeze { view } => {
                self.view_map.unfreeze(view)
            }
            EngineCommand::Discard { view } => {
                self.view_map.discard(view)
            }
            EngineCommand::CloseView { view } => {
                self.view_map.remove(view);
                self.emit(EngineEvent::ViewClosed { view });
                Ok(())
            }
            EngineCommand::RequestMemoryReport => {
                // Stub memory report
                let processes = vec![
                    engine_api::ProcessMemory {
                        kind: engine_api::ProcessKind::Browser,
                        bytes: 100_000_000,
                        views: vec![],
                    },
                    engine_api::ProcessMemory {
                        kind: engine_api::ProcessKind::Renderer,
                        bytes: 50_000_000,
                        views: vec![],
                    },
                ];
                self.emit(EngineEvent::MemoryReport(engine_api::MemoryReport { processes }));
                Ok(())
            }
            EngineCommand::StartDownload { view: _, url } => {
                let download_id = self.view_map.allocate_download_id();
                self.emit(EngineEvent::DownloadRequested {
                    id: download_id,
                    view: None,
                    url: url.clone(),
                    suggested_name: "download".to_string(),
                    mime: None,
                    total_bytes: None,
                });
                Ok(())
            }
            EngineCommand::SetDownloadPath { id, path } => {
                self.view_map.set_download_path(id, path);
                // The path will be used when CEF calls on_before_download again
                Ok(())
            }
            EngineCommand::PauseDownload { id } => {
                self.download_sender.send(DownloadCommand::Pause { id }).ok();
                Ok(())
            }
            EngineCommand::ResumeDownload { id } => {
                self.download_sender.send(DownloadCommand::Resume { id }).ok();
                Ok(())
            }
            EngineCommand::CancelDownload { id } => {
                self.download_sender.send(DownloadCommand::Cancel { id }).ok();
                Ok(())
            }
            _ => {
                // Non-exhaustive enum - handle future variants
                Ok(())
            }
        }
    }

    fn emit(&self, event: EngineEvent) {
        self.event_sink.emit(event);
    }
}