//! The suggestion worker on a real app-core actor with the mock engine. No
//! network: the chosen engine is a custom one, which has no suggest endpoint.

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use app_core::{Browser, BrowserConfig, SearchChoice};
use engine_mock::MockEngine;
use ui_shell::suggest::{Reply, Request, spawn_worker};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("tower-ui-suggest-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn request(seq: u64, text: &str) -> Request {
    Request {
        seq,
        text: text.to_owned(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_answers_history_then_web_and_drops_superseded_requests() {
    let dir = TempDir::new();
    let mut config = BrowserConfig::new(dir.0.clone());
    config.filter_auto_update = false;
    config.resource_tick = None;
    let (handle, _) = Browser::start(config, |s| Arc::new(MockEngine::new(s)))
        .await
        .unwrap();
    handle
        .set_search_engine(SearchChoice::Custom {
            name: "Mine".into(),
            template: "https://x.test/?q={}".into(),
        })
        .await
        .unwrap();
    for url in ["https://rust-lang.org/", "https://example.com/"] {
        handle.open_tab(url, true).await.unwrap();
    }

    let (tx, rx) = mpsc::channel();
    let worker = spawn_worker(handle.clone(), move |reply| {
        let _ = tx.send(reply);
    });
    let next = |rx: &mpsc::Receiver<Reply>| {
        rx.recv_timeout(Duration::from_secs(5))
            .expect("the worker answers")
    };

    // One request: history first, then the (empty, custom engine) web answer.
    worker.send(request(1, "rust"));
    match next(&rx) {
        Reply::History {
            seq,
            entries,
            engine,
            ..
        } => {
            assert_eq!(seq, 1);
            assert_eq!(engine, "Mine");
            assert!(entries.iter().any(|e| e.url.as_str().contains("rust-lang")));
        }
        other => panic!("expected history, got {other:?}"),
    }
    assert_eq!(
        next(&rx),
        Reply::Web {
            seq: 1,
            items: Vec::new()
        }
    );

    // Two requests in a burst: the older one never gets a web answer.
    worker.send(request(2, "ex"));
    worker.send(request(3, "exam"));
    let mut replies = Vec::new();
    loop {
        let reply = next(&rx);
        let done = matches!(reply, Reply::Web { seq: 3, .. });
        replies.push(reply);
        if done {
            break;
        }
    }
    assert!(
        !replies
            .iter()
            .any(|r| matches!(r, Reply::Web { seq: 2, .. })),
        "{replies:?}"
    );
    assert!(
        replies
            .iter()
            .any(|r| matches!(r, Reply::History { seq: 3, .. }))
    );
    handle.shutdown().await.unwrap();
}

use std::sync::Arc;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_answers_bookmarks_for_text_and_lists_them_for_empty_text() {
    let dir = TempDir::new();
    let mut config = BrowserConfig::new(dir.0.clone());
    config.filter_auto_update = false;
    config.resource_tick = None;
    let (handle, _) = Browser::start(config, |s| Arc::new(MockEngine::new(s)))
        .await
        .unwrap();
    handle
        .set_search_engine(SearchChoice::Custom {
            name: "Mine".into(),
            template: "https://x.test/?q={}".into(),
        })
        .await
        .unwrap();
    for (title, url) in [
        ("Rust Book", "https://doc.rust-lang.org/book/"),
        ("Example", "https://example.com/"),
    ] {
        handle
            .add_bookmark(title, &app_core::Url::parse(url).unwrap())
            .await
            .unwrap();
    }
    let (tx, rx) = mpsc::channel();
    let worker = spawn_worker(handle.clone(), move |reply| {
        let _ = tx.send(reply);
    });
    let next = |rx: &mpsc::Receiver<Reply>| {
        rx.recv_timeout(Duration::from_secs(5))
            .expect("the worker answers")
    };

    worker.send(request(1, "RUST book"));
    match next(&rx) {
        Reply::History { seq, bookmarks, .. } => {
            assert_eq!(seq, 1);
            // Found by the first word; the panel filters by every word.
            assert_eq!(bookmarks.len(), 1);
            assert_eq!(bookmarks[0].title, "Rust Book");
        }
        other => panic!("expected history, got {other:?}"),
    }

    // Empty text: every bookmark, and no web request at all.
    worker.send(request(2, ""));
    loop {
        match next(&rx) {
            Reply::History {
                seq: 2,
                bookmarks,
                entries,
                ..
            } => {
                assert_eq!(bookmarks.len(), 2);
                assert!(entries.is_empty());
                break;
            }
            Reply::Web { seq: 1, .. } => {}
            other => panic!("unexpected {other:?}"),
        }
    }
    assert!(rx.recv_timeout(Duration::from_millis(400)).is_err());
    handle.shutdown().await.unwrap();
}
