//! Browser creation and closing of a view.

use std::sync::Arc;

use cef::{Browser, CefString, Frame, LifeSpanHandler, *};
use engine_api::{EngineEvent, Url, ViewId};

use crate::Inner;

wrap_life_span_handler! {
    pub struct OxiraLifeSpanHandler {
        view: ViewId,
        inner: Arc<Inner>,
    }

    impl LifeSpanHandler {
        fn on_after_created(&self, browser: Option<&mut Browser>) {
            if let Some(browser) = browser {
                self.inner.views.set_browser(self.view, browser.clone());
                self.inner.emit(EngineEvent::ViewCreated { view: self.view });
            }
        }

        /// Popups (target=_blank, window.open) become new tabs through
        /// `NewViewRequested`; CEF's own popup browser is always cancelled.
        fn on_before_popup(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _popup_id: std::os::raw::c_int,
            target_url: Option<&CefString>,
            _target_frame_name: Option<&CefString>,
            _target_disposition: WindowOpenDisposition,
            _user_gesture: std::os::raw::c_int,
            _popup_features: Option<&PopupFeatures>,
            _window_info: Option<&mut WindowInfo>,
            _client: Option<&mut Option<Client>>,
            _settings: Option<&mut BrowserSettings>,
            _extra_info: Option<&mut Option<DictionaryValue>>,
            _no_javascript_access: Option<&mut std::os::raw::c_int>,
        ) -> std::os::raw::c_int {
            let raw = target_url.map(|u| u.to_string()).unwrap_or_default();
            match Url::parse(&raw) {
                Ok(url) => self.inner.emit(EngineEvent::NewViewRequested {
                    opener: self.view,
                    url,
                }),
                Err(_) => tracing::warn!(url = %raw, "popup target URL did not parse; popup cancelled"),
            }
            1
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            self.inner.views.remove(self.view);
            self.inner.emit(EngineEvent::ViewClosed { view: self.view });
        }
    }
}
