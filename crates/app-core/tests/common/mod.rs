//! Shared helpers for the integration tests.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use app_core::{BrowserConfig, BrowserEngine, EventSink};
use engine_api::{EngineCapabilities, EngineCommand, EngineError, RequestPolicy};
use engine_mock::MockEngine;

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Unique temp directory removed on drop.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("oxira-app-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub type Log = Arc<Mutex<Vec<EngineCommand>>>;
pub type SinkSlot = Arc<Mutex<Option<Arc<dyn EventSink>>>>;

/// Mock engine that records every command it is given.
pub struct RecordingEngine {
    inner: MockEngine,
    log: Log,
}

impl BrowserEngine for RecordingEngine {
    fn name(&self) -> &str {
        "recording-mock"
    }

    fn capabilities(&self) -> EngineCapabilities {
        self.inner.capabilities()
    }

    fn execute(&self, command: EngineCommand) -> Result<(), EngineError> {
        self.log.lock().unwrap().push(command.clone());
        self.inner.execute(command)
    }

    fn set_request_policy(&self, policy: Option<Arc<dyn RequestPolicy>>) {
        self.inner.set_request_policy(policy);
    }

    fn set_search_engine_name(&self, name: &str) {
        self.inner.set_search_engine_name(name);
    }
}

/// Engine factory that records commands into `log` and stores the sink in `slot`.
pub fn factory(
    log: Log,
    slot: SinkSlot,
) -> impl FnOnce(Arc<dyn EventSink>) -> Arc<dyn BrowserEngine> {
    move |sink| {
        *slot.lock().unwrap() = Some(Arc::clone(&sink));
        Arc::new(RecordingEngine {
            inner: MockEngine::new(sink),
            log,
        })
    }
}

/// Config for a profile directory with the filter auto-update off (no network).
pub fn offline(profile: PathBuf) -> BrowserConfig {
    let mut config = BrowserConfig::new(profile);
    config.filter_auto_update = false;
    config.danger_sources = Vec::new();
    // Never reach the real network: a closed local port fails at once.
    config.filter_resources = core_filters::FilterList::new(
        "ublock-resources",
        "http://127.0.0.1:1/resources.json".parse().unwrap(),
    );
    config
}
