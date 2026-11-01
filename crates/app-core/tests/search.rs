//! Search engine choice through the real actor.

mod common;

use app_core::{AppError, Browser, BrowserConfig, SearchChoice};
use common::{TempDir, factory};

async fn start(dir: &TempDir, config: impl FnOnce(&mut BrowserConfig)) -> app_core::BrowserHandle {
    let mut cfg = BrowserConfig::new(dir.path().to_path_buf());
    config(&mut cfg);
    Browser::start(cfg, factory(Arc::default(), Arc::default()))
        .await
        .unwrap()
        .0
}

use std::sync::Arc;

async fn url_of(handle: &app_core::BrowserHandle, input: &str) -> String {
    let id = handle.open_tab(input, true).await.unwrap();
    let tabs = handle.tabs().await.unwrap();
    tabs.iter().find(|t| t.id == id).unwrap().url.to_string()
}

#[tokio::test]
async fn chosen_engine_persists_across_restart() {
    let dir = TempDir::new();
    let handle = start(&dir, |_| {}).await;
    assert_eq!(handle.search_engines().len(), 10);
    assert_eq!(
        handle.search_engine().await.unwrap(),
        SearchChoice::default()
    );
    assert_eq!(
        url_of(&handle, "rust lang").await,
        "https://duckduckgo.com/?q=rust+lang"
    );
    handle
        .set_search_engine(SearchChoice::BuiltIn("bing".into()))
        .await
        .unwrap();
    assert_eq!(
        url_of(&handle, "rust lang").await,
        "https://www.bing.com/search?q=rust+lang"
    );
    handle.shutdown().await.unwrap();

    let handle = start(&dir, |_| {}).await;
    assert_eq!(
        handle.search_engine().await.unwrap(),
        SearchChoice::BuiltIn("bing".into())
    );
    assert_eq!(
        url_of(&handle, "rust lang").await,
        "https://www.bing.com/search?q=rust+lang"
    );
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn invalid_choice_is_rejected_and_previous_kept() {
    let dir = TempDir::new();
    let handle = start(&dir, |_| {}).await;
    handle
        .set_search_engine(SearchChoice::BuiltIn("kagi".into()))
        .await
        .unwrap();
    for bad in [
        SearchChoice::Custom {
            name: "X".into(),
            template: "https://x.test/".into(),
        },
        SearchChoice::BuiltIn("nope".into()),
    ] {
        assert!(matches!(
            handle.set_search_engine(bad).await,
            Err(AppError::InvalidSearchTemplate(_))
        ));
    }
    assert_eq!(
        handle.search_engine().await.unwrap(),
        SearchChoice::BuiltIn("kagi".into())
    );
    handle.shutdown().await.unwrap();
    let handle = start(&dir, |_| {}).await;
    assert_eq!(
        handle.search_engine().await.unwrap(),
        SearchChoice::BuiltIn("kagi".into())
    );
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn custom_engine_round_trips_and_config_template_wins() {
    let dir = TempDir::new();
    let custom = SearchChoice::Custom {
        name: "Mine".into(),
        template: "https://x.test/s?q={}".into(),
    };
    let handle = start(&dir, |_| {}).await;
    handle.set_search_engine(custom.clone()).await.unwrap();
    assert_eq!(url_of(&handle, "a b").await, "https://x.test/s?q=a+b");
    handle.shutdown().await.unwrap();

    let handle = start(&dir, |_| {}).await;
    assert_eq!(handle.search_engine().await.unwrap(), custom);
    handle.shutdown().await.unwrap();

    let handle = start(&dir, |c| {
        c.search_template = "https://www.ecosia.org/search?q={}".into();
    })
    .await;
    assert_eq!(
        handle.search_engine().await.unwrap(),
        SearchChoice::BuiltIn("ecosia".into())
    );
    handle.shutdown().await.unwrap();
}
