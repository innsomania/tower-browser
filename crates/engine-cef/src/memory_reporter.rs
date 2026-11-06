//! Memory reporter for CEF.

use engine_api::{ProcessKind, ProcessMemory, MemoryReport};
use crate::view_map::ViewMap;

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

        // In real implementation, use CEF's GetProcessMemory or similar
        // For now, return placeholder data
        for view in views {
            processes.push(ProcessMemory {
                kind: ProcessKind::Renderer,
                bytes: 50_000_000, // placeholder
                views: vec![view.id],
            });
        }

        processes.push(ProcessMemory {
            kind: ProcessKind::Browser,
            bytes: 100_000_000,
            views: vec![],
        });

        MemoryReport { processes }
    }
}

use std::sync::Arc;
use engine_api::{ProcessKind, ProcessMemory, MemoryReport};