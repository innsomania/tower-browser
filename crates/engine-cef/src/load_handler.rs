//! Load handler for CEF events.

use engine_api::{EngineEvent, ViewId, Url};
use cef::{LoadHandler, Browser, Frame, Request, Response, Callback};
use tracing::{debug, info, warn};

use crate::view_map::ViewMap;

pub struct LoadHandlerImpl {
    view_id: ViewId,
    event_sink: Arc<dyn Fn(EngineEvent) + Send + Sync>,
    view_map: Arc<ViewMap>,
}

impl LoadHandlerImpl {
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

impl cef::LoadHandler for LoadHandlerImpl {
    fn on_loading_state_change(&self, _browser: &cef::Browser, _is_loading: bool, _can_go_back: bool, _can_go_forward: bool) {
    }

    fn on_load_start(&self, _browser: &cef::Browser, _frame: &cef::Frame, _transition_type: cef::TransitionType) {
    }

    fn on_load_end(&self, _browser: &cef::Browser, _frame: &cef::Frame, _http_status_code: i32) {
    }

    fn on_load_error(&self, _browser: &cef::Browser, _frame: &cef::Frame, _error_code: cef::Errorcode, _error_text: &str, _failed_url: &str) {
    }
}