//! The CEF client of one view: bundles its handlers.

// `wrap_client!` makes one constructor argument per handler (8 now).
#![allow(clippy::too_many_arguments)]

use std::sync::Arc;

use cef::{
    AudioHandler, Client, ContextMenuHandler, DisplayHandler, DownloadHandler, FindHandler,
    ImplClient, LifeSpanHandler, LoadHandler, RequestHandler, WrapClient, *,
};
use engine_api::ViewId;

use crate::Inner;
use crate::audio_handler::OxiraAudioHandler;
use crate::context_menu_handler::OxiraContextMenuHandler;
use crate::display_handler::OxiraDisplayHandler;
use crate::download_handler::OxiraDownloadHandler;
use crate::find_handler::OxiraFindHandler;
use crate::life_span_handler::OxiraLifeSpanHandler;
use crate::load_handler::OxiraLoadHandler;
use crate::request_handler::OxiraRequestHandler;

wrap_client! {
    struct OxiraClientImpl {
        life_span: LifeSpanHandler,
        load: LoadHandler,
        display: DisplayHandler,
        download: DownloadHandler,
        request: RequestHandler,
        find: FindHandler,
        context_menu: ContextMenuHandler,
        audio: AudioHandler,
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

        fn download_handler(&self) -> Option<DownloadHandler> {
            Some(self.download.clone())
        }

        fn request_handler(&self) -> Option<RequestHandler> {
            Some(self.request.clone())
        }

        fn find_handler(&self) -> Option<FindHandler> {
            Some(self.find.clone())
        }

        fn context_menu_handler(&self) -> Option<ContextMenuHandler> {
            Some(self.context_menu.clone())
        }

        fn audio_handler(&self) -> Option<AudioHandler> {
            Some(self.audio.clone())
        }
    }
}

/// A client for `view` whose handlers report to `inner`.
pub fn new_client(view: ViewId, inner: &Arc<Inner>) -> Client {
    OxiraClientImpl::new(
        OxiraLifeSpanHandler::new(view, inner.clone()),
        OxiraLoadHandler::new(view, inner.clone()),
        OxiraDisplayHandler::new(view, inner.clone()),
        OxiraDownloadHandler::new(view, inner.clone()),
        OxiraRequestHandler::new(view, inner.clone()),
        OxiraFindHandler::new(view, inner.clone(), Arc::default()),
        OxiraContextMenuHandler::new(view, inner.clone(), Arc::default()),
        OxiraAudioHandler::new(view, inner.clone()),
    )
}
