//! Load start, end and failure of a view's main frame.

use std::sync::Arc;

use cef::{Browser, CefString, Errorcode, Frame, ImplFrame, LoadHandler, TransitionType, *};
use engine_api::{EngineEvent, Url, ViewId};

use crate::Inner;

fn main_frame_url(frame: &Frame) -> Option<Url> {
    Url::parse(&CefString::from(&frame.url()).to_string()).ok()
}

wrap_load_handler! {
    pub struct OxiraLoadHandler {
        view: ViewId,
        inner: Arc<Inner>,
    }

    impl LoadHandler {
        fn on_loading_state_change(
            &self,
            _browser: Option<&mut Browser>,
            _is_loading: ::std::os::raw::c_int,
            can_go_back: ::std::os::raw::c_int,
            can_go_forward: ::std::os::raw::c_int,
        ) {
            self.inner.emit(EngineEvent::NavigationStateChanged {
                view: self.view,
                can_go_back: can_go_back == 1,
                can_go_forward: can_go_forward == 1,
            });
        }

        fn on_load_start(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _transition_type: TransitionType,
        ) {
            if let Some(frame) = frame
                && frame.is_main() == 1
                && let Some(url) = main_frame_url(frame)
            {
                self.inner.emit(EngineEvent::LoadStarted { view: self.view, url });
            }
        }

        fn on_load_end(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _http_status_code: ::std::os::raw::c_int,
        ) {
            if let Some(frame) = frame
                && frame.is_main() == 1
                && let Some(url) = main_frame_url(frame)
            {
                self.inner.emit(EngineEvent::LoadFinished { view: self.view, url });
            }
        }

        fn on_load_error(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            error_code: Errorcode,
            error_text: Option<&CefString>,
            failed_url: Option<&CefString>,
        ) {
            // A navigation replaced by a newer one is not an error.
            if error_code == Errorcode::ABORTED {
                return;
            }
            if frame.is_some_and(|f| f.is_main() == 1)
                && let Some(url) = failed_url.and_then(|u| Url::parse(&u.to_string()).ok())
            {
                let text = error_text.map(ToString::to_string).unwrap_or_default();
                self.inner.emit(EngineEvent::LoadFailed {
                    view: self.view,
                    url,
                    error: format!("{text} ({})", error_code.get_raw()),
                });
            }
        }
    }
}
