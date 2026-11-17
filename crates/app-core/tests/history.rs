//! The history list, one-page delete and range clearing through the real
//! actor with a mock engine and a fixed clock.

mod common;

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_core::{Browser, BrowserHandle, HistoryRange, TabId, Url};
use common::{TempDir, factory, offline};
use engine_api::EngineEvent;

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;
/// 2024-01-02 12:00 UTC.
const NOON: i64 = 1_704_196_800_000;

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

/// A finished load of `url` at clock time `at`; waits until the visit is stored.
async fn visit(
    handle: &BrowserHandle,
    slot: &common::SinkSlot,
    clock: &AtomicI64,
    tab: TabId,
    url: &str,
    at: i64,
) {
    clock.store(at, Ordering::Relaxed);
    let before = handle.recent_history(1000, 0).await.unwrap().len();
    let sink = slot.lock().unwrap().clone().unwrap();
    sink.emit(EngineEvent::LoadFinished {
        view: tab.view(),
        url: Url::parse(url).unwrap(),
    });
    for _ in 0..300 {
        let now = handle.recent_history(1000, 0).await.unwrap();
        if now.len() > before
            || now
                .iter()
                .any(|e| e.url.as_str() == url && e.last_visit == at)
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("visit of {url} never stored");
}

fn urls(entries: &[app_core::HistoryEntry]) -> Vec<String> {
    entries.iter().map(|e| e.url.to_string()).collect()
}

async fn filled(dir: &TempDir) -> (BrowserHandle, common::SinkSlot, Arc<AtomicI64>, TabId) {
    let clock = Arc::new(AtomicI64::new(NOON));
    let (handle, slot) = start(dir, &clock).await;
    let tab = handle
        .open_tab("https://start.example/", true)
        .await
        .unwrap();
    // Oldest first: two days ago, yesterday, this morning, 30 minutes ago.
    for (url, at) in [
        ("https://a.example/", NOON - 2 * DAY),
        ("https://b.example/", NOON - DAY),
        ("https://c.example/", NOON - 5 * HOUR),
        ("https://d.example/", NOON - HOUR / 2),
    ] {
        visit(&handle, &slot, &clock, tab, url, at).await;
    }
    clock.store(NOON, Ordering::Relaxed);
    (handle, slot, clock, tab)
}

#[tokio::test]
async fn recent_history_is_newest_first_and_pages_by_offset() {
    let dir = TempDir::new();
    let (handle, _slot, _clock, _tab) = filled(&dir).await;
    let all = handle.recent_history(100, 0).await.unwrap();
    let listed: Vec<String> = urls(&all)
        .into_iter()
        .filter(|u| !u.contains("start.example"))
        .collect();
    assert_eq!(
        listed,
        [
            "https://d.example/",
            "https://c.example/",
            "https://b.example/",
            "https://a.example/"
        ]
    );
    let total = all.len();
    let first = handle.recent_history(2, 0).await.unwrap();
    let second = handle.recent_history(2, 2).await.unwrap();
    assert_eq!(first.len(), 2);
    assert_eq!(urls(&first), urls(&all)[..2]);
    assert_eq!(urls(&second), urls(&all)[2..total.min(4)]);
    assert!(handle.recent_history(10, total).await.unwrap().is_empty());
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn delete_history_url_removes_only_that_page() {
    let dir = TempDir::new();
    let (handle, _slot, _clock, _tab) = filled(&dir).await;
    let target = Url::parse("https://c.example/").unwrap();
    handle.delete_history_url(&target).await.unwrap();
    let listed = urls(&handle.recent_history(100, 0).await.unwrap());
    assert!(!listed.contains(&"https://c.example/".to_owned()));
    assert!(listed.contains(&"https://d.example/".to_owned()));
    assert!(listed.contains(&"https://b.example/".to_owned()));
    // An unknown address is fine.
    handle
        .delete_history_url(&Url::parse("https://nothing.example/").unwrap())
        .await
        .unwrap();
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn clear_history_ranges_use_the_fixed_clock() {
    // Last hour: only d (30 minutes ago) goes.
    let dir = TempDir::new();
    let (handle, _slot, _clock, _tab) = filled(&dir).await;
    handle
        .clear_history(HistoryRange::LastHour, 0)
        .await
        .unwrap();
    let listed = urls(&handle.recent_history(100, 0).await.unwrap());
    assert!(!listed.contains(&"https://d.example/".to_owned()));
    assert!(listed.contains(&"https://c.example/".to_owned()));
    handle.shutdown().await.unwrap();

    // Today (UTC): c and d go (this morning and 30 minutes ago), b and a stay.
    let dir = TempDir::new();
    let (handle, _slot, _clock, _tab) = filled(&dir).await;
    handle.clear_history(HistoryRange::Today, 0).await.unwrap();
    let listed = urls(&handle.recent_history(100, 0).await.unwrap());
    assert!(!listed.contains(&"https://c.example/".to_owned()));
    assert!(!listed.contains(&"https://d.example/".to_owned()));
    assert!(listed.contains(&"https://b.example/".to_owned()));
    assert!(listed.contains(&"https://a.example/".to_owned()));
    handle.shutdown().await.unwrap();

    // All time.
    let dir = TempDir::new();
    let (handle, _slot, _clock, _tab) = filled(&dir).await;
    handle.clear_history(HistoryRange::All, 0).await.unwrap();
    assert!(handle.recent_history(100, 0).await.unwrap().is_empty());
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn private_and_protected_windows_leave_nothing_in_the_list() {
    let dir = TempDir::new();
    let clock = Arc::new(AtomicI64::new(NOON));
    let (handle, slot) = start(&dir, &clock).await;
    let sink = slot.lock().unwrap().clone().unwrap();
    let private = handle.new_window(true).await.unwrap();
    let secret = handle
        .open_tab_in(private, "https://secret.example/", true)
        .await
        .unwrap();
    let protected = handle
        .new_protected_window(Url::parse("https://room.example/").unwrap())
        .await
        .unwrap();
    let room = handle
        .tabs()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.window == protected)
        .unwrap()
        .id;
    for (tab, url) in [
        (secret, "https://secret.example/"),
        (room, "https://room.example/"),
    ] {
        sink.emit(EngineEvent::LoadFinished {
            view: tab.view(),
            url: Url::parse(url).unwrap(),
        });
    }
    // A normal tab afterwards proves the events above were handled.
    let normal = handle
        .open_tab("https://normal.example/", true)
        .await
        .unwrap();
    visit(
        &handle,
        &slot,
        &clock,
        normal,
        "https://normal.example/",
        NOON,
    )
    .await;
    let listed = urls(&handle.recent_history(100, 0).await.unwrap());
    assert_eq!(listed, ["https://normal.example/"]);
    handle.shutdown().await.unwrap();
}
