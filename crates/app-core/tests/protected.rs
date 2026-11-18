//! The protected room through the real actor with a mock engine: a private
//! window plus engine limits, opened only from a link's context menu.

mod common;

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_core::{Browser, BrowserHandle, Url, WindowInfo};
use common::{TempDir, factory, offline};
use engine_api::{EngineCommand, EngineEvent};

async fn start(dir: &TempDir) -> (BrowserHandle, common::Log, common::SinkSlot) {
    let log = Arc::new(Mutex::new(Vec::new()));
    let slot: common::SinkSlot = Arc::new(Mutex::new(None));
    let (handle, _) = Browser::start(
        offline(dir.path().to_path_buf()),
        factory(Arc::clone(&log), Arc::clone(&slot)),
    )
    .await
    .unwrap();
    (handle, log, slot)
}

/// Every file and folder under `dir`, relative, for comparing before and after.
fn tree(dir: &Path) -> BTreeSet<String> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeSet<String>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            out.insert(path.strip_prefix(base).unwrap().display().to_string());
            if path.is_dir() {
                walk(base, &path, out);
            }
        }
    }
    let mut out = BTreeSet::new();
    walk(dir, dir, &mut out);
    out
}

/// The engine event is handled on the actor's own schedule: wait for it.
async fn protected_window(handle: &BrowserHandle) -> WindowInfo {
    for _ in 0..200 {
        if let Some(w) = handle
            .windows()
            .await
            .unwrap()
            .into_iter()
            .find(|w| w.protected)
        {
            return w;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no protected window opened");
}

async fn open_protected(
    handle: &BrowserHandle,
    slot: &common::SinkSlot,
    url: &str,
) -> (WindowInfo, app_core::TabInfo) {
    let sink = slot.lock().unwrap().clone().unwrap();
    let opener = handle.tabs().await.unwrap()[0].id.view();
    sink.emit(EngineEvent::ProtectedViewRequested {
        opener,
        url: Url::parse(url).unwrap(),
    });
    let window = protected_window(handle).await;
    let tab = handle
        .tabs()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.window == window.id)
        .unwrap();
    (window, tab)
}

#[tokio::test]
async fn the_event_opens_a_protected_window_on_the_given_url() {
    let dir = TempDir::new();
    let (handle, log, slot) = start(&dir).await;
    let (window, tab) = open_protected(&handle, &slot, "https://risky.example/page").await;
    assert!(window.private && window.protected);
    assert_eq!(window.tabs, 1);
    assert_eq!(tab.url.as_str(), "https://risky.example/page");
    assert!(tab.private && tab.protected);
    assert!(log.lock().unwrap().contains(&EngineCommand::OpenWindow {
        window: window.id,
        private: true,
        protected: true
    }));
    // The normal window is untouched.
    let normal: Vec<_> = handle
        .windows()
        .await
        .unwrap()
        .into_iter()
        .filter(|w| !w.private)
        .collect();
    assert_eq!(normal.len(), 1);
    assert!(!normal[0].protected);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn only_web_addresses_open_a_protected_window() {
    let dir = TempDir::new();
    let (handle, _, slot) = start(&dir).await;
    let sink = slot.lock().unwrap().clone().unwrap();
    let opener = handle.tabs().await.unwrap()[0].id.view();
    sink.emit(EngineEvent::ProtectedViewRequested {
        opener,
        url: Url::parse("file:///etc/passwd").unwrap(),
    });
    let refused = handle
        .new_protected_window(Url::parse("ftp://x.example/").unwrap())
        .await;
    assert!(matches!(refused, Err(app_core::AppError::NotWebAddress(_))));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(handle.windows().await.unwrap().iter().all(|w| !w.protected));
    let ok = handle
        .new_protected_window(Url::parse("https://ok.example/").unwrap())
        .await
        .unwrap();
    assert!(
        handle
            .windows()
            .await
            .unwrap()
            .iter()
            .any(|w| w.id == ok && w.protected)
    );
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_protected_window_is_never_saved_recorded_or_downloaded_from() {
    let dir = TempDir::new();
    let (handle, log, slot) = start(&dir).await;
    let (window, tab) = open_protected(&handle, &slot, "https://secret.example/page").await;
    let sink = slot.lock().unwrap().clone().unwrap();
    let url = tab.url.clone();
    sink.emit(EngineEvent::LoadStarted {
        view: tab.id.view(),
        url: url.clone(),
    });
    sink.emit(EngineEvent::TitleChanged {
        view: tab.id.view(),
        title: "T".into(),
    });
    sink.emit(EngineEvent::LoadFinished {
        view: tab.id.view(),
        url,
    });
    sink.emit(EngineEvent::DownloadRequested {
        id: engine_api::DownloadId(9),
        view: Some(tab.id.view()),
        url: Url::parse("https://secret.example/file.zip").unwrap(),
        suggested_name: "file.zip".into(),
        mime: None,
        total_bytes: None,
    });
    assert!(handle.downloads(10).await.unwrap().is_empty());
    assert!(
        log.lock()
            .unwrap()
            .contains(&EngineCommand::CancelDownload {
                id: engine_api::DownloadId(9)
            })
    );
    assert!(
        handle
            .search_history("secret", 10)
            .await
            .unwrap()
            .is_empty(),
        "no history entry from the protected window"
    );
    // Closing a tab there keeps no closed-tab record, and nothing reopens.
    let second = handle
        .open_tab_in(window.id, "https://two.example/", true)
        .await
        .unwrap();
    handle.close_tab(second).await.unwrap();
    assert!(
        handle
            .reopen_closed_tab_in(window.id)
            .await
            .unwrap()
            .is_none()
    );
    // The new tab page asks too: a protected window lists no closed tabs.
    assert!(handle.closed_tabs(window.id, 4).await.unwrap().is_empty());
    handle.shutdown().await.unwrap();

    // The saved session knows nothing of it.
    let (handle, _, _) = start(&dir).await;
    let tabs = handle.tabs().await.unwrap();
    assert!(tabs.iter().all(|t| !t.private && !t.protected));
    assert!(tabs.iter().all(|t| !t.url.as_str().contains("secret")));
    assert_eq!(handle.windows().await.unwrap().len(), 1);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn closing_a_protected_window_leaves_nothing_in_the_profile_dir() {
    let dir = TempDir::new();
    let (handle, _, slot) = start(&dir).await;
    let before = tree(dir.path());
    let (window, tab) = open_protected(&handle, &slot, "https://secret.example/").await;
    let sink = slot.lock().unwrap().clone().unwrap();
    sink.emit(EngineEvent::LoadFinished {
        view: tab.id.view(),
        url: tab.url.clone(),
    });
    handle.close_window(window.id).await.unwrap();
    assert_eq!(tree(dir.path()), before);
    assert!(handle.windows().await.unwrap().iter().all(|w| !w.protected));
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn private_windows_stay_as_they_were() {
    let dir = TempDir::new();
    let (handle, log, _) = start(&dir).await;
    let private = handle.new_window(true).await.unwrap();
    assert!(log.lock().unwrap().contains(&EngineCommand::OpenWindow {
        window: private,
        private: true,
        protected: false
    }));
    let info = handle
        .windows()
        .await
        .unwrap()
        .into_iter()
        .find(|w| w.id == private)
        .unwrap();
    assert!(info.private && !info.protected);
    handle.shutdown().await.unwrap();
}
