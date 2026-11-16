//! A failed load and the engine's error page, through the real actor with
//! the mock engine: the tab keeps the failed URL, nothing is recorded.

mod common;

use std::sync::Arc;

use app_core::{Browser, BrowserEngine, BrowserHandle, EventSink};
use common::{TempDir, offline};
use engine_mock::{MockConfig, MockEngine};

async fn start(dir: &TempDir) -> BrowserHandle {
    let mut config = MockConfig {
        error_pages: true,
        ..MockConfig::default()
    };
    config.failing_hosts.insert("bad.test".to_owned());
    let (handle, _) = Browser::start(
        offline(dir.path().to_path_buf()),
        move |sink: Arc<dyn EventSink>| {
            Arc::new(MockEngine::with_config(sink, config)) as Arc<dyn BrowserEngine>
        },
    )
    .await
    .unwrap();
    handle
}

#[tokio::test]
async fn failed_tab_keeps_its_url_and_is_not_recorded() {
    let dir = TempDir::new();
    let handle = start(&dir).await;
    let good = handle.open_tab("https://good.test/", true).await.unwrap();
    let bad = handle.open_tab("https://bad.test/x", true).await.unwrap();

    let tabs = handle.tabs().await.unwrap();
    let t = tabs.iter().find(|t| t.id == bad).unwrap();
    assert_eq!(t.url.as_str(), "https://bad.test/x");
    assert_eq!(t.title, "bad.test");
    assert!(!t.loading);
    // The good tab is unaffected.
    assert_eq!(
        tabs.iter().find(|t| t.id == good).unwrap().url.as_str(),
        "https://good.test/"
    );

    // Retrying (reload) fails again the same way: still the failed URL.
    handle.reload(bad).await.unwrap();
    let t = handle
        .tabs()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.id == bad)
        .unwrap();
    assert_eq!(t.url.as_str(), "https://bad.test/x");
    assert!(!t.loading);

    // History: the good page is recorded; neither the failed URL nor the
    // error page is.
    assert!(!handle.search_history("good", 10).await.unwrap().is_empty());
    assert!(handle.search_history("bad", 10).await.unwrap().is_empty());
    assert!(handle.search_history("data", 10).await.unwrap().is_empty());
    assert!(handle.search_history("error", 10).await.unwrap().is_empty());
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn session_saves_the_failed_url_not_the_error_page() {
    let dir = TempDir::new();
    let handle = start(&dir).await;
    let bad = handle.open_tab("https://bad.test/x", true).await.unwrap();
    handle.shutdown().await.unwrap();

    let handle = start(&dir).await;
    let tabs = handle.tabs().await.unwrap();
    let t = tabs.iter().find(|t| t.url.host_str() == Some("bad.test"));
    assert!(t.is_some(), "restored tabs: {tabs:?}, was {bad:?}");
    assert_eq!(t.unwrap().url.as_str(), "https://bad.test/x");
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn stop_ends_loading_through_the_core() {
    let dir = TempDir::new();
    let handle = start(&dir).await;
    let id = handle.open_tab("https://good.test/", true).await.unwrap();
    handle.stop(id).await.unwrap();
    assert!(
        !handle
            .tabs()
            .await
            .unwrap()
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .loading
    );
    handle.shutdown().await.unwrap();
}
