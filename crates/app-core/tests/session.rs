//! Session restore and history through the real actor with a mock engine.

mod common;

use std::sync::{Arc, Mutex};

use app_core::{Browser, Lifecycle};
use common::{TempDir, factory};
use engine_api::EngineCommand;

const URLS: [&str; 3] = [
    "https://example.com/",
    "https://rust-lang.org/",
    "https://github.com/",
];

#[tokio::test]
async fn session_restores_lazily_and_history_is_searchable() {
    let dir = TempDir::new();

    let log = Arc::new(Mutex::new(Vec::new()));
    let (handle, report) = Browser::start(
        common::offline(dir.path().to_path_buf()),
        factory(log, Arc::default()),
    )
    .await
    .unwrap();
    assert_eq!(report.restored_tabs, 0);
    let home = handle.tabs().await.unwrap()[0].id;
    for url in URLS {
        handle.open_tab(url, true).await.unwrap();
    }
    handle.close_tab(home).await.unwrap();
    let before = handle.tabs().await.unwrap();
    assert_eq!(before.len(), 3);
    handle.shutdown().await.unwrap();
    assert!(matches!(
        handle.tabs().await,
        Err(app_core::AppError::Closed)
    ));

    let log = Arc::new(Mutex::new(Vec::new()));
    let (handle, report) = Browser::start(
        common::offline(dir.path().to_path_buf()),
        factory(Arc::clone(&log), Arc::default()),
    )
    .await
    .unwrap();
    assert_eq!(report.restored_tabs, 3);
    let after = handle.tabs().await.unwrap();
    let urls: Vec<_> = after.iter().map(|t| t.url.as_str().to_owned()).collect();
    assert_eq!(urls, URLS);
    let active =
        |tabs: &[app_core::TabInfo]| tabs.iter().position(|t| t.lifecycle == Lifecycle::Active);
    assert_eq!(active(&after), active(&before));
    let creates = log
        .lock()
        .unwrap()
        .iter()
        .filter(|c| matches!(c, EngineCommand::CreateView { .. }))
        .count();
    assert_eq!(creates, 1);

    let found = handle.search_history("rust", 10).await.unwrap();
    assert!(found.iter().any(|e| e.url.as_str() == URLS[1]));
    handle.shutdown().await.unwrap();
}

/// R7: on a normal start (nothing wakes the tabs) the restored active tab gets
/// exactly one view, created visible and with its own URL, and nothing hides it.
#[tokio::test]
async fn restored_active_tab_gets_a_visible_view_at_start() {
    let dir = TempDir::new();
    let (handle, _) = Browser::start(
        common::offline(dir.path().to_path_buf()),
        factory(Arc::default(), Arc::default()),
    )
    .await
    .unwrap();
    let home = handle.tabs().await.unwrap()[0].id;
    handle
        .open_tab("https://www.youtube.com/", true)
        .await
        .unwrap();
    handle.close_tab(home).await.unwrap();
    handle
        .open_tab("https://en.wikipedia.org/", false)
        .await
        .unwrap();
    let before = handle.tabs().await.unwrap();
    let active_url = before
        .iter()
        .find(|t| t.lifecycle == Lifecycle::Active)
        .unwrap()
        .url
        .clone();
    handle.shutdown().await.unwrap();

    let log = Arc::new(Mutex::new(Vec::new()));
    let (handle, report) = Browser::start(
        common::offline(dir.path().to_path_buf()),
        factory(Arc::clone(&log), Arc::default()),
    )
    .await
    .unwrap();
    assert_eq!(report.restored_tabs, 2);
    let tabs = handle.tabs().await.unwrap();
    let active = tabs
        .iter()
        .find(|t| t.lifecycle == Lifecycle::Active)
        .expect("a restored active tab");
    let log = log.lock().unwrap();
    let creates: Vec<_> = log
        .iter()
        .filter_map(|c| match c {
            EngineCommand::CreateView {
                view, url, visible, ..
            } => Some((*view, url, *visible)),
            _ => None,
        })
        .collect();
    assert_eq!(creates.len(), 1, "only the active tab gets a view: {log:?}");
    assert_eq!(creates[0].0, active.id.view());
    assert_eq!(creates[0].1, &active_url);
    assert!(creates[0].2, "the view is created visible");
    assert!(
        !log.iter().any(|c| matches!(
            c,
            EngineCommand::SetVisible { visible: false, .. } | EngineCommand::Discard { .. }
        )),
        "nothing hides or discards the restored tab: {log:?}"
    );
}
