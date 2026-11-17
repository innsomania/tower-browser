//! Browser creation and closing of a view.

use std::sync::Arc;

use cef::{Browser, CefString, Frame, LifeSpanHandler, *};
use engine_api::{EngineEvent, Url, ViewId};

use crate::{Inner, lock};

wrap_life_span_handler! {
    pub struct OxiraLifeSpanHandler {
        view: ViewId,
        inner: Arc<Inner>,
    }

    impl LifeSpanHandler {
        fn on_after_created(&self, browser: Option<&mut Browser>) {
            if let Some(browser) = browser {
                self.inner.views.set_browser(self.view, browser.clone());
                // A revive after a discard is not a new tab for the app.
                if !lock(&self.inner.slots).take_reviving(self.view) {
                    self.inner.emit(EngineEvent::ViewCreated { view: self.view });
                }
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

        /// Closing one tab must not close the Oxira window. Returning `false`
        /// would make CEF send `performClose:` to the browser's top-level
        /// parent window (the whole app). Returning `true` instead, and
        /// completing the close "by proceeding with window/view hierarchy
        /// tear-down", detaches this browser's view; CEF then calls
        /// `on_before_close`.
        fn do_close(&self, browser: Option<&mut Browser>) -> std::os::raw::c_int {
            #[cfg(target_os = "macos")]
            if let Some(browser) = browser
                && let Some(host) = browser.host()
            {
                // SAFETY: CEF calls this on the UI thread (the main thread, as
                // CEF is pumped from it); the browser is closing and its view
                // is still alive until it is removed here.
                unsafe { crate::native_mac::remove_from_superview(host.window_handle()) };
            }
            #[cfg(not(target_os = "macos"))]
            let _ = browser;
            1
        }

        fn on_before_close(&self, browser: Option<&mut Browser>) {
            let id = browser.map(|b| b.identifier());
            // Also for a discard: its page is gone, so its requests end.
            self.inner.deny_view_permissions(self.view);
            // A browser closed by `Discard` is not a tab close: the view
            // lives on, possibly already with a new browser.
            if let Some(id) = id
                && lock(&self.inner.slots).take_discarding(id)
            {
                self.inner.views.remove_if_same(self.view, id);
                return;
            }
            self.inner.views.remove(self.view);
            self.inner.emit(EngineEvent::ViewClosed { view: self.view });
        }
    }
}
