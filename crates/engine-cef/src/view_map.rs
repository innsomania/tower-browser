//! Maps view ids to their CEF browsers.

use std::collections::HashMap;
use std::sync::Mutex;

use cef::Browser;
use engine_api::ViewId;

/// Live browsers by view. A browser is stored when CEF reports it created
/// (`on_after_created`) and removed when CEF reports it closed
/// (`on_before_close`).
#[derive(Default)]
pub struct ViewMap {
    browsers: Mutex<HashMap<ViewId, Browser>>,
}

impl ViewMap {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<ViewId, Browser>> {
        self.browsers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn set_browser(&self, view: ViewId, browser: Browser) {
        self.lock().insert(view, browser);
    }

    pub fn browser(&self, view: ViewId) -> Option<Browser> {
        self.lock().get(&view).cloned()
    }

    pub fn remove(&self, view: ViewId) -> Option<Browser> {
        self.lock().remove(&view)
    }

    /// Removes the view's browser only if it is the one with `browser_id`
    /// (a revived view may already hold a newer browser).
    pub fn remove_if_same(&self, view: ViewId, browser_id: i32) {
        use cef::ImplBrowser;
        let mut map = self.lock();
        if map.get(&view).is_some_and(|b| b.identifier() == browser_id) {
            map.remove(&view);
        }
    }

    pub fn all(&self) -> Vec<(ViewId, Browser)> {
        self.lock().iter().map(|(v, b)| (*v, b.clone())).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }
}
