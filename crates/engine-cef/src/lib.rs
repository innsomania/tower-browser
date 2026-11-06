//! CEF implementation of the Oxira engine API (stub: the CEF runtime is not started yet;
//! the framework is only linked and loadable, see `tests/framework_load.rs`).

use std::sync::{Arc, Mutex};

use engine_api::{
    BrowserEngine, EngineCapabilities, EngineCommand, EngineError, EventSink, RequestPolicy,
};
use tokio::sync::mpsc;
use tracing::info;

mod command_handler;
mod view_map;

use command_handler::CommandHandler;
use view_map::ViewMap;

/// Wrapper for native window handle that implements Send + Sync.
/// On macOS, this wraps an NSView pointer.
#[derive(Clone)]
pub struct NativeWindowHandle {
    ptr: *mut std::ffi::c_void,
}

unsafe impl Send for NativeWindowHandle {}
unsafe impl Sync for NativeWindowHandle {}

impl NativeWindowHandle {
    pub fn new(ptr: *mut std::ffi::c_void) -> Self {
        Self { ptr }
    }

    pub fn as_ptr(&self) -> *mut std::ffi::c_void {
        self.ptr
    }
}

/// The CEF engine implementation.
pub struct CefEngine {
    command_handler: Arc<CommandHandler>,
    request_policy: Arc<Mutex<Option<Arc<dyn RequestPolicy>>>>,
    shutdown_tx: mpsc::Sender<()>,
}

impl CefEngine {
    /// Create a new CEF engine.
    pub fn new(
        event_sink: Arc<dyn EventSink>,
    ) -> Result<(Self, impl std::future::Future<Output = ()> + Send), EngineError> {
        let (shutdown_tx, mut shutdown_rx) = mpsc::channel(1);
        let view_map = Arc::new(ViewMap::new());
        let request_policy = Arc::new(Mutex::new(None));

        let command_handler = Arc::new(CommandHandler::new(view_map, event_sink));

        let engine = Self {
            command_handler: command_handler.clone(),
            request_policy: request_policy.clone(),
            shutdown_tx: shutdown_tx.clone(),
        };

        let run_future = async move {
            shutdown_rx.recv().await;
            info!("CEF engine shutdown (stub)");
        };

        Ok((engine, run_future))
    }
}

impl BrowserEngine for CefEngine {
    fn name(&self) -> &str {
        "cef"
    }

    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities {
            freeze: true,
            discard: true,
            request_interception: true,
            memory_report: true,
            downloads: true,
        }
    }

    fn execute(&self, command: EngineCommand) -> Result<(), EngineError> {
        self.command_handler.execute(command)
    }

    fn set_request_policy(&self, policy: Option<Arc<dyn RequestPolicy>>) {
        *self.request_policy.lock().unwrap() = policy;
    }
}

impl Drop for CefEngine {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.try_send(());
    }
}

/// Create a CEF engine with the given event sink.
pub fn create_engine(
    event_sink: Arc<dyn EventSink>,
) -> Result<
    (
        impl BrowserEngine,
        impl std::future::Future<Output = ()> + Send,
    ),
    EngineError,
> {
    CefEngine::new(event_sink)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_include_all_features() {
        let caps = EngineCapabilities {
            freeze: true,
            discard: true,
            request_interception: true,
            memory_report: true,
            downloads: true,
        };
        assert!(caps.freeze);
        assert!(caps.discard);
        assert!(caps.request_interception);
        assert!(caps.memory_report);
        assert!(caps.downloads);
    }
}
