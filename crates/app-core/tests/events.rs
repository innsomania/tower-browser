//! Lifecycle and engine-event handling through the actor.

mod common;

use std::sync::{Arc, Mutex};

use app_core::{Browser, BrowserConfig, Lifecycle, Url};
use common::{TempDir, factory};
use engine_api::{EngineCommand, EngineEvent};

#[tokio::test]
async fn activating_a_discarded_tab_sends_reload() {
    let dir = TempDir::new();
    let log = Arc::new(Mutex::new(Vec::new()));
    let (handle, _) = Browser::start(
        BrowserConfig::new(dir.path().to_path_buf()),
        factory(Arc::clone(&log), Arc::default()),
    )
    .await
    .unwrap();
    let a = handle.open_tab("https://example.com", true).await.unwrap();
    let b = handle
        .open_tab("https://rust-lang.org", false)
        .await
        .unwrap();
    handle.discard(b).await.unwrap();
    let tabs = handle.tabs().await.unwrap();
    assert_eq!(
        tabs.iter().find(|t| t.id == b).unwrap().lifecycle,
        Lifecycle::Discarded
    );
    assert_eq!(
        tabs.iter().find(|t| t.id == a).unwrap().lifecycle,
        Lifecycle::Active
    );

    log.lock().unwrap().clear();
    handle.activate(b).await.unwrap();
    assert!(
        log.lock()
            .unwrap()
            .contains(&EngineCommand::Reload { view: b.view() })
    );
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn new_view_request_opens_background_tab() {
    let dir = TempDir::new();
    let slot = Arc::new(Mutex::new(None));
    let (handle, _) = Browser::start(
        BrowserConfig::new(dir.path().to_path_buf()),
        factory(Arc::default(), Arc::clone(&slot)),
    )
    .await
    .unwrap();
    let a = handle.open_tab("https://example.com", true).await.unwrap();
    let sink = slot.lock().unwrap().clone().unwrap();
    sink.emit(EngineEvent::NewViewRequested {
        opener: a.view(),
        url: Url::parse("https://popup.example.org/").unwrap(),
    });
    let tabs = handle.tabs().await.unwrap();
    let popup = tabs
        .iter()
        .find(|t| t.url.as_str() == "https://popup.example.org/")
        .expect("popup tab");
    assert_eq!(popup.lifecycle, Lifecycle::Background);
    assert_eq!(
        tabs.iter().find(|t| t.id == a).unwrap().lifecycle,
        Lifecycle::Active
    );
    handle.shutdown().await.unwrap();
}
