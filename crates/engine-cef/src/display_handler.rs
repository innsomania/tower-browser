//! Address and title changes of a view.

use std::sync::Arc;

use cef::{Browser, CefString, DisplayHandler, Frame, ImplDisplayHandler, WrapDisplayHandler, *};
use engine_api::{EngineEvent, Url, ViewId};

use crate::Inner;

wrap_display_handler! {
    pub struct OxiraDisplayHandler {
        view: ViewId,
        inner: Arc<Inner>,
    }

    impl DisplayHandler {
        fn on_address_change(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            url: Option<&CefString>,
        ) {
            // Subframes do not change the address bar.
            let main = frame.is_some_and(|f| f.is_main() == 1);
            if let (true, Some(url)) = (main, url)
                && let Ok(url) = Url::parse(&url.to_string())
            {
                self.inner.emit(EngineEvent::UrlChanged { view: self.view, url });
            }
        }

        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            if let Some(title) = title {
                self.inner.emit(EngineEvent::TitleChanged {
                    view: self.view,
                    title: title.to_string(),
                });
            }
        }
    }
}
