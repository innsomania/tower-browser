//! What the new tab page reads from the core: the closed tabs a window may reopen
//! (with title and time, reopened by entry) and the most visited sites, through the
//! real actor with a mock engine and a fixed clock.

mod common;

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_core::{Browser, BrowserHandle, Url};
use common::{TempDir, factory, offline};
use engine_api::EngineEvent;

async fn start(dir: &TempDir, clock: &Arc<AtomicI64>) -> (BrowserHandle, common::SinkSlot) {
    let log = Arc::new(Mutex::new(Vec::new()));
    let slot: common::SinkSlot = Arc::new(Mutex::new(None));
    let mut config = offline(dir.path().to_path_buf());
    let c = Arc::clone(clock);
    config.clock = Arc::new(move || c.load(Ordering::Relaxed));
    let (handle, _) = Browser::start(config, factory(log, Arc::clone(&slot)))
        .await
        .unwrap();
    (handle, slot)
}

/// Waits until the tab's title is the one the engine reported.
async fn title(handle: &BrowserHandle, slot: &common::SinkSlot, tab: app_core::TabId, t: &str) {
    let sink = slot.lock().unwrap().clone().unwrap();
    sink.emit(EngineEvent::TitleChanged {
        view: tab.view(),
        title: t.to_owned(),
    });
    for _ in 0..300 {
        let tabs = handle.tabs().await.unwrap();
        if tabs.iter().any(|x| x.id == tab && x.title == t) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("title never set");
}

#[tokio::test]
async fn closed_tabs_list_per_window_kind_newest_first_and_reopen_by_entry() {
    let dir = TempDir::new();
    let clock = Arc::new(AtomicI64::new(1_000));
    let (handle, slot) = start(&dir, &clock).await;
    let normal = handle.windows().await.unwrap()[0].id;
    let private = handle.new_window(true).await.unwrap();

    // Three normal tabs and one private tab are closed, at different times.
    let mut urls = Vec::new();
    for (i, name) in ["one", "two", "three"].iter().enumerate() {
        let url = format!("https://{name}.example/");
        let tab = handle.open_tab_in(normal, &url, true).await.unwrap();
        title(&handle, &slot, tab, &format!("Title {name}")).await;
        clock.store(10_000 * (i as i64 + 1), Ordering::Relaxed);
        handle.close_tab(tab).await.unwrap();
        urls.push(url);
    }
    let p = handle
        .open_tab_in(private, "https://secret.example/", true)
        .await
        .unwrap();
    clock.store(99_000, Ordering::Relaxed);
    handle.close_tab(p).await.unwrap();

    // The normal window sees its own kind only, newest first, with title and time.
    let list = handle.closed_tabs(normal, 10).await.unwrap();
    assert!(list.iter().all(|c| !c.url.as_str().contains("secret")));
    let shown: Vec<(&str, &str, i64)> = list
        .iter()
        .take(3)
        .map(|c| (c.url.as_str(), c.title.as_str(), c.closed_at_ms))
        .collect();
    assert_eq!(
        shown,
        [
            ("https://three.example/", "Title three", 30_000),
            ("https://two.example/", "Title two", 20_000),
            ("https://one.example/", "Title one", 10_000),
        ]
    );
    // The limit counts newest first.
    assert_eq!(handle.closed_tabs(normal, 2).await.unwrap().len(), 2);
    assert!(handle.closed_tabs(normal, 0).await.unwrap().is_empty());
    // Entry ids are all different.
    let mut ids: Vec<u64> = list.iter().map(|c| c.id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), list.len());

    // The private window sees only the private one.
    let plist = handle.closed_tabs(private, 10).await.unwrap();
    assert_eq!(plist.len(), 1);
    assert_eq!(plist[0].url.as_str(), "https://secret.example/");

    // Reopening by entry takes that exact tab (not the newest) and removes it from the list.
    let two = list.iter().find(|c| c.url.as_str() == urls[1]).unwrap();
    let back = handle
        .reopen_closed_entry(normal, two.id)
        .await
        .unwrap()
        .expect("the tab reopens");
    let tabs = handle.tabs().await.unwrap();
    let reopened = tabs.iter().find(|t| t.id == back).unwrap();
    assert_eq!(reopened.url.as_str(), "https://two.example/");
    assert!(!reopened.private && reopened.window == normal);
    let after = handle.closed_tabs(normal, 10).await.unwrap();
    assert!(after.iter().all(|c| c.id != two.id));
    assert_eq!(after.len(), list.len() - 1);
    // The same entry again, and an entry of the other kind of window: nothing.
    assert_eq!(
        handle.reopen_closed_entry(normal, two.id).await.unwrap(),
        None
    );
    assert_eq!(
        handle
            .reopen_closed_entry(normal, plist[0].id)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        handle
            .reopen_closed_entry(private, after[0].id)
            .await
            .unwrap(),
        None
    );
    // The private tab is still listed and reopens in the private window.
    let pback = handle
        .reopen_closed_entry(private, plist[0].id)
        .await
        .unwrap()
        .expect("the private tab reopens");
    let tabs = handle.tabs().await.unwrap();
    assert!(
        tabs.iter()
            .find(|t| t.id == pback)
            .is_some_and(|t| t.private && t.window == private)
    );
    assert!(handle.closed_tabs(private, 10).await.unwrap().is_empty());
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn closed_tabs_of_an_unknown_window_is_an_error() {
    let dir = TempDir::new();
    let clock = Arc::new(AtomicI64::new(0));
    let (handle, _) = start(&dir, &clock).await;
    let gone = handle.new_window(false).await.unwrap();
    handle.close_window(gone).await.unwrap();
    assert!(handle.closed_tabs(gone, 4).await.is_err());
    assert!(handle.reopen_closed_entry(gone, 1).await.is_err());
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn top_sites_come_from_the_history_by_visits() {
    let dir = TempDir::new();
    let clock = Arc::new(AtomicI64::new(5_000));
    let (handle, slot) = start(&dir, &clock).await;
    let tab = handle.tabs().await.unwrap()[0].id;
    let sink = slot.lock().unwrap().clone().unwrap();
    for (i, url) in [
        "https://a.example/1",
        "https://b.example/",
        "https://a.example/2",
        "about:blank",
    ]
    .iter()
    .enumerate()
    {
        clock.store(5_000 + i as i64, Ordering::Relaxed);
        sink.emit(EngineEvent::LoadFinished {
            view: tab.view(),
            url: Url::parse(url).unwrap(),
        });
        for _ in 0..300 {
            if handle.recent_history(100, 0).await.unwrap().len() >= (i + 1).min(3) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    let top = handle.top_sites(8).await.unwrap();
    let hosts: Vec<&str> = top.iter().map(|t| t.url.host_str().unwrap()).collect();
    assert_eq!(hosts, ["a.example", "b.example"]);
    assert_eq!(top[0].visit_count, 2);
    assert_eq!(top[0].url.as_str(), "https://a.example/");
    assert!(handle.top_sites(0).await.unwrap().is_empty());
    handle.shutdown().await.unwrap();
}
