//! The CEF client of one view: bundles its handlers.

use std::sync::Arc;

use cef::{Client, DisplayHandler, ImplClient, LifeSpanHandler, LoadHandler, WrapClient, *};
use engine_api::ViewId;

use crate::Inner;
use crate::display_handler::OxiraDisplayHandler;
use crate::life_span_handler::OxiraLifeSpanHandler;
use crate::load_handler::OxiraLoadHandler;

wrap_client! {
    struct OxiraClientImpl {
        life_span: LifeSpanHandler,
        load: LoadHandler,
        display: DisplayHandler,
    }

    impl Client {
        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(self.life_span.clone())
        }

        fn load_handler(&self) -> Option<LoadHandler> {
            Some(self.load.clone())
        }

        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(self.display.clone())
        }
    }
}

/// A client for `view` whose handlers report to `inner`.
pub fn new_client(view: ViewId, inner: &Arc<Inner>) -> Client {
    OxiraClientImpl::new(
        OxiraLifeSpanHandler::new(view, inner.clone()),
        OxiraLoadHandler::new(view, inner.clone()),
        OxiraDisplayHandler::new(view, inner.clone()),
    )
}
