//! Reopen closed tab, move, pin and mute through the actor, on the mock engine.

mod common;

use std::sync::{Arc, Mutex};

use app_core::{Browser, BrowserHandle, TabId};
use common::{Log, SinkSlot, TempDir, factory};
use engine_api::{EngineCommand, EngineEvent};

async fn start(dir: &TempDir) -> (BrowserHandle, Log, SinkSlot) {
    let log: Log = Arc::new(Mutex::new(Vec::new()));
    let slot: SinkSlot = Arc::default();
    let (handle, _) = Browser::start(
        common::offline(dir.path().to_path_buf()),
        factory(Arc::clone(&log), Arc::clone(&slot)),
    )
    .await
    .unwrap();
    (handle, log, slot)
}

async fn urls(handle: &BrowserHandle) -> Vec<String> {
    handle
        .tabs()
        .await
        .unwrap()
        .iter()
        .map(|t| t.url.host_str().unwrap_or("").to_owned())
        .collect()
}

/// Three tabs a, b, c (after the home tab, which is closed).
async fn three(handle: &BrowserHandle) -> [TabId; 3] {
    let home = handle.tabs().await.unwrap()[0].id;
    let a = handle.open_tab("https://a.example/", true).await.unwrap();
    let b = handle.open_tab("https://b.example/", true).await.unwrap();
    let c = handle.open_tab("https://c.example/", true).await.unwrap();
    handle.close_tab(home).await.unwrap();
    [a, b, c]
}

#[tokio::test]
async fn reopening_walks_back_through_closed_tabs_at_their_places() {
    let dir = TempDir::new();
    let (handle, _, _) = start(&dir).await;
    let [a, b, c] = three(&handle).await;
    handle.close_tab(b).await.unwrap();
    handle.close_tab(a).await.unwrap();
    assert_eq!(urls(&handle).await, ["c.example"]);

    let first = handle.reopen_closed_tab().await.unwrap().unwrap();
    assert_eq!(urls(&handle).await, ["a.example", "c.example"]);
    let tabs = handle.tabs().await.unwrap();
    assert_eq!(tabs[0].id, first);
    assert_eq!(tabs[0].lifecycle, app_core::Lifecycle::Active);

    handle.reopen_closed_tab().await.unwrap().unwrap();
    assert_eq!(urls(&handle).await, ["a.example", "b.example", "c.example"]);
    // The home tab that `three` closed is the oldest entry.
    assert!(handle.reopen_closed_tab().await.unwrap().is_some());
    assert_eq!(handle.reopen_closed_tab().await.unwrap(), None);
    assert!(handle.tabs().await.unwrap().iter().any(|t| t.id == c));
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_closed_stack_keeps_the_last_25() {
    let dir = TempDir::new();
    let (handle, _, _) = start(&dir).await;
    handle
        .open_tab("https://keep.example/", true)
        .await
        .unwrap();
    for i in 0..27 {
        let id = handle
            .open_tab(&format!("https://t{i}.example/"), false)
            .await
            .unwrap();
        handle.close_tab(id).await.unwrap();
    }
    let mut reopened = 0;
    while handle.reopen_closed_tab().await.unwrap().is_some() {
        reopened += 1;
    }
    assert_eq!(reopened, 25);
    // The oldest two (t0, t1) are gone; the newest comes back first.
    assert!(!urls(&handle).await.contains(&"t1.example".to_owned()));
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_moved_tab_order_survives_a_restart() {
    let dir = TempDir::new();
    let (handle, _, _) = start(&dir).await;
    let [_, _, c] = three(&handle).await;
    handle.move_tab(c, 0).await.unwrap();
    assert_eq!(urls(&handle).await, ["c.example", "a.example", "b.example"]);
    assert!(handle.move_tab(TabId(999), 0).await.is_err());
    handle.shutdown().await.unwrap();

    let (handle, _, _) = start(&dir).await;
    assert_eq!(urls(&handle).await, ["c.example", "a.example", "b.example"]);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn pinned_tabs_stay_first_and_survive_a_restart() {
    let dir = TempDir::new();
    let (handle, _, _) = start(&dir).await;
    let [a, b, c] = three(&handle).await;
    handle.set_pinned(c, true).await.unwrap();
    assert_eq!(urls(&handle).await, ["c.example", "a.example", "b.example"]);
    handle.set_pinned(b, true).await.unwrap();
    assert_eq!(urls(&handle).await, ["c.example", "b.example", "a.example"]);

    // A pinned tab cannot leave the pinned block, an ordinary one cannot enter it.
    handle.move_tab(c, 2).await.unwrap();
    assert_eq!(urls(&handle).await, ["b.example", "c.example", "a.example"]);
    handle.move_tab(a, 0).await.unwrap();
    assert_eq!(urls(&handle).await, ["b.example", "c.example", "a.example"]);
    handle.shutdown().await.unwrap();

    let (handle, _, _) = start(&dir).await;
    let tabs = handle.tabs().await.unwrap();
    let pinned: Vec<bool> = tabs.iter().map(|t| t.pinned).collect();
    assert_eq!(pinned, [true, true, false]);
    // Restored tabs get new ids; find the pinned "b" by its address.
    let b = tabs[0].id;
    handle.set_pinned(b, false).await.unwrap();
    assert_eq!(urls(&handle).await, ["c.example", "b.example", "a.example"]);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_closed_pinned_tab_comes_back_pinned() {
    let dir = TempDir::new();
    let (handle, _, _) = start(&dir).await;
    let [_, b, c] = three(&handle).await;
    handle.set_pinned(b, true).await.unwrap();
    handle.close_tab(b).await.unwrap();
    handle.reopen_closed_tab().await.unwrap().unwrap();
    let tabs = handle.tabs().await.unwrap();
    assert_eq!(tabs[0].url.host_str(), Some("b.example"));
    assert!(tabs[0].pinned);
    assert!(tabs.iter().any(|t| t.id == c && !t.pinned));
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn mute_sends_the_command_and_audible_follows_the_engine() {
    let dir = TempDir::new();
    let (handle, log, slot) = start(&dir).await;
    let [a, b, _] = three(&handle).await;
    let tab = |tabs: Vec<app_core::TabInfo>, id| tabs.into_iter().find(|t| t.id == id).unwrap();

    handle.set_muted(b, true).await.unwrap();
    assert!(log.lock().unwrap().contains(&EngineCommand::SetMuted {
        view: b.view(),
        muted: true
    }));
    assert!(tab(handle.tabs().await.unwrap(), b).muted);
    assert!(!tab(handle.tabs().await.unwrap(), a).muted);

    let sink = slot.lock().unwrap().clone().unwrap();
    sink.emit(EngineEvent::AudioStateChanged {
        view: b.view(),
        playing: true,
    });
    // A request is answered after the earlier events were applied.
    let info = tab(handle.tabs().await.unwrap(), b);
    assert!(info.audible && info.muted);
    sink.emit(EngineEvent::AudioStateChanged {
        view: b.view(),
        playing: false,
    });
    assert!(!tab(handle.tabs().await.unwrap(), b).audible);

    handle.set_muted(b, false).await.unwrap();
    assert!(!tab(handle.tabs().await.unwrap(), b).muted);
    assert!(handle.set_muted(TabId(999), true).await.is_err());
    handle.shutdown().await.unwrap();
}
