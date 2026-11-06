//! Request handler for CEF resource interception.

use engine_api::{EngineEvent, ViewId, Url, ResourceRequest, ResourceType, RequestDecision, EngineError};
use cef::{RequestHandler, Browser, Frame, Request, Response, Callback, RequestCallback, ResourceHandler, ResourceSkipCallback};
use tracing::{debug, warn};
use url::Url as UrlParse;

use crate::view_map::ViewMap;

pub struct RequestHandlerImpl {
    view_id: ViewId,
    event_sink: Arc<dyn Fn(EngineEvent) + Send + Sync>,
    view_map: Arc<ViewMap>,
    request_policy: Arc<std::sync::Mutex<Option<Arc<dyn engine_api::RequestPolicy>>>>,
}

impl RequestHandlerImpl {
    pub fn new(
        view_id: ViewId,
        event_sink: Arc<dyn Fn(EngineEvent) + Send + Sync>,
        view_map: Arc<ViewMap>,
        request_policy: Arc<std::sync::Mutex<Option<Arc<dyn engine_api::RequestPolicy>>>>,
    ) -> Self {
        Self { view_id, event_sink, view_map, request_policy }
    }

    fn emit(&self, event: EngineEvent) {
        (self.event_sink)(event);
    }

    fn convert_resource_type(cef_type: cef::ResourceType) -> ResourceType {
        match cef_type {
            cef::ResourceType::MainFrame | cef::ResourceType::SubFrame => ResourceType::Document,
            cef::ResourceType::Script => ResourceType::Script,
            cef::ResourceType::Stylesheet => ResourceType::Stylesheet,
            cef::ResourceType::Image => ResourceType::Image,
            cef::ResourceType::Font => ResourceType::Font,
            cef::ResourceType::Media => ResourceType::Media,
            cef::ResourceType::XmlHttpRequest | cef::ResourceType::Fetch => ResourceType::Xhr,
            _ => ResourceType::Other,
        }
    }
}

impl cef::RequestHandler for RequestHandlerImpl {
    fn on_before_resource_load(
        &self,
        _browser: &cef::Browser,
        _frame: &cef::Frame,
        request: &cef::Request,
        callback: &cef::RequestCallback,
    ) -> cef::ReturnValue {
        let url_str = request.url().to_string();
        let resource_type = Self::convert_resource_type(request.get_resource_type());

        // Get first party URL (top frame)
        let first_party = _frame.get_url().and_then(|u| Url::parse(&u).ok());

        // Build resource request for policy check
        let resource_request = ResourceRequest {
            view: self.view_id,
            url: match Url::parse(&url_str) {
                Ok(u) => u,
                Err(_) => return cef::ReturnValue::Continue,
            },
            resource_type,
            first_party,
        };

        // Check policy
        let decision = if let Some(policy) = self.request_policy.lock().unwrap().as_ref() {
            policy.decide(&resource_request)
        } else {
            RequestDecision::Allow
        };

        match decision {
            RequestDecision::Block => {
                debug!("Blocking request: {}", url_str);
                // Note: ResourceBlocked event emission would need the URL
                if let Ok(url) = Url::parse(&url_str) {
                    // Emit event through event_sink if needed
                }
                callback.cancel(true);
                cef::ReturnValue::Cancel
            }
            RequestDecision::Allow => {
                cef::ReturnValue::Continue
            }
        }
    }

    fn on_before_browse(
        &self,
        _browser: &cef::Browser,
        _frame: &cef::Frame,
        _request: &cef::Request,
        _user_gesture: bool,
        _is_redirect: bool,
    ) -> bool {
        // Allow all top-level navigation
        false
    }

    fn get_resource_handler(&self, _browser: &cef::Browser, _frame: &cef::Frame, _request: &cef::Request) -> Option<cef::ResourceHandler> {
        None
    }
}