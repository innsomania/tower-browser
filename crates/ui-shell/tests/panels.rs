//! The history / downloads worker on a real app-core actor with the mock
//! engine. No network, a temp profile.

use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_core::{Browser, BrowserConfig, HistoryRange, WindowId};
use engine_api::EngineEvent;
use engine_mock::MockEngine;
use ui_shell::panels::{HistoryAsk, Reply, Request, spawn_worker};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("tower-ui-panels-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn ask(seq: u64, query: &str, limit: usize, offset: usize) -> Request {
    Request::History(HistoryAsk {
        seq,
        query: query.to_owned(),
        limit,
        offset,
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_lists_searches_deletes_clears_and_reports_downloads() {
    let dir = TempDir::new();
    let mut config = BrowserConfig::new(dir.0.clone());
    config.filter_auto_update = false;
    config.resource_tick = None;
    config.danger_sources = Vec::new();
    config.downloads_dir = Some(dir.0.join("dl"));
    let sink_slot: Arc<Mutex<Option<Arc<dyn engine_api::EventSink>>>> = Arc::new(Mutex::new(None));
    let slot = sink_slot.clone();
    let (handle, _) = Browser::start(config, move |s| {
        *slot.lock().unwrap() = Some(s.clone());
        Arc::new(MockEngine::new(s))
    })
    .await
    .unwrap();
    let window: WindowId = handle.windows().await.unwrap()[0].id;
    let tab = handle
        .open_tab("https://start.example/", true)
        .await
        .unwrap();
    let sink = sink_slot.lock().unwrap().clone().unwrap();
    for url in ["https://rust-lang.org/", "https://example.com/"] {
        sink.emit(EngineEvent::LoadFinished {
            view: tab.view(),
            url: url.parse().unwrap(),
        });
        // Let the actor record this visit before the next (distinct times).
        for _ in 0..200 {
            if handle
                .search_history(url.trim_start_matches("https://"), 5)
                .await
                .unwrap()
                .iter()
                .any(|e| e.url.as_str() == url)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    let (tx, rx) = mpsc::channel();
    let worker = spawn_worker(handle.clone(), move |target, reply| {
        let _ = tx.send((target, reply));
    });
    let next = |rx: &mpsc::Receiver<(Option<WindowId>, Reply)>| {
        rx.recv_timeout(Duration::from_secs(5))
            .expect("the worker answers")
    };
    // The next history answer (downloads answers from the poll are skipped).
    let next_history = |rx: &mpsc::Receiver<(Option<WindowId>, Reply)>| loop {
        let (target, reply) = next(rx);
        if let Reply::History { .. } = reply {
            assert_eq!(target, Some(window), "history goes to the asking window");
            return reply;
        }
    };

    worker.send(window, ask(1, "", 100, 0));
    match next_history(&rx) {
        Reply::History {
            seq,
            offset,
            entries,
            ..
        } => {
            assert_eq!((seq, offset), (1, 0));
            assert!(
                entries
                    .iter()
                    .any(|e| e.url.as_str() == "https://example.com/")
            );
            // Newest first.
            let pos = |u: &str| entries.iter().position(|e| e.url.as_str() == u).unwrap();
            assert!(pos("https://example.com/") < pos("https://rust-lang.org/"));
        }
        other => panic!("expected history, got {other:?}"),
    }

    worker.send(window, ask(2, "rust", 100, 0));
    match next_history(&rx) {
        Reply::History { seq, entries, .. } => {
            assert_eq!(seq, 2);
            assert!(entries.iter().all(|e| e.url.as_str().contains("rust")));
            assert!(!entries.is_empty());
        }
        other => panic!("expected history, got {other:?}"),
    }

    // Delete one page, then ask again (the worker keeps the order).
    worker.send(window, Request::DeleteUrl("https://rust-lang.org/".into()));
    worker.send(window, ask(3, "", 100, 0));
    match next_history(&rx) {
        Reply::History { entries, .. } => {
            assert!(!entries.iter().any(|e| e.url.as_str().contains("rust-lang")));
            assert!(
                entries
                    .iter()
                    .any(|e| e.url.as_str() == "https://example.com/")
            );
        }
        other => panic!("expected history, got {other:?}"),
    }

    // Clear all time.
    worker.send(
        window,
        Request::Clear {
            range: HistoryRange::All,
            utc_offset_ms: 0,
        },
    );
    worker.send(window, ask(4, "", 100, 0));
    match next_history(&rx) {
        Reply::History { entries, .. } => assert!(entries.is_empty()),
        other => panic!("expected history, got {other:?}"),
    }

    // Downloads: a panel opening asks for them at once; with none, an empty list to every window.
    worker.send(window, Request::Visible(true));
    loop {
        let (target, reply) = next(&rx);
        if let Reply::Downloads(list) = reply {
            assert_eq!(target, None);
            assert!(list.is_empty());
            break;
        }
    }
    worker.send(window, Request::Visible(false));
}
