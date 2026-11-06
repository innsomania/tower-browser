//! Render process handler for memory reporting.

use engine_api::{EngineEvent, ViewId, ProcessKind, ProcessMemory, MemoryReport};
use cef::{RenderProcessHandler, Browser, CefString, TaskManager, TaskInfo};
use tracing::{debug, info};

use crate::view_map::ViewMap;

pub struct RenderProcessHandlerImpl {
    view_id: ViewId,
    event_sink: Arc<dyn Fn(EngineEvent) + Send + Sync>,
    view_map: Arc<ViewMap>,
}

impl RenderProcessHandlerImpl {
    pub fn new(
        view_id: ViewId,
        event_sink: Arc<dyn Fn(EngineEvent) + Send + Sync>,
        view_map: Arc<ViewMap>,
    ) -> Self {
        Self { view_id, event_sink, view_map }
    }

    fn emit(&self, event: EngineEvent) {
        (self.event_sink)(event);
    }
}

impl cef::RenderProcessHandler for RenderProcessHandlerImpl {
    fn on_render_thread_created(&self, _browser: &cef::Browser, _extra_info: &cef::DictionaryValue) {
        debug!("Render thread created for view: {:?}", self.view_id);
    }

    fn on_web_kit_initialized(&self) {
        debug!("WebKit initialized for view: {:?}", self.view_id);
    }

    fn on_browser_created(&self, browser: &cef::Browser, _extra_info: &cef::DictionaryValue) {
        debug!("Browser created in render process: {:?}", self.view_id);
    }

    fn on_browser_destroyed(&self, _browser: &cef::Browser) {
        debug!("Browser destroyed in render process: {:?}", self.view_id);
    }

    fn get_load_handler(&self, _browser: &cef::Browser) -> Option<cef::LoadHandler> {
        None
    }
}

/// Memory reporter that queries CEF for process memory.
pub struct MemoryReporter {
    view_map: Arc<ViewMap>,
}

impl MemoryReporter {
    pub fn new(view_map: Arc<ViewMap>) -> Self {
        Self { view_map }
    }

    pub fn collect(&self) -> MemoryReport {
        let views = self.view_map.all_views();
        let mut processes = Vec::new();

        // Try to get real memory info from CEF TaskManager
        if let Some(task_manager) = cef::task_manager_get() {
            for view in views {
                if let Some(browser) = self.view_map.get_browser(view.id) {
                    let browser_id = browser.get_identifier();
                    if let Some(task_id) = cef::task_manager_get().and_then(|tm| tm.task_id_for_browser_id(browser_id)) {
                        if let Some(task_info) = task_manager.task_info(task_id) {
                            processes.push(ProcessMemory {
                                kind: ProcessKind::Renderer,
                                bytes: task_info.memory as u64,
                                views: vec![view.id],
                            });
                            continue;
                        }
                    }
                }
                // Fallback to placeholder
                processes.push(ProcessMemory {
                    kind: ProcessKind::Renderer,
                    bytes: 50_000_000,
                    views: vec![view.id],
                });
            }
        } else {
            // Fallback to placeholder
            for view in views {
                processes.push(ProcessMemory {
                    kind: ProcessKind::Renderer,
                    bytes: 50_000_000,
                    views: vec![view.id],
                });
            }
        }

        processes.push(ProcessMemory {
            kind: ProcessKind::Browser,
            bytes: 100_000_000,
            views: vec![],
        });

        MemoryReport { processes }
    }
}