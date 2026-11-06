//! Download handler for CEF.

use engine_api::{EngineEvent, ViewId, DownloadId, Url};
use cef::{DownloadHandler, Browser, DownloadItem, BeforeDownloadCallback, DownloadItemCallback, DownloadItemState};
use std::path::PathBuf;
use std::sync::Arc;
use tracing::{debug, info, warn};

use crate::view_map::ViewMap;

pub struct DownloadHandlerImpl {
    view_id: ViewId,
    event_sink: Arc<dyn Fn(EngineEvent) + Send + Sync>,
    view_map: Arc<ViewMap>,
}

impl DownloadHandlerImpl {
    pub fn new(
        view_id: ViewId,
        event_sink: Arc<dyn Fn(EngineEvent) + Send + Sync>,
        view_map: Arc<ViewMap>,
    ) -> Self {
        Self { view_id, event_sink, view_map }
    }

    fn emit(&self, event: EngineEvent) {
        (self.event_sink)(event);
    }
}

impl cef::DownloadHandler for DownloadHandlerImpl {
    fn on_before_download(
        &self,
        _browser: &cef::Browser,
        download_item: &cef::DownloadItem,
        suggested_name: &str,
        callback: &cef::BeforeDownloadCallback,
    ) {
        let id = DownloadId(download_item.get_id() as u64);
        let url = download_item.get_url().unwrap_or_default();
        let mime = download_item.get_mime_type().unwrap_or_default();
        let total = download_item.get_total_bytes() as u64;

        info!("Download started: id={}, url={}, suggested={}, total={}", id.0, url, suggested_name, total);

        // Store the callback for pause/resume/cancel
        self.view_map.set_download_callback(id, download_item.get_callback());

        self.emit(EngineEvent::DownloadRequested {
            id,
            view: Some(self.view_id),
            url: Url::parse(&url).unwrap_or_else(|_| Url::parse("about:blank").unwrap()),
            suggested_name: suggested_name.to_string(),
            mime: if mime.is_empty() { None } else { Some(mime) },
            total_bytes: if total > 0 { Some(total) } else { None },
        });

        // The path will be set via SetDownloadPath command
        callback.continue_download(&std::path::PathBuf::from(""), false);
    }

    fn on_download_updated(
        &self,
        _browser: &cef::Browser,
        download_item: &cef::DownloadItem,
        _callback: &cef::DownloadItemCallback,
    ) {
        let id = DownloadId(download_item.get_id() as u64);
        let received = download_item.get_received_bytes() as u64;
        let total = download_item.get_total_bytes() as u64;
        let state = download_item.get_state();

        debug!("Download update: id={}, received={}, total={}, state={:?}", id.0, received, total, state);

        // Store the callback for pause/resume/cancel
        self.view_map.set_download_callback(id, download_item.get_callback());

        match state {
            cef::DownloadItemState::InProgress => {
                self.emit(EngineEvent::DownloadProgress { 
                    id, 
                    received_bytes: received, 
                    total_bytes: if total > 0 { Some(total) } else { None } 
                });
            }
            cef::DownloadItemState::Complete => {
                let path = download_item.get_full_path().unwrap_or_default();
                self.emit(EngineEvent::DownloadFinished { id, path: PathBuf::from(path) });
                self.view_map.remove_download(id);
            }
            cef::DownloadItemState::Cancelled => {
                self.emit(EngineEvent::DownloadCancelled { id });
                self.view_map.remove_download(id);
            }
            cef::DownloadItemState::Interrupted => {
                self.emit(EngineEvent::DownloadFailed {
                    id,
                    error: "Interrupted".into(),
                    resumable: true,
                });
                self.view_map.remove_download(id);
            }
            _ => {}
        }
    }
}