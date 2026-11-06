//! CEF application implementation for browser process.

use std::sync::Arc;
use cef::{App, BrowserProcessHandler, CefString, SchemeRegistrar};
use tracing::info;

use crate::command_handler::CommandHandler;
use crate::view_map::ViewMap;

/// CEF application for the browser process.
pub struct CefApp {
    command_handler: Arc<CommandHandler>,
    view_map: Arc<ViewMap>,
}

impl CefApp {
    pub fn new() -> Self {
        Self {
            command_handler: Arc::new(CommandHandler::placeholder()),
            view_map: Arc::new(crate::view_map::ViewMap::new()),
        }
    }

    pub fn with_dependencies(
        command_handler: Arc<CommandHandler>,
        view_map: Arc<ViewMap>,
    ) -> Self {
        Self { command_handler, view_map }
    }
}

impl cef::App for CefApp {
    fn on_register_custom_schemes(&mut self, _registrar: &mut cef::SchemeRegistrar) {
        info!("Registering custom schemes");
    }

    fn get_browser_process_handler(&self) -> Option<&dyn cef::BrowserProcessHandler> {
        Some(self)
    }
}

impl cef::BrowserProcessHandler for CefApp {
    fn on_context_initialized(&mut self) {
        info!("CEF context initialized");
    }

    fn on_schedule_message_pump_work(&mut self, _delay_ms: i64) {
        // CEF needs us to pump the message loop
    }
}