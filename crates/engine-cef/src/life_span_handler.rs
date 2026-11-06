//! Life span handler for CEF events.

use engine_api::{EngineEvent, ViewId, Url};
use cef::{LifeSpanHandler, Browser, BrowserHost, Client, Request, Settings, PopupFeatures, WindowInfo, BrowserSettings};
use tracing::{debug, info, warn};

use crate::view_map::ViewMap;

pub struct LifeSpanHandlerImpl {
    view_id: ViewId,
    event_sink: Arc<dyn Fn(EngineEvent) + Send + Sync>,
    view_map: Arc<ViewMap>,
}

impl LifeSpanHandlerImpl {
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

impl cef::LifeSpanHandler for LifeSpanHandlerImpl {
    fn on_after_created(&self, _browser: &cef::Browser) {
        info!("Browser created for view: {:?}", self.view_id);
    }

    fn on_before_popup(
        &self,
        _browser: &cef::Browser,
        _frame: &cef::Frame,
        target_url: &str,
        _target_frame_name: &str,
        _target_disposition: cef::WindowOpenDisposition,
        _user_gesture: bool,
        _popup_features: &cef::PopupFeatures,
        _window_info: &mut cef::WindowInfo,
        _client: &mut Option<cef::Client>,
        _settings: &mut cef::BrowserSettings,
        _no_javascript_access: &mut bool,
    ) -> bool {
        false
    }

    fn on_before_close(&self, _browser: &cef::Browser) {
        info!("Browser closing: {:?}", self.view_id);
    }

    fn do_close(&self, _browser: &cef::Browser) -> bool {
        false
    }

    fn run_modal(&self, _browser: &cef::Browser) -> bool {
        false
    }
}