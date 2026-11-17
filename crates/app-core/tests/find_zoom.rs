//! Find in page and per-site zoom through the actor, on the mock engine.

mod common;

use std::sync::{Arc, Mutex};

use app_core::{Browser, BrowserHandle, FindStatus, ZoomAction};
use common::{Log, TempDir, factory};
use engine_api::EngineCommand;

async fn start(dir: &TempDir) -> (BrowserHandle, Log) {
    let log: Log = Arc::new(Mutex::new(Vec::new()));
    let (handle, _) = Browser::start(
        common::offline(dir.path().to_path_buf()),
        factory(Arc::clone(&log), Arc::default()),
    )
    .await
    .unwrap();
    (handle, log)
}

fn zoom_commands(log: &Log) -> Vec<EngineCommand> {
    log.lock()
        .unwrap()
        .iter()
        .filter(|c| matches!(c, EngineCommand::SetZoom { .. }))
        .cloned()
        .collect()
}

#[tokio::test]
async fn find_sends_commands_and_reports_the_result() {
    let dir = TempDir::new();
    let (handle, log) = start(&dir).await;
    let a = handle
        .open_tab("https://wiki.example.com/wiki", true)
        .await
        .unwrap();
    handle.find(a, "wiki", true, false).await.unwrap();
    assert!(log.lock().unwrap().contains(&EngineCommand::Find {
        view: a.view(),
        text: "wiki".to_owned(),
        forward: true,
        find_next: false,
    }));
    let tab = |tabs: Vec<app_core::TabInfo>| tabs.into_iter().find(|t| t.id == a).unwrap();
    assert_eq!(
        tab(handle.tabs().await.unwrap()).find,
        Some(FindStatus {
            count: 2,
            active: 1
        })
    );
    handle.find(a, "wiki", true, true).await.unwrap();
    assert_eq!(tab(handle.tabs().await.unwrap()).find.unwrap().active, 2);
    handle.find(a, "wiki", false, true).await.unwrap();
    assert_eq!(tab(handle.tabs().await.unwrap()).find.unwrap().active, 1);

    handle.stop_finding(a).await.unwrap();
    assert!(
        log.lock()
            .unwrap()
            .contains(&EngineCommand::StopFinding { view: a.view() })
    );
    assert_eq!(tab(handle.tabs().await.unwrap()).find, None);

    // An empty text is the end of the search, not a search for nothing.
    handle.find(a, "wiki", true, false).await.unwrap();
    handle.find(a, "", true, false).await.unwrap();
    assert_eq!(tab(handle.tabs().await.unwrap()).find, None);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn find_in_an_unknown_tab_is_an_error() {
    let dir = TempDir::new();
    let (handle, _) = start(&dir).await;
    let a = handle.open_tab("https://example.com", true).await.unwrap();
    handle.close_tab(a).await.unwrap();
    assert!(handle.find(a, "x", true, false).await.is_err());
    assert!(handle.stop_finding(a).await.is_err());
    assert!(handle.zoom(a, ZoomAction::In).await.is_err());
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn zoom_follows_the_site_and_is_stored() {
    let dir = TempDir::new();
    let (handle, log) = start(&dir).await;
    let a = handle
        .open_tab("https://a.example/one", true)
        .await
        .unwrap();
    let a2 = handle
        .open_tab("https://a.example/two", false)
        .await
        .unwrap();
    let b = handle.open_tab("https://b.example/", false).await.unwrap();
    let levels = |handle: BrowserHandle| async move {
        handle
            .tabs()
            .await
            .unwrap()
            .into_iter()
            .map(|t| (t.id, t.zoom))
            .collect::<Vec<_>>()
    };
    assert!(levels(handle.clone()).await.iter().all(|(_, z)| *z == 100));
    assert!(zoom_commands(&log).is_empty());

    handle.zoom(a, ZoomAction::In).await.unwrap();
    handle.zoom(a, ZoomAction::In).await.unwrap();
    // 100 -> 110 -> 125 on both tabs of the site; the other site is untouched.
    let now = levels(handle.clone()).await;
    for (tab, level) in [(a, 125), (a2, 125), (b, 100)] {
        assert!(now.contains(&(tab, level)), "{tab:?} {level}: {now:?}");
    }
    let sent = zoom_commands(&log);
    assert!(sent.contains(&EngineCommand::SetZoom {
        view: a2.view(),
        percent: 125
    }));
    assert!(
        !sent
            .iter()
            .any(|c| matches!(c, EngineCommand::SetZoom { view, .. } if *view == b.view()))
    );

    // A page opened later on the site starts at its level.
    let a3 = handle
        .open_tab("https://a.example/three", false)
        .await
        .unwrap();
    assert!(levels(handle.clone()).await.contains(&(a3, 125)));
    assert_eq!(
        zoom_commands(&log).last(),
        Some(&EngineCommand::SetZoom {
            view: a3.view(),
            percent: 125
        })
    );

    // Navigating another tab onto the site gives it the level; leaving resets it.
    handle.navigate(b, "https://a.example/four").await.unwrap();
    assert_eq!(
        zoom_commands(&log).last(),
        Some(&EngineCommand::SetZoom {
            view: b.view(),
            percent: 125
        })
    );
    handle.navigate(b, "https://b.example/").await.unwrap();
    assert_eq!(
        zoom_commands(&log).last(),
        Some(&EngineCommand::SetZoom {
            view: b.view(),
            percent: 100
        })
    );

    // Out, reset, and the ends of the table.
    handle.zoom(a, ZoomAction::Out).await.unwrap();
    assert!(levels(handle.clone()).await.contains(&(a, 110)));
    handle.zoom(a, ZoomAction::Reset).await.unwrap();
    assert!(levels(handle.clone()).await.contains(&(a, 100)));
    for _ in 0..20 {
        handle.zoom(a, ZoomAction::Out).await.unwrap();
    }
    assert!(levels(handle.clone()).await.contains(&(a, 25)));
    handle.zoom(a, ZoomAction::Set(150)).await.unwrap();

    // The level is kept in the profile.
    handle.shutdown().await.unwrap();
    let (handle, _) = start(&dir).await;
    let again = handle.open_tab("https://a.example/", true).await.unwrap();
    let tabs = handle.tabs().await.unwrap();
    assert_eq!(tabs.iter().find(|t| t.id == again).unwrap().zoom, 150);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_blank_page_has_no_zoom() {
    let dir = TempDir::new();
    let (handle, log) = start(&dir).await;
    let a = handle.open_tab("about:blank", true).await.unwrap();
    handle.zoom(a, ZoomAction::In).await.unwrap();
    assert!(zoom_commands(&log).is_empty());
    let tabs = handle.tabs().await.unwrap();
    assert_eq!(tabs.iter().find(|t| t.id == a).unwrap().zoom, 100);
    handle.shutdown().await.unwrap();
}
