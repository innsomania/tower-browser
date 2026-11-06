//! CEF initialization and message loop.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use cef::{App, BrowserProcessHandler, Settings, WindowInfo};
use cef_dsys::{
    cef_initialize, cef_execute_process, cef_shutdown, cef_do_message_loop_work, cef_settings_t, cef_main_args_t,
    cef_string_t, cef_browser_settings_t, cef_window_info_t, cef_point_t, cef_rect_t, cef_log_severity_t,
};
use tokio::sync::mpsc;
use tracing::{debug, error, info};

use crate::cef_app::CefApp;

/// Manages CEF runtime lifecycle.
pub struct CefRuntime {
    app: Arc<CefApp>,
}

impl CefRuntime {
    /// Initialize CEF and return a runtime handle.
    pub fn initialize() -> Result<Arc<Self>, crate::EngineError> {
        static INIT: std::sync::Once = std::sync::Once::new();
        let mut init_result = Result::<(), crate::EngineError>::Ok(());

        INIT.call_once(|| {
            init_result = Self::do_initialize();
        });

        init_result?;

        let app = Arc::new(CefApp::new());
        Ok(Arc::new(Self { app }))
    }

    fn do_initialize() -> Result<(), crate::EngineError> {
        let mut settings = Settings::default();
        settings.windowless_rendering_enabled = false;
        settings.multi_threaded_message_loop = true;
        settings.external_message_pump = true; // We pump the message loop ourselves
        settings.no_sandbox = true;
        settings.log_severity = cef_log_severity_t::LOGSEVERITY_DISABLE;
        settings.locale = cef::CefString::from("en-US").into_raw();

        let args = cef_main_args_t { argc: 0, argv: std::ptr::null_mut() };
        let result = unsafe {
            cef_initialize(
                &args,
                &settings.into_raw(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };

        if result != 0 {
            error!("CEF initialize failed: {}", result);
            return Err(crate::EngineError::Engine("CEF initialize failed".into()));
        }

        info!("CEF initialized successfully with external message pump");
        Ok(())
    }

    /// Pump the CEF message loop once. Should be called from the UI thread regularly.
    pub fn pump_message_loop() {
        unsafe {
            cef_do_message_loop_work();
        }
    }

    /// Run the CEF runtime. This spawns a task that pumps the CEF message loop
    /// and waits for shutdown signal.
    pub async fn run(self: Arc<Self>, mut shutdown_rx: tokio::sync::mpsc::Receiver<()>) {
        let shutdown = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let shutdown_clone = shutdown.clone();

        // Spawn shutdown watcher
        tokio::spawn(async move {
            shutdown_rx.recv().await;
            info!("Shutdown signal received, terminating CEF");
            shutdown_clone.store(true, std::sync::atomic::Ordering::Relaxed);
            unsafe {
                cef_shutdown();
            }
        });

        // Pump CEF message loop on a timer
        loop {
            if shutdown.load(Ordering::Relaxed) {
                break;
            }
            Self::pump_message_loop();
            tokio::time::sleep(Duration::from_millis(16)).await; // ~60 FPS
        }
    }
}

impl Drop for CefRuntime {
    fn drop(&mut self) {
        // CEF shutdown is handled in run()
    }
}