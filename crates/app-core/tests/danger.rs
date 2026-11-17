//! The dangerous-site guard through the real actor with a mock engine.

mod common;

use std::sync::Arc;

use app_core::{Browser, BrowserConfig, BrowserEngine, BrowserHandle, DangerSource, Url};
use common::{TempDir, offline};
use engine_mock::{MockConfig, MockEngine};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn u(s: &str) -> Url {
    Url::parse(s).unwrap()
}

fn source(url: &str) -> Vec<DangerSource> {
    vec![DangerSource::new("phishing-domains", u(url))]
}

fn seed_danger(dir: &TempDir, text: &str) {
    let danger = dir.path().join("danger");
    std::fs::create_dir_all(&danger).unwrap();
    std::fs::write(danger.join("phishing-domains.txt"), text).unwrap();
}

async fn start_with(config: BrowserConfig) -> (BrowserHandle, Arc<MockEngine>) {
    let slot: Arc<std::sync::Mutex<Option<Arc<MockEngine>>>> = Arc::default();
    let put = Arc::clone(&slot);
    let (handle, _) = Browser::start(config, move |sink| {
        let engine = Arc::new(MockEngine::with_config(sink, MockConfig::default()));
        *put.lock().unwrap() = Some(Arc::clone(&engine));
        engine as Arc<dyn BrowserEngine>
    })
    .await
    .unwrap();
    let engine = slot.lock().unwrap().take().unwrap();
    (handle, engine)
}

fn refused(engine: &MockEngine) -> Vec<String> {
    engine
        .refused_navigations()
        .iter()
        .map(|(_, url)| url.to_string())
        .collect()
}

#[tokio::test]
async fn cached_list_is_loaded_at_start_without_network_and_refuses_listed_sites() {
    let dir = TempDir::new();
    seed_danger(&dir, "# list\nphish.test\n");
    let mut config = offline(dir.path().to_path_buf());
    // Never fetched: the auto-update is off and the address does not exist.
    config.danger_sources = source("http://127.0.0.1:9/never.txt");
    let (handle, engine) = start_with(config).await;
    handle.open_tab("https://fine.test/", true).await.unwrap();
    handle
        .open_tab("https://phish.test/login", true)
        .await
        .unwrap();
    handle
        .open_tab("https://www.phish.test/", true)
        .await
        .unwrap();
    handle
        .open_tab("https://sub.phish.test/", true)
        .await
        .unwrap();
    assert_eq!(
        refused(&engine),
        vec!["https://phish.test/login", "https://www.phish.test/"]
    );
}

#[tokio::test]
async fn built_in_test_host_is_blocked_without_any_list() {
    let dir = TempDir::new();
    let (handle, engine) = start_with(offline(dir.path().to_path_buf())).await;
    handle
        .open_tab("http://dangerous.oxira.test/", true)
        .await
        .unwrap();
    assert_eq!(refused(&engine), vec!["http://dangerous.oxira.test/"]);
}

#[tokio::test]
async fn private_windows_use_the_same_guard() {
    let dir = TempDir::new();
    let (handle, engine) = start_with(offline(dir.path().to_path_buf())).await;
    let private = handle.new_window(true).await.unwrap();
    handle
        .open_tab_in(private, "http://dangerous.oxira.test/", true)
        .await
        .unwrap();
    assert_eq!(refused(&engine), vec!["http://dangerous.oxira.test/"]);
}

async fn serve_list(body: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 1024];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match sock.read(&mut tmp).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&tmp[..n]),
                    }
                }
                let head = format!(
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                let _ = sock.write_all(head.as_bytes()).await;
                let _ = sock.write_all(body.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    base
}

#[tokio::test]
async fn update_swaps_in_the_downloaded_list_live() {
    let dir = TempDir::new();
    let base = serve_list("fresh-phish.test\n").await;
    let mut config = offline(dir.path().to_path_buf());
    config.filter_lists = Vec::new();
    config.danger_sources = source(&format!("{base}/d.txt"));
    let (handle, engine) = start_with(config).await;
    handle
        .open_tab("https://fresh-phish.test/", true)
        .await
        .unwrap();
    assert!(refused(&engine).is_empty(), "not listed before the update");
    handle.update_filters(true).await.unwrap();
    assert!(
        dir.path()
            .join("danger")
            .join("phishing-domains.txt")
            .is_file()
    );
    handle
        .open_tab("https://fresh-phish.test/", true)
        .await
        .unwrap();
    assert_eq!(refused(&engine), vec!["https://fresh-phish.test/"]);
}

#[tokio::test]
async fn failed_download_without_cache_still_blocks_the_test_host() {
    let dir = TempDir::new();
    let mut config = offline(dir.path().to_path_buf());
    config.filter_lists = Vec::new();
    // Nothing listens on port 9: the download fails (one line on stderr).
    config.danger_sources = source("http://127.0.0.1:9/d.txt");
    let (handle, engine) = start_with(config).await;
    handle.update_filters(true).await.unwrap();
    handle
        .open_tab("http://dangerous.oxira.test/", true)
        .await
        .unwrap();
    assert_eq!(refused(&engine), vec!["http://dangerous.oxira.test/"]);
}
