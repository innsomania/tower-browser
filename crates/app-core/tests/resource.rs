//! Resource management through the real actor with a mock engine.

mod common;

use std::sync::{Arc, Mutex};

use app_core::{
    Action, Browser, BrowserConfig, BrowserHandle, FixedSource, Lifecycle, ResourceMode,
    SystemMemory,
};
use common::{TempDir, factory};

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;

fn config(dir: &TempDir, available: u64) -> BrowserConfig {
    let mut config = BrowserConfig::new(dir.path().to_path_buf()).with_memory_source(move || {
        FixedSource::new(SystemMemory {
            total: 16 * GIB,
            available,
        })
    });
    config.resource_tick = None;
    config
}

async fn start(dir: &TempDir, available: u64) -> BrowserHandle {
    let log = Arc::new(Mutex::new(Vec::new()));
    Browser::start(config(dir, available), factory(log, Arc::default()))
        .await
        .unwrap()
        .0
}

async fn open_tabs(handle: &BrowserHandle, n: usize) {
    for i in 1..=n {
        handle
            .open_tab(&format!("https://example.com/{i}"), true)
            .await
            .unwrap();
    }
}

fn custom(s: &str) -> ResourceMode {
    s.parse().unwrap()
}

#[tokio::test]
async fn budget_discards_tabs_until_within_one_gib() {
    let dir = TempDir::new();
    let handle = start(&dir, 12 * GIB).await;
    open_tabs(&handle, 20).await;
    handle
        .set_resource_mode(custom("custom:1024:0:none:0"))
        .await
        .unwrap();
    let actions = handle.run_resource_tick().await.unwrap();
    assert!(!actions.is_empty());
    handle.run_resource_tick().await.unwrap();
    let report = handle.memory_report().await.unwrap().unwrap();
    assert!(report.total_bytes() <= GIB, "{}", report.total_bytes());
    let tabs = handle.tabs().await.unwrap();
    let last = tabs.last().unwrap();
    assert_eq!(last.lifecycle, Lifecycle::Active);
    assert!(tabs.iter().any(|t| t.lifecycle == Lifecycle::Discarded));
}

#[tokio::test]
async fn resource_mode_persists() {
    let dir = TempDir::new();
    let handle = start(&dir, 12 * GIB).await;
    assert_eq!(
        handle.resource_mode().await.unwrap(),
        ResourceMode::Balanced
    );
    handle
        .set_resource_mode(ResourceMode::Aggressive)
        .await
        .unwrap();
    handle.shutdown().await.unwrap();
    let handle = start(&dir, 12 * GIB).await;
    assert_eq!(
        handle.resource_mode().await.unwrap(),
        ResourceMode::Aggressive
    );
}

#[tokio::test]
async fn critical_pressure_discards_every_non_active_tab() {
    let dir = TempDir::new();
    // Seed a saved session with a pinned tab; the handle cannot pin tabs.
    let tabs = (1..=5)
        .map(|i| core_tabs::TabSnapshot {
            url: format!("https://example.com/{i}").parse().unwrap(),
            title: String::new(),
            pinned: i == 2,
        })
        .collect();
    let (mut storage, _) = core_storage::Storage::open(&dir.path().join("oxira.db")).unwrap();
    storage
        .save_session(&core_tabs::SessionSnapshot {
            tabs,
            active_index: Some(0),
        })
        .unwrap();
    drop(storage);

    let handle = start(&dir, 16 * GIB / 100).await;
    let ids: Vec<_> = handle.tabs().await.unwrap().iter().map(|t| t.id).collect();
    // Bring every tab to life; the last one stays active.
    for id in &ids {
        handle.activate(*id).await.unwrap();
    }
    let before = handle.tabs().await.unwrap();
    assert!(before[1].pinned);
    assert!(
        before[..4]
            .iter()
            .all(|t| t.lifecycle == Lifecycle::Background)
    );

    let actions = handle.run_resource_tick().await.unwrap();
    assert_eq!(actions.len(), 4);
    assert!(actions.iter().all(|a| matches!(a, Action::Discard(_))));
    let tabs = handle.tabs().await.unwrap();
    assert!(
        tabs[..4]
            .iter()
            .all(|t| t.lifecycle == Lifecycle::Discarded)
    );
    assert_eq!(tabs[4].lifecycle, Lifecycle::Active);
}

#[tokio::test]
async fn performance_mode_leaves_fresh_tabs_alone() {
    let dir = TempDir::new();
    let handle = start(&dir, 12 * GIB).await;
    handle
        .set_resource_mode(ResourceMode::Performance)
        .await
        .unwrap();
    open_tabs(&handle, 5).await;
    let before = handle.tabs().await.unwrap();
    assert!(handle.run_resource_tick().await.unwrap().is_empty());
    assert_eq!(handle.tabs().await.unwrap(), before);
}
