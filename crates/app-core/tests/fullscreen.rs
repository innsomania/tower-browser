//! Full screen of a page through the real actor with a mock engine: the
//! engine reports it, the tab state carries it, and leaving the tab ends it.

mod common;

use std::sync::{Arc, Mutex};

use app_core::{Browser, BrowserHandle, TabId};
use common::{Log, SinkSlot, TempDir, factory, offline};
use engine_api::{EngineCommand, EngineEvent};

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

fn emit(slot: &SinkSlot, event: EngineEvent) {
    slot.lock().unwrap().clone().unwrap().emit(event);
}

async fn is_fullscreen(handle: &BrowserHandle, id: TabId) -> bool {
    handle
        .tabs()
        .await
        .unwrap()
        .iter()
        .find(|t| t.id == id)
        .is_some_and(|t| t.fullscreen)
}

fn exits(log: &Log, id: TabId) -> usize {
    log.lock()
        .unwrap()
        .iter()
        .filter(|c| **c == EngineCommand::ExitFullscreen { view: id.view() })
        .count()
}

#[tokio::test]
async fn fullscreen_changed_reaches_the_tab_state() {
    let dir = TempDir::new();
    let (handle, log, slot) = start(&dir).await;
    let a = handle.open_tab("https://example.com", true).await.unwrap();
    assert!(!is_fullscreen(&handle, a).await);

    emit(
        &slot,
        EngineEvent::FullscreenChanged {
            view: a.view(),
            fullscreen: true,
        },
    );
    assert!(is_fullscreen(&handle, a).await);

    emit(
        &slot,
        EngineEvent::FullscreenChanged {
            view: a.view(),
            fullscreen: false,
        },
    );
    assert!(!is_fullscreen(&handle, a).await);
    // The page left by itself: the engine is not asked again.
    assert_eq!(exits(&log, a), 0);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn closing_the_fullscreen_tab_ends_it() {
    let dir = TempDir::new();
    let (handle, log, slot) = start(&dir).await;
    let a = handle.open_tab("https://example.com", true).await.unwrap();
    let b = handle
        .open_tab("https://rust-lang.org", true)
        .await
        .unwrap();
    emit(
        &slot,
        EngineEvent::FullscreenChanged {
            view: b.view(),
            fullscreen: true,
        },
    );
    assert!(is_fullscreen(&handle, b).await);

    handle.close_tab(b).await.unwrap();
    let tabs = handle.tabs().await.unwrap();
    assert!(tabs.iter().all(|t| !t.fullscreen));
    // The view is closed: it is not told to leave full screen.
    assert_eq!(exits(&log, b), 0);
    // The other tab is untouched, and a late engine report does not bring it back.
    emit(
        &slot,
        EngineEvent::FullscreenChanged {
            view: b.view(),
            fullscreen: false,
        },
    );
    assert!(!is_fullscreen(&handle, a).await);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn switching_away_from_the_fullscreen_tab_exits_it() {
    let dir = TempDir::new();
    let (handle, log, slot) = start(&dir).await;
    let a = handle.open_tab("https://example.com", true).await.unwrap();
    let b = handle
        .open_tab("https://rust-lang.org", false)
        .await
        .unwrap();
    emit(
        &slot,
        EngineEvent::FullscreenChanged {
            view: a.view(),
            fullscreen: true,
        },
    );
    assert!(is_fullscreen(&handle, a).await);

    handle.activate(b).await.unwrap();
    assert!(!is_fullscreen(&handle, a).await);
    assert_eq!(exits(&log, a), 1);
    assert_eq!(exits(&log, b), 0);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_ui_can_ask_the_page_to_leave_fullscreen() {
    let dir = TempDir::new();
    let (handle, log, slot) = start(&dir).await;
    let a = handle.open_tab("https://example.com", true).await.unwrap();
    // Not in full screen: nothing is sent.
    handle.exit_fullscreen(a).await.unwrap();
    assert_eq!(exits(&log, a), 0);

    emit(
        &slot,
        EngineEvent::FullscreenChanged {
            view: a.view(),
            fullscreen: true,
        },
    );
    assert!(is_fullscreen(&handle, a).await);
    handle.exit_fullscreen(a).await.unwrap();
    assert!(!is_fullscreen(&handle, a).await);
    assert_eq!(exits(&log, a), 1);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_private_window_behaves_the_same() {
    let dir = TempDir::new();
    let (handle, log, slot) = start(&dir).await;
    let window = handle.new_window(true).await.unwrap();
    let a = handle
        .open_tab_in(window, "https://example.com", true)
        .await
        .unwrap();
    let b = handle
        .open_tab_in(window, "https://rust-lang.org", false)
        .await
        .unwrap();
    emit(
        &slot,
        EngineEvent::FullscreenChanged {
            view: a.view(),
            fullscreen: true,
        },
    );
    let tabs = handle.tabs().await.unwrap();
    let tab = tabs.iter().find(|t| t.id == a).unwrap();
    assert!(tab.private && tab.fullscreen);

    // Switching tabs ends it.
    handle.activate(b).await.unwrap();
    assert!(!is_fullscreen(&handle, a).await);
    assert_eq!(exits(&log, a), 1);

    // Closing the full-screen tab ends it too.
    handle.activate(a).await.unwrap();
    emit(
        &slot,
        EngineEvent::FullscreenChanged {
            view: a.view(),
            fullscreen: true,
        },
    );
    assert!(is_fullscreen(&handle, a).await);
    handle.close_tab(a).await.unwrap();
    assert!(handle.tabs().await.unwrap().iter().all(|t| !t.fullscreen));
    assert_eq!(exits(&log, a), 1);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn closing_the_window_ends_it() {
    let dir = TempDir::new();
    let (handle, log, slot) = start(&dir).await;
    let _first = handle.open_tab("https://example.com", true).await.unwrap();
    let window = handle.new_window(false).await.unwrap();
    let a = handle
        .open_tab_in(window, "https://rust-lang.org", true)
        .await
        .unwrap();
    emit(
        &slot,
        EngineEvent::FullscreenChanged {
            view: a.view(),
            fullscreen: true,
        },
    );
    assert!(is_fullscreen(&handle, a).await);
    handle.close_window(window).await.unwrap();
    assert!(handle.tabs().await.unwrap().iter().all(|t| !t.fullscreen));
    assert_eq!(exits(&log, a), 0);
    handle.shutdown().await.unwrap();
}
