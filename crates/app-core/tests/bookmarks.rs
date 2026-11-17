//! The bookmark star through the real actor with a mock engine: Cmd+D adds
//! and removes, `TabInfo::bookmarked` follows, and the window kind rules hold.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_core::{AppError, Browser, BrowserHandle, TabId, TabInfo, Url};
use common::{TempDir, factory, offline};
use engine_api::EngineEvent;

async fn start(dir: &TempDir) -> (BrowserHandle, common::SinkSlot) {
    let log = Arc::new(Mutex::new(Vec::new()));
    let slot: common::SinkSlot = Arc::new(Mutex::new(None));
    let (handle, _) = Browser::start(
        offline(dir.path().to_path_buf()),
        factory(log, Arc::clone(&slot)),
    )
    .await
    .unwrap();
    (handle, slot)
}

async fn tab(handle: &BrowserHandle, id: TabId) -> TabInfo {
    handle
        .tabs()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.id == id)
        .unwrap()
}

/// Engine events are applied on the actor's own schedule: wait for the URL.
async fn navigate(handle: &BrowserHandle, slot: &common::SinkSlot, id: TabId, url: &str) {
    let sink = slot.lock().unwrap().clone().unwrap();
    sink.emit(EngineEvent::UrlChanged {
        view: id.view(),
        url: Url::parse(url).unwrap(),
    });
    for _ in 0..200 {
        if tab(handle, id).await.url.as_str() == url {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("url never changed to {url}");
}

fn title(slot: &common::SinkSlot, id: TabId, text: &str) {
    let sink = slot.lock().unwrap().clone().unwrap();
    sink.emit(EngineEvent::TitleChanged {
        view: id.view(),
        title: text.into(),
    });
}

#[tokio::test]
async fn toggle_adds_then_removes_and_the_tab_follows() {
    let dir = TempDir::new();
    let (handle, slot) = start(&dir).await;
    let id = handle.tabs().await.unwrap()[0].id;
    navigate(&handle, &slot, id, "https://a.example/page").await;
    title(&slot, id, "Page A");
    for _ in 0..200 {
        if tab(&handle, id).await.title == "Page A" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!tab(&handle, id).await.bookmarked);

    assert!(handle.toggle_bookmark(id).await.unwrap());
    assert!(tab(&handle, id).await.bookmarked);
    let all = handle.bookmarks().await.unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].title, "Page A");
    assert!(all[0].parent.is_none());

    // Another page is not bookmarked; going back to the first one is.
    navigate(&handle, &slot, id, "https://b.example/").await;
    assert!(!tab(&handle, id).await.bookmarked);
    navigate(&handle, &slot, id, "https://a.example/page").await;
    assert!(tab(&handle, id).await.bookmarked);

    // Duplicates (added through the old API) are all removed by one toggle.
    handle
        .add_bookmark("dup", &Url::parse("https://a.example/page").unwrap())
        .await
        .unwrap();
    assert_eq!(handle.bookmarks().await.unwrap().len(), 2);
    assert!(!handle.toggle_bookmark(id).await.unwrap());
    assert!(!tab(&handle, id).await.bookmarked);
    assert!(handle.bookmarks().await.unwrap().is_empty());
    // Nothing was written to the history by the bookmark actions.
    assert!(
        handle
            .search_history("a.example", 10)
            .await
            .unwrap()
            .is_empty()
    );
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn an_untitled_page_uses_its_short_address_and_search_finds_it() {
    let dir = TempDir::new();
    let (handle, slot) = start(&dir).await;
    let id = handle.tabs().await.unwrap()[0].id;
    navigate(&handle, &slot, id, "https://news.example/world/").await;
    // The mock engine titles new pages; an empty title is what a bare page has.
    title(&slot, id, "");
    for _ in 0..200 {
        if tab(&handle, id).await.title.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(handle.toggle_bookmark(id).await.unwrap());
    let found = handle.search_bookmarks("NEWS", 5).await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].title, "news.example/world");
    assert!(handle.search_bookmarks("zzz", 5).await.unwrap().is_empty());
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_private_window_can_bookmark() {
    let dir = TempDir::new();
    let (handle, slot) = start(&dir).await;
    let window = handle.new_window(true).await.unwrap();
    let id = handle
        .tabs()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.window == window)
        .unwrap()
        .id;
    navigate(&handle, &slot, id, "https://p.example/").await;
    assert!(handle.toggle_bookmark(id).await.unwrap());
    assert!(tab(&handle, id).await.bookmarked);
    assert_eq!(handle.bookmarks().await.unwrap().len(), 1);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_protected_window_is_refused_and_writes_nothing() {
    let dir = TempDir::new();
    let (handle, _slot) = start(&dir).await;
    let window = handle
        .new_protected_window(Url::parse("https://secret.example/").unwrap())
        .await
        .unwrap();
    let id = handle
        .tabs()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.window == window)
        .unwrap()
        .id;
    let result = handle.toggle_bookmark(id).await;
    assert!(matches!(result, Err(AppError::NotBookmarkable(_))));
    assert!(handle.bookmarks().await.unwrap().is_empty());
    assert!(!tab(&handle, id).await.bookmarked);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn pages_that_are_not_web_or_file_pages_cannot_be_bookmarked() {
    let dir = TempDir::new();
    let (handle, slot) = start(&dir).await;
    let id = handle.tabs().await.unwrap()[0].id;
    for url in ["about:blank", "data:text/html,warning"] {
        navigate(&handle, &slot, id, url).await;
        let result = handle.toggle_bookmark(id).await;
        assert!(matches!(result, Err(AppError::NotBookmarkable(_))), "{url}");
    }
    assert!(handle.bookmarks().await.unwrap().is_empty());
    navigate(&handle, &slot, id, "file:///tmp/page.html").await;
    assert!(handle.toggle_bookmark(id).await.unwrap());
    handle.shutdown().await.unwrap();
}
