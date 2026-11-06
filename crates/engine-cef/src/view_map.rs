//! View mapping and state management.

use cef::{Browser, ImplBrowser, ImplBrowserHost};
use engine_api::{DownloadId, Url, ViewId};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Internal state for a view.
pub struct ViewState {
    pub id: ViewId,
    pub url: Url,
    pub title: String,
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub visible: bool,
    pub frozen: bool,
    pub discarded: bool,
    pub browser: Option<Arc<Browser>>,
}

impl Clone for ViewState {
    fn clone(&self) -> Self {
        Self {
            id: self.id,
            url: self.url.clone(),
            title: self.title.clone(),
            loading: self.loading,
            can_go_back: self.can_go_back,
            can_go_forward: self.can_go_forward,
            visible: self.visible,
            frozen: self.frozen,
            discarded: self.discarded,
            browser: self.browser.clone(),
        }
    }
}

/// Maps view IDs to CEF browsers and tracks state.
pub struct ViewMap {
    views: Mutex<HashMap<ViewId, ViewState>>,
    downloads: Mutex<HashMap<DownloadId, DownloadState>>,
    next_download_id: Mutex<u64>,
}

impl Clone for DownloadState {
    fn clone(&self) -> Self {
        Self {
            id: self.id,
            url: self.url.clone(),
            suggested_name: self.suggested_name.clone(),
            mime: self.mime.clone(),
            total_bytes: self.total_bytes,
            path: self.path.clone(),
            callback: self.callback.clone(),
        }
    }
}

pub struct DownloadState {
    pub id: DownloadId,
    pub url: Url,
    pub suggested_name: String,
    pub mime: Option<String>,
    pub total_bytes: Option<u64>,
    pub path: Option<PathBuf>,
    pub callback: Option<cef::DownloadItemCallback>,
}

impl ViewMap {
    pub fn new() -> Self {
        Self {
            views: Mutex::new(HashMap::new()),
            downloads: Mutex::new(HashMap::new()),
            next_download_id: Mutex::new(1),
        }
    }

    pub fn allocate_download_id(&self) -> engine_api::DownloadId {
        let mut next = self.next_download_id.lock().unwrap();
        let id = engine_api::DownloadId(*next);
        *next += 1;
        id
    }

    pub fn insert(
        &self,
        id: engine_api::ViewId,
        url: engine_api::Url,
        browser: Option<Arc<Browser>>,
    ) {
        let state = ViewState {
            id,
            url,
            title: String::new(),
            loading: false,
            can_go_back: false,
            can_go_forward: false,
            visible: true,
            frozen: false,
            discarded: false,
            browser,
        };
        self.views.lock().unwrap().insert(id, state);
    }

    pub fn get(&self, id: engine_api::ViewId) -> Option<ViewState> {
        self.views.lock().unwrap().get(&id).cloned()
    }

    pub fn update_url(&self, id: engine_api::ViewId, url: engine_api::Url) {
        if let Some(state) = self.views.lock().unwrap().get_mut(&id) {
            state.url = url;
        }
    }

    pub fn set_visible(&self, id: engine_api::ViewId, visible: bool) {
        if let Some(state) = self.views.lock().unwrap().get_mut(&id) {
            state.visible = visible;
            if visible {
                state.frozen = false;
            }
        }
    }

    pub fn freeze(&self, id: engine_api::ViewId) -> Result<(), crate::EngineError> {
        let mut views = self.views.lock().unwrap();
        if let Some(state) = views.get_mut(&id) {
            if state.discarded {
                return Err(crate::EngineError::Unsupported(
                    "Cannot freeze discarded view",
                ));
            }
            state.frozen = true;
            // CEF: WasHidden to suspend renderer
            if let Some(host) = state.browser.as_ref().and_then(|b| b.host()) {
                host.was_hidden(1);
            }
            Ok(())
        } else {
            Err(crate::EngineError::UnknownView(id))
        }
    }

    pub fn unfreeze(&self, id: engine_api::ViewId) -> Result<(), crate::EngineError> {
        let mut views = self.views.lock().unwrap();
        if let Some(state) = views.get_mut(&id) {
            if state.discarded {
                return Err(crate::EngineError::Unsupported(
                    "Cannot unfreeze discarded view",
                ));
            }
            state.frozen = false;
            // CEF: WasShown to resume renderer
            if let Some(host) = state.browser.as_ref().and_then(|b| b.host()) {
                host.was_hidden(0);
            }
            Ok(())
        } else {
            Err(crate::EngineError::UnknownView(id))
        }
    }

    pub fn discard(&self, id: engine_api::ViewId) -> Result<(), crate::EngineError> {
        let mut views = self.views.lock().unwrap();
        if let Some(state) = views.get_mut(&id) {
            state.discarded = true;
            state.frozen = false;
            // CEF: CloseBrowser to destroy renderer
            if let Some(host) = state.browser.as_ref().and_then(|b| b.host()) {
                host.close_browser(1);
            }
            Ok(())
        } else {
            Err(crate::EngineError::UnknownView(id))
        }
    }

    pub fn remove(&self, id: engine_api::ViewId) {
        self.views.lock().unwrap().remove(&id);
    }

    // Download tracking methods
    pub fn set_download_path(&self, id: DownloadId, path: PathBuf) {
        if let Some(state) = self.downloads.lock().unwrap().get_mut(&id) {
            state.path = Some(path);
        }
    }

    pub fn get_download_callback(&self, id: DownloadId) -> Option<cef::DownloadItemCallback> {
        self.downloads
            .lock()
            .unwrap()
            .get(&id)
            .and_then(|s| s.callback.clone())
    }

    pub fn get_browser(&self, id: ViewId) -> Option<Arc<Browser>> {
        self.views
            .lock()
            .unwrap()
            .get(&id)
            .and_then(|state| state.browser.clone())
    }
}
