//! The CEF client of one view: bundles its handlers.

// `wrap_client!` generates a `new` with one argument per handler.
#![allow(clippy::too_many_arguments)]

use std::sync::Arc;

use cef::{
    Client, ContextMenuHandler, DisplayHandler, DownloadHandler, FindHandler, ImplClient,
    LifeSpanHandler, LoadHandler, PermissionHandler, RequestHandler, WrapClient, *,
};
use engine_api::ViewId;

use crate::Inner;
use crate::context_menu_handler::TowerContextMenuHandler;
use crate::display_handler::TowerDisplayHandler;
use crate::download_handler::TowerDownloadHandler;
use crate::find_handler::TowerFindHandler;
use crate::life_span_handler::TowerLifeSpanHandler;
use crate::load_handler::TowerLoadHandler;
use crate::protection::TowerPermissionHandler;
use crate::request_handler::TowerRequestHandler;

wrap_client! {
    struct TowerClientImpl {
        life_span: LifeSpanHandler,
        load: LoadHandler,
        display: DisplayHandler,
        download: DownloadHandler,
        request: RequestHandler,
        find: FindHandler,
        context_menu: ContextMenuHandler,
        permission: PermissionHandler,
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

        fn permission_handler(&self) -> Option<PermissionHandler> {
            Some(self.permission.clone())
        }
    }
}

/// A client for `view` whose handlers report to `inner`.
pub fn new_client(view: ViewId, inner: &Arc<Inner>) -> Client {
    TowerClientImpl::new(
        TowerLifeSpanHandler::new(view, inner.clone()),
        TowerLoadHandler::new(view, inner.clone()),
        TowerDisplayHandler::new(view, inner.clone()),
        TowerDownloadHandler::new(view, inner.clone()),
        TowerRequestHandler::new(view, inner.clone()),
        TowerFindHandler::new(view, inner.clone(), Arc::default()),
        TowerContextMenuHandler::new(view, inner.clone(), Arc::default()),
        TowerPermissionHandler::new(view, inner.clone()),
    )
}
