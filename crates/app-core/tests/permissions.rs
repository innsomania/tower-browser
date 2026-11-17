//! Site permission requests through the real actor with a mock engine: the
//! prompt on the tab, the answer and what is remembered (profile, private
//! memory), and when a waiting request ends.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_core::{Browser, BrowserHandle, PermissionKind, TabId, TabInfo, Url};
use common::{Log, SinkSlot, TempDir, factory, offline};
use engine_api::{EngineCommand, EngineEvent};

const SITE: &str = "https://meet.example/room";
const ORIGIN: &str = "https://meet.example";

async fn start(dir: &TempDir) -> (BrowserHandle, Log, SinkSlot) {
    let log: Log = Arc::new(Mutex::new(Vec::new()));
    let slot: SinkSlot = Arc::new(Mutex::new(None));
    let (handle, _) = Browser::start(
        offline(dir.path().to_path_buf()),
        factory(Arc::clone(&log), Arc::clone(&slot)),
    )
    .await
    .unwrap();
    (handle, log, slot)
}

fn request(slot: &SinkSlot, tab: TabId, id: u64, origin: &str, kinds: &[PermissionKind]) {
    slot.lock()
        .unwrap()
        .clone()
        .unwrap()
        .emit(EngineEvent::PermissionRequested {
            view: tab.view(),
            request_id: id,
            origin: origin.into(),
            kinds: kinds.to_vec(),
        });
}

async fn tab(handle: &BrowserHandle, id: TabId) -> TabInfo {
    handle
        .tabs()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.id == id)
        .expect("tab exists")
}

async fn settle(handle: &BrowserHandle) {
    tokio::time::sleep(Duration::from_millis(60)).await;
    handle.tabs().await.unwrap();
}

