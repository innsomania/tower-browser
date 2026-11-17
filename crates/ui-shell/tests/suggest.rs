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
        let dir = std::env::temp_dir().join(format!("oxira-ui-suggest-{}", std::process::id()));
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
