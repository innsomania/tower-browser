//! Several windows and the private window through the real actor with a mock engine.

mod common;

use std::sync::{Arc, Mutex};

use app_core::{AppError, Browser, BrowserHandle, Lifecycle, WindowId};
use common::{TempDir, factory, offline};
use engine_api::{EngineCommand, EngineEvent};

async fn start(
    dir: &TempDir,
) -> (
    BrowserHandle,
    common::Log,
    common::SinkSlot,
    app_core::StartReport,
) {
    let log = Arc::new(Mutex::new(Vec::new()));
    let slot: common::SinkSlot = Arc::new(Mutex::new(None));
    let (handle, report) = Browser::start(
        offline(dir.path().to_path_buf()),
        factory(Arc::clone(&log), Arc::clone(&slot)),
    )
    .await
    .unwrap();
    (handle, log, slot, report)
}

fn urls_of(tabs: &[app_core::TabInfo], window: WindowId) -> Vec<String> {
    tabs.iter()
        .filter(|t| t.window == window)
        .map(|t| t.url.as_str().to_owned())
        .collect()
}

#[tokio::test]
async fn two_windows_are_saved_and_restored_with_their_own_tabs() {
    let dir = TempDir::new();
    let (handle, _, _, _) = start(&dir).await;
    let first = handle.windows().await.unwrap()[0].id;
    handle
        .open_tab_in(first, "https://a.example/", true)
        .await
        .unwrap();
    let second = handle.new_window(false).await.unwrap();
    assert_ne!(first, second);
    let b1 = handle
        .open_tab_in(second, "https://b.example/", true)
        .await
        .unwrap();
    let b2 = handle
        .open_tab_in(second, "https://c.example/", true)
        .await
        .unwrap();
    handle.set_pinned(b1, true).await.unwrap();
    handle.activate(b1).await.unwrap();
    let before = handle.tabs().await.unwrap();
    // Tab ids are unique across windows.
    let mut ids: Vec<_> = before.iter().map(|t| t.id).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), before.len());
    assert!(
        before
            .iter()
            .filter(|t| t.id == b2)
            .all(|t| t.window == second)
    );
    handle.shutdown().await.unwrap();

    let (handle, log, _, report) = start(&dir).await;
    assert_eq!(report.restored_tabs, 5);
    let windows = handle.windows().await.unwrap();
    assert_eq!(windows.len(), 2);
    assert!(windows.iter().all(|w| !w.private));
    let after = handle.tabs().await.unwrap();
    let (w1, w2) = (windows[0].id, windows[1].id);
    assert_eq!(
        urls_of(&after, w1),
        ["about:blank", "https://a.example/"],
        "the first window keeps its own tabs"
    );
    assert_eq!(
        urls_of(&after, w2),
        ["https://b.example/", "about:blank", "https://c.example/"],
        "the second window keeps its own tabs"
    );
    // Pinned flag and active tab of each window survive; each window has exactly one active tab.
    for w in [w1, w2] {
        let actives = after
            .iter()
            .filter(|t| t.window == w && t.lifecycle == Lifecycle::Active)
            .count();
        assert_eq!(actives, 1, "window {w:?}");
    }
    assert!(after.iter().filter(|t| t.window == w2).any(|t| t.pinned));
    // Only the active tab of each window got a view, in its own window.
    let creates: Vec<_> = log
        .lock()
        .unwrap()
        .iter()
        .filter_map(|c| match c {
            EngineCommand::CreateView { window, .. } => Some(*window),
            _ => None,
        })
        .collect();
    assert_eq!(creates.len(), 2);
    assert!(creates.contains(&w1) && creates.contains(&w2));
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn closing_a_window_closes_only_its_tabs() {
    let dir = TempDir::new();
    let (handle, log, _, _) = start(&dir).await;
    let first = handle.windows().await.unwrap()[0].id;
    handle
        .open_tab_in(first, "https://a.example/", true)
        .await
        .unwrap();
    let second = handle.new_window(false).await.unwrap();
    handle
        .open_tab_in(second, "https://b.example/", true)
        .await
        .unwrap();
    let before = handle.tabs().await.unwrap();
    let doomed: Vec<_> = before.iter().filter(|t| t.window == second).collect();
    assert_eq!(doomed.len(), 2);
    log.lock().unwrap().clear();
    handle.close_window(second).await.unwrap();

    let after = handle.tabs().await.unwrap();
    assert!(after.iter().all(|t| t.window == first));
    assert_eq!(after.len(), before.len() - doomed.len());
    assert_eq!(handle.windows().await.unwrap().len(), 1);
    {
        let log = log.lock().unwrap();
        for t in &doomed {
            assert!(log.contains(&EngineCommand::CloseView { view: t.id.view() }));
        }
        assert!(log.contains(&EngineCommand::CloseWindow { window: second }));
        assert!(
            !log.iter()
                .any(|c| matches!(c, EngineCommand::CloseView { view }
                if after.iter().any(|t| t.id.view() == *view))),
            "the other window's views stay"
        );
    }
    assert!(matches!(
        handle.close_window(second).await,
        Err(AppError::UnknownWindow(_))
    ));
    handle.shutdown().await.unwrap();

    // The closed window is not restored.
    let (handle, _, _, _) = start(&dir).await;
    assert_eq!(handle.windows().await.unwrap().len(), 1);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn the_last_window_closed_keeps_its_tabs_for_the_next_start() {
    let dir = TempDir::new();
    let (handle, _, _, _) = start(&dir).await;
    let first = handle.windows().await.unwrap()[0].id;
    handle
        .open_tab_in(first, "https://keep.example/", true)
        .await
        .unwrap();
    handle.close_window(first).await.unwrap();
    assert!(handle.tabs().await.unwrap().is_empty());
    handle.shutdown().await.unwrap();
    let (handle, _, _, report) = start(&dir).await;
    assert_eq!(report.restored_tabs, 2);
    assert!(
        handle
            .tabs()
            .await
            .unwrap()
            .iter()
            .any(|t| t.url.as_str() == "https://keep.example/")
    );
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn private_window_tabs_never_reach_session_history_or_zoom_store() {
    let dir = TempDir::new();
    let (handle, log, slot, _) = start(&dir).await;
    let normal = handle.windows().await.unwrap()[0].id;
    handle
        .open_tab_in(normal, "https://visible.example/", true)
        .await
        .unwrap();
    let private = handle.new_window(true).await.unwrap();
    assert!(log.lock().unwrap().contains(&EngineCommand::OpenWindow {
        window: private,
        private: true,
        protected: false
    }));
    let secret = handle
        .open_tab_in(private, "https://secret.example/page", true)
        .await
        .unwrap();
    let info = handle
        .tabs()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.id == secret)
        .unwrap();
    assert!(info.private);
    assert_eq!(info.window, private);

    let sink = slot.lock().unwrap().clone().unwrap();
    let secret_url = info.url.clone();
    for (view, url) in [
        (secret.view(), secret_url.clone()),
        (
            handle
                .tabs()
                .await
                .unwrap()
                .iter()
                .find(|t| t.url.as_str() == "https://visible.example/")
                .unwrap()
                .id
                .view(),
            app_core::Url::parse("https://visible.example/").unwrap(),
        ),
    ] {
        sink.emit(EngineEvent::LoadStarted {
            view,
            url: url.clone(),
        });
        sink.emit(EngineEvent::TitleChanged {
            view,
            title: "T".into(),
        });
        sink.emit(EngineEvent::LoadFinished { view, url });
    }
    handle.zoom(secret, app_core::ZoomAction::In).await.unwrap();
    // The private tab's zoom shows, but is not stored.
    let zoomed = handle
        .tabs()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.id == secret)
        .unwrap();
    assert!(zoomed.zoom > 100);
    // A normal tab on the same site is not zoomed.
    let plain = handle
        .open_tab_in(normal, "https://secret.example/", false)
        .await
        .unwrap();
    let plain_zoom = |tabs: &[app_core::TabInfo]| tabs.iter().find(|t| t.id == plain).unwrap().zoom;
    assert_eq!(plain_zoom(&handle.tabs().await.unwrap()), 100);
    handle.close_tab(plain).await.unwrap();

    assert!(
        handle
            .search_history("secret", 10)
            .await
            .unwrap()
            .iter()
            .all(|e| !e.url.path().contains("page")),
        "no history entry from the private window"
    );
    assert!(
        !handle
            .search_history("visible", 10)
            .await
            .unwrap()
            .is_empty(),
        "the normal window still records history"
    );
    handle.shutdown().await.unwrap();

    // Nothing of the private window comes back.
    let (handle, _, _, report) = start(&dir).await;
    assert_eq!(report.restored_tabs, 2);
    let tabs = handle.tabs().await.unwrap();
    assert!(tabs.iter().all(|t| !t.private && t.zoom == 100));
    assert!(tabs.iter().all(|t| !t.url.as_str().contains("secret")));
    assert_eq!(handle.windows().await.unwrap().len(), 1);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn popups_and_reopen_stay_in_their_own_window() {
    let dir = TempDir::new();
    let (handle, _, slot, _) = start(&dir).await;
    let private = handle.new_window(true).await.unwrap();
    let opener = handle
        .open_tab_in(private, "https://p.example/", true)
        .await
        .unwrap();
    let sink = slot.lock().unwrap().clone().unwrap();
    sink.emit(EngineEvent::NewViewRequested {
        opener: opener.view(),
        url: app_core::Url::parse("https://popup.example/").unwrap(),
    });
    sink.emit(EngineEvent::SearchRequested {
        opener: opener.view(),
        text: "rust".into(),
    });
    let tabs = handle.tabs().await.unwrap();
    let popup = tabs
        .iter()
        .find(|t| t.url.as_str() == "https://popup.example/")
        .expect("popup tab");
    assert!(popup.private && popup.window == private);
    assert!(
        tabs.iter()
            .filter(|t| t.url.host_str() == Some("duckduckgo.com"))
            .all(|t| t.private && t.window == private)
    );

    // Closing a private tab and a normal tab: each window reopens its own kind.
    let normal = handle.windows().await.unwrap()[0].id;
    let n = handle
        .open_tab_in(normal, "https://n.example/", true)
        .await
        .unwrap();
    handle.close_tab(n).await.unwrap();
    handle.close_tab(opener).await.unwrap();
    let reopened = handle
        .reopen_closed_tab_in(private)
        .await
        .unwrap()
        .expect("a private tab to reopen");
    let tabs = handle.tabs().await.unwrap();
    let r = tabs.iter().find(|t| t.id == reopened).unwrap();
    assert_eq!(r.url.as_str(), "https://p.example/");
    assert!(r.private);
    assert!(
        handle
            .reopen_closed_tab_in(private)
            .await
            .unwrap()
            .is_none()
    );
    let back = handle
        .reopen_closed_tab_in(normal)
        .await
        .unwrap()
        .expect("a normal tab to reopen");
    let tabs = handle.tabs().await.unwrap();
    let r = tabs.iter().find(|t| t.id == back).unwrap();
    assert_eq!(r.url.as_str(), "https://n.example/");
    assert!(!r.private && r.window == normal);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn private_downloads_are_refused_and_not_listed() {
    let dir = TempDir::new();
    let (handle, log, slot, _) = start(&dir).await;
    let private = handle.new_window(true).await.unwrap();
    let tab = handle
        .open_tab_in(private, "https://p.example/", true)
        .await
        .unwrap();
    let sink = slot.lock().unwrap().clone().unwrap();
    sink.emit(EngineEvent::DownloadRequested {
        id: engine_api::DownloadId(5),
        view: Some(tab.view()),
        url: app_core::Url::parse("https://p.example/file.zip").unwrap(),
        suggested_name: "file.zip".into(),
        mime: None,
        total_bytes: None,
    });
    assert!(handle.downloads(10).await.unwrap().is_empty());
    assert!(
        log.lock()
            .unwrap()
            .contains(&EngineCommand::CancelDownload {
                id: engine_api::DownloadId(5)
            })
    );
    handle.shutdown().await.unwrap();
}