/// Waits until the tab's prompt satisfies `f` (the event arrives asynchronously).
async fn until(handle: &BrowserHandle, id: TabId, f: impl Fn(&TabInfo) -> bool) -> TabInfo {
    for _ in 0..100 {
        let t = tab(handle, id).await;
        if f(&t) {
            return t;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tab(handle, id).await
}

fn answers(log: &Log) -> Vec<(u64, bool)> {
    log.lock()
        .unwrap()
        .iter()
        .filter_map(|c| match c {
            EngineCommand::ResolvePermission { request_id, allow } => Some((*request_id, *allow)),
            _ => None,
        })
        .collect()
}

async fn open(handle: &BrowserHandle) -> TabId {
    let id = handle.open_tab(SITE, true).await.unwrap();
    settle(handle).await;
    id
}

async fn first_tab_of(handle: &BrowserHandle, window: app_core::WindowId) -> TabId {
    let id = handle
        .tabs()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.window == window)
        .unwrap()
        .id;
    handle.navigate(id, SITE).await.unwrap();
    settle(handle).await;
    id
}

use PermissionKind::{Camera, Location, Microphone, Notifications};

#[tokio::test]
async fn a_request_shows_a_prompt_and_the_answer_reaches_the_engine() {
    let dir = TempDir::new();
    let (handle, log, slot) = start(&dir).await;
    let a = open(&handle).await;
    assert_eq!(tab(&handle, a).await.permission_prompt, None);

    request(&slot, a, 1, ORIGIN, &[Camera, Microphone]);
    let t = until(&handle, a, |t| t.permission_prompt.is_some()).await;
    let p = t.permission_prompt.unwrap();
    assert_eq!(
        (p.request_id, p.origin.as_str(), p.kinds),
        (1, ORIGIN, vec![Camera, Microphone])
    );
    assert!(
        answers(&log).is_empty(),
        "nothing is answered before the user does"
    );

    handle.answer_permission(a, true, false).await.unwrap();
    assert_eq!(tab(&handle, a).await.permission_prompt, None);
    assert_eq!(answers(&log), [(1, true)]);
    // Not remembered: the next request asks again.
    assert!(handle.site_permissions().await.unwrap().is_empty());
    request(&slot, a, 2, ORIGIN, &[Camera, Microphone]);
    until(&handle, a, |t| t.permission_prompt.is_some()).await;
    handle.answer_permission(a, false, false).await.unwrap();
    assert_eq!(answers(&log), [(1, true), (2, false)]);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_remembered_allow_answers_the_next_request_without_a_prompt() {
    let dir = TempDir::new();
    let (handle, log, slot) = start(&dir).await;
    let a = open(&handle).await;
    request(&slot, a, 1, ORIGIN, &[Location]);
    until(&handle, a, |t| t.permission_prompt.is_some()).await;
    handle.answer_permission(a, true, true).await.unwrap();

    let stored = handle.site_permissions().await.unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(
        (stored[0].origin.as_str(), stored[0].kind, stored[0].allow),
        (ORIGIN, Location, true)
    );

    request(&slot, a, 2, ORIGIN, &[Location]);
    settle(&handle).await;
    assert_eq!(tab(&handle, a).await.permission_prompt, None);
    assert_eq!(answers(&log), [(1, true), (2, true)]);

    // Another origin still asks.
    request(&slot, a, 3, "https://other.example", &[Location]);
    until(&handle, a, |t| t.permission_prompt.is_some()).await;
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_remembered_block_denies_without_a_prompt_and_blocks_win_over_allows() {
    let dir = TempDir::new();
    let (handle, log, slot) = start(&dir).await;
    let a = open(&handle).await;
    request(&slot, a, 1, ORIGIN, &[Notifications]);
    until(&handle, a, |t| t.permission_prompt.is_some()).await;
    handle.answer_permission(a, false, true).await.unwrap();
    request(&slot, a, 2, ORIGIN, &[Notifications]);
    settle(&handle).await;
    assert_eq!(tab(&handle, a).await.permission_prompt, None);
    assert_eq!(answers(&log), [(1, false), (2, false)]);

    // Camera allowed, notifications blocked: a request for both is denied.
    request(&slot, a, 3, ORIGIN, &[Camera]);
    until(&handle, a, |t| t.permission_prompt.is_some()).await;
    handle.answer_permission(a, true, true).await.unwrap();
    request(&slot, a, 4, ORIGIN, &[Camera, Notifications]);
    settle(&handle).await;
    assert_eq!(tab(&handle, a).await.permission_prompt, None);
    assert_eq!(answers(&log).last(), Some(&(4, false)));
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_request_with_one_unknown_kind_still_asks() {
    let dir = TempDir::new();
    let (handle, log, slot) = start(&dir).await;
    let a = open(&handle).await;
    request(&slot, a, 1, ORIGIN, &[Camera]);
    until(&handle, a, |t| t.permission_prompt.is_some()).await;
    handle.answer_permission(a, true, true).await.unwrap();

    request(&slot, a, 2, ORIGIN, &[Camera, Microphone]);
    let t = until(&handle, a, |t| t.permission_prompt.is_some()).await;
    assert_eq!(t.permission_prompt.unwrap().request_id, 2);
    assert_eq!(answers(&log), [(1, true)]);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn reset_makes_a_site_ask_again() {
    let dir = TempDir::new();
    let (handle, _, slot) = start(&dir).await;
    let a = open(&handle).await;
    for (id, kind) in [(1, Camera), (2, Microphone)] {
        request(&slot, a, id, ORIGIN, &[kind]);
        until(&handle, a, |t| t.permission_prompt.is_some()).await;
        handle.answer_permission(a, true, true).await.unwrap();
    }
    assert_eq!(handle.site_permissions().await.unwrap().len(), 2);
    handle.reset_site_permission(ORIGIN, Camera).await.unwrap();
    assert_eq!(handle.site_permissions().await.unwrap().len(), 1);
    handle.reset_site_permissions(ORIGIN).await.unwrap();
    assert!(handle.site_permissions().await.unwrap().is_empty());
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_second_request_on_the_tab_waits_for_the_first() {
    let dir = TempDir::new();
    let (handle, log, slot) = start(&dir).await;
    let a = open(&handle).await;
    request(&slot, a, 1, ORIGIN, &[Camera]);
    request(&slot, a, 2, ORIGIN, &[Location]);
    let t = until(&handle, a, |t| t.permission_prompt.is_some()).await;
    settle(&handle).await;
    assert_eq!(t.permission_prompt.unwrap().request_id, 1);
    assert!(answers(&log).is_empty());

    handle.answer_permission(a, true, false).await.unwrap();
    let t = tab(&handle, a).await;
    assert_eq!(t.permission_prompt.map(|p| p.request_id), Some(2));
    assert_eq!(answers(&log), [(1, true)]);
    handle.answer_permission(a, false, false).await.unwrap();
    assert_eq!(tab(&handle, a).await.permission_prompt, None);
    assert_eq!(answers(&log), [(1, true), (2, false)]);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_remembered_answer_settles_the_waiting_requests_of_the_same_kind() {
    let dir = TempDir::new();
    let (handle, log, slot) = start(&dir).await;
    let a = open(&handle).await;
    request(&slot, a, 1, ORIGIN, &[Camera]);
    request(&slot, a, 2, ORIGIN, &[Camera]);
    until(&handle, a, |t| t.permission_prompt.is_some()).await;
    settle(&handle).await;
    handle.answer_permission(a, true, true).await.unwrap();
    assert_eq!(tab(&handle, a).await.permission_prompt, None);
    assert_eq!(answers(&log), [(1, true), (2, true)]);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn private_windows_remember_in_memory_only_and_do_not_read_the_profile() {
    let dir = TempDir::new();
    let (handle, log, slot) = start(&dir).await;
    // The normal profile allows the camera for the site.
    let normal = open(&handle).await;
    request(&slot, normal, 1, ORIGIN, &[Camera]);
    until(&handle, normal, |t| t.permission_prompt.is_some()).await;
    handle.answer_permission(normal, true, true).await.unwrap();
    let on_disk = handle.site_permissions().await.unwrap();

    let window = handle.new_window(true).await.unwrap();
    let p = first_tab_of(&handle, window).await;
    // The profile's "allow" is not used: it asks.
    request(&slot, p, 2, ORIGIN, &[Camera]);
    until(&handle, p, |t| t.permission_prompt.is_some()).await;
    assert_eq!(answers(&log), [(1, true)]);
    handle.answer_permission(p, true, true).await.unwrap();
    // Kept in memory: the next request is answered, nothing reaches the disk.
    request(&slot, p, 3, ORIGIN, &[Camera]);
    settle(&handle).await;
    assert_eq!(tab(&handle, p).await.permission_prompt, None);
    assert_eq!(answers(&log), [(1, true), (2, true), (3, true)]);
    assert_eq!(handle.site_permissions().await.unwrap(), on_disk);

    // A private block does not touch the profile either.
    request(&slot, p, 4, ORIGIN, &[Location]);
    until(&handle, p, |t| t.permission_prompt.is_some()).await;
    handle.answer_permission(p, false, true).await.unwrap();
    assert_eq!(handle.site_permissions().await.unwrap(), on_disk);

    // Gone with the window: a new private window asks again.
    handle.close_window(window).await.unwrap();
    let window = handle.new_window(true).await.unwrap();
    let p = first_tab_of(&handle, window).await;
    request(&slot, p, 5, ORIGIN, &[Camera]);
    until(&handle, p, |t| t.permission_prompt.is_some()).await;
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_protected_window_denies_at_once_and_never_asks() {
    let dir = TempDir::new();
    let (handle, log, slot) = start(&dir).await;
    let window = handle
        .new_protected_window(Url::parse(SITE).unwrap())
        .await
        .unwrap();
    let p = first_tab_of(&handle, window).await;
    request(&slot, p, 1, ORIGIN, &[Camera, Microphone]);
    settle(&handle).await;
    assert_eq!(tab(&handle, p).await.permission_prompt, None);
    assert_eq!(answers(&log), [(1, false)]);
    assert!(handle.site_permissions().await.unwrap().is_empty());
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_prompt_ends_denied_on_another_origin_but_not_for_other_tabs() {
    let dir = TempDir::new();
    let (handle, log, slot) = start(&dir).await;
    let a = open(&handle).await;
    let b = open(&handle).await;
    request(&slot, a, 1, ORIGIN, &[Camera]);
    request(&slot, b, 2, ORIGIN, &[Camera]);
    until(&handle, a, |t| t.permission_prompt.is_some()).await;
    until(&handle, b, |t| t.permission_prompt.is_some()).await;

    handle.navigate(a, "https://other.example/").await.unwrap();
    assert_eq!(tab(&handle, a).await.permission_prompt, None);
    assert_eq!(answers(&log), [(1, false)]);
    assert!(tab(&handle, b).await.permission_prompt.is_some());
    // Answering a tab without a prompt does nothing.
    handle.answer_permission(a, true, true).await.unwrap();
    assert_eq!(answers(&log), [(1, false)]);
    assert!(handle.site_permissions().await.unwrap().is_empty());
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn closing_the_tab_or_the_window_denies_the_waiting_request() {
    let dir = TempDir::new();
    let (handle, log, slot) = start(&dir).await;
    let a = open(&handle).await;
    request(&slot, a, 1, ORIGIN, &[Camera]);
    until(&handle, a, |t| t.permission_prompt.is_some()).await;
    handle.close_tab(a).await.unwrap();
    assert_eq!(answers(&log), [(1, false)]);

    let window = handle.new_window(false).await.unwrap();
    let c = first_tab_of(&handle, window).await;
    request(&slot, c, 2, ORIGIN, &[Location]);
    until(&handle, c, |t| t.permission_prompt.is_some()).await;
    handle.close_window(window).await.unwrap();
    assert_eq!(answers(&log), [(1, false), (2, false)]);
    handle.shutdown().await.unwrap();
}
