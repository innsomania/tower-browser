//! Privacy wiring through the real actor with a mock engine and local filter files.

mod common;

use std::sync::{Arc, Mutex};

use app_core::{
    Browser, BrowserConfig, BrowserEngine, BrowserHandle, EventSink, FilterList, ListOutcome,
    PrivacyMode, Url,
};
use common::{TempDir, offline};
use engine_api::{EngineEvent, ResourceType};
use engine_mock::{MockConfig, MockEngine};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type Seen = Arc<Mutex<Vec<EngineEvent>>>;

struct Tap {
    inner: Arc<dyn EventSink>,
    seen: Seen,
}

impl EventSink for Tap {
    fn emit(&self, event: EngineEvent) {
        self.seen.lock().unwrap().push(event.clone());
        self.inner.emit(event);
    }
}

fn u(s: &str) -> Url {
    Url::parse(s).unwrap()
}

fn mock_config() -> MockConfig {
    let mut cfg = MockConfig::default();
    cfg.subresources.insert(
        "news.test".to_owned(),
        vec![
            (u("https://ads.example/a.js"), ResourceType::Script),
            (u("https://tracker.example/t.gif"), ResourceType::Image),
            (u("https://news.test/app.js"), ResourceType::Script),
        ],
    );
    cfg
}

fn seed_filters(dir: &TempDir, rules: &str) {
    let filters = dir.path().join("filters");
    std::fs::create_dir_all(&filters).unwrap();
    std::fs::write(filters.join("test.txt"), rules).unwrap();
}

async fn start_with(config: BrowserConfig) -> (BrowserHandle, Seen) {
    let seen = Seen::default();
    let tap = Arc::clone(&seen);
    let (handle, _) = Browser::start(config, move |sink| {
        let sink: Arc<dyn EventSink> = Arc::new(Tap {
            inner: sink,
            seen: tap,
        });
        Arc::new(MockEngine::with_config(sink, mock_config())) as Arc<dyn BrowserEngine>
    })
    .await
    .unwrap();
    (handle, seen)
}

async fn start(dir: &TempDir) -> (BrowserHandle, Seen) {
    start_with(offline(dir.path().to_path_buf())).await
}

fn blocked_urls(seen: &Seen) -> Vec<String> {
    seen.lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            EngineEvent::ResourceBlocked { url, .. } => Some(url.to_string()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn mock_page_blocks_ads_and_off_lets_them_pass() {
    let dir = TempDir::new();
    seed_filters(&dir, "||ads.example^\n||tracker.example^\n");
    let (handle, seen) = start(&dir).await;
    let tab = handle.open_tab("https://news.test/", true).await.unwrap();

    assert_eq!(
        blocked_urls(&seen),
        ["https://ads.example/a.js", "https://tracker.example/t.gif"]
    );
    let info = handle.tabs().await.unwrap();
    assert_eq!(info.iter().find(|t| t.id == tab).unwrap().blocked, 2);
    let (total, per_tab) = handle.blocked_counts().await.unwrap();
    assert_eq!(total, 2);
    assert!(per_tab.contains(&(tab, 2)));

    handle
        .set_privacy_mode(Some("news.test"), PrivacyMode::Off)
        .await
        .unwrap();
    seen.lock().unwrap().clear();
    handle.reload(tab).await.unwrap();
    assert!(blocked_urls(&seen).is_empty());
    let info = handle.tabs().await.unwrap();
    assert_eq!(info.iter().find(|t| t.id == tab).unwrap().blocked, 0);
    assert_eq!(handle.blocked_counts().await.unwrap().0, 2);
}

#[tokio::test]
async fn modes_persist_and_bad_values_do_not_break_startup() {
    let dir = TempDir::new();
    {
        let (handle, _) = start(&dir).await;
        assert_eq!(
            handle.privacy_mode(None).await.unwrap(),
            PrivacyMode::Balanced
        );
        handle
            .set_privacy_mode(None, PrivacyMode::Strict)
            .await
            .unwrap();
        handle
            .set_privacy_mode(Some("B.Test."), PrivacyMode::Off)
            .await
            .unwrap();
        handle
            .set_privacy_mode(Some("a.test"), PrivacyMode::Strict)
            .await
            .unwrap();
        assert!(
            handle
                .set_privacy_mode(Some("a;b"), PrivacyMode::Off)
                .await
                .is_err()
        );
        handle.shutdown().await.unwrap();
    }
    let (handle, _) = start(&dir).await;
    assert_eq!(
        handle.privacy_mode(None).await.unwrap(),
        PrivacyMode::Strict
    );
    assert_eq!(
        handle.privacy_mode(Some("www.b.test")).await.unwrap(),
        PrivacyMode::Off
    );
    assert_eq!(
        handle.privacy_overrides().await.unwrap(),
        vec![
            ("a.test".to_owned(), PrivacyMode::Strict),
            ("b.test".to_owned(), PrivacyMode::Off)
        ]
    );
    handle.clear_privacy_mode("b.test").await.unwrap();
    handle.clear_privacy_mode("nothing.test").await.unwrap();
    handle.shutdown().await.unwrap();

    let (handle, _) = start(&dir).await;
    assert_eq!(handle.privacy_overrides().await.unwrap().len(), 1);
    handle.shutdown().await.unwrap();

    // Garbage in the settings is ignored.
    let (storage, _) = core_storage::Storage::open(&dir.path().join("oxira.db")).unwrap();
    storage.set_setting("privacy.default", "bogus").unwrap();
    storage
        .set_setting("privacy.sites", "x;=off;y.test=wat;ok.test=off;;z=")
        .unwrap();
    drop(storage);
    let (handle, _) = start(&dir).await;
    assert_eq!(
        handle.privacy_mode(None).await.unwrap(),
        PrivacyMode::Balanced
    );
    assert_eq!(
        handle.privacy_overrides().await.unwrap(),
        vec![("ok.test".to_owned(), PrivacyMode::Off)]
    );
}

#[tokio::test]
async fn counter_resets_on_navigation_and_goes_away_on_close() {
    let dir = TempDir::new();
    seed_filters(&dir, "||ads.example^\n||tracker.example^\n");
    let (handle, _) = start(&dir).await;
    let tab = handle.open_tab("https://news.test/", true).await.unwrap();
    let blocked = |handle: &BrowserHandle| {
        let handle = handle.clone();
        async move {
            let tabs = handle.tabs().await.unwrap();
            tabs.iter().find(|t| t.id == tab).map(|t| t.blocked)
        }
    };
    assert_eq!(blocked(&handle).await, Some(2));
    handle.navigate(tab, "https://other.test/").await.unwrap();
    assert_eq!(blocked(&handle).await, Some(0));
    handle.go_back(tab).await.unwrap();
    assert_eq!(blocked(&handle).await, Some(2));
    handle.go_forward(tab).await.unwrap();
    assert_eq!(blocked(&handle).await, Some(0));
    handle.go_back(tab).await.unwrap();
    handle.reload(tab).await.unwrap();
    assert_eq!(blocked(&handle).await, Some(2));
    assert_eq!(handle.blocked_counts().await.unwrap().0, 8);
    let other = handle.open_tab("https://other.test/", true).await.unwrap();
    handle.close_tab(tab).await.unwrap();
    let (_, per_tab) = handle.blocked_counts().await.unwrap();
    assert!(per_tab.iter().all(|(id, _)| *id != tab));
    assert!(per_tab.iter().any(|(id, n)| *id == other && *n == 0));
}

#[tokio::test]
async fn clean_url_applies_on_open_and_navigate_unless_off() {
    let dir = TempDir::new();
    let (handle, _) = start(&dir).await;
    let tab = handle
        .open_tab("https://clean.test/p?utm_source=x&keep=1&fbclid=2", true)
        .await
        .unwrap();
    let url =
        |tabs: Vec<app_core::TabInfo>| tabs.iter().find(|t| t.id == tab).unwrap().url.to_string();
    assert_eq!(
        url(handle.tabs().await.unwrap()),
        "https://clean.test/p?keep=1"
    );
    handle
        .navigate(tab, "https://clean.test/q?gclid=9")
        .await
        .unwrap();
    assert_eq!(url(handle.tabs().await.unwrap()), "https://clean.test/q");
    handle
        .set_privacy_mode(Some("clean.test"), PrivacyMode::Off)
        .await
        .unwrap();
    handle
        .navigate(tab, "https://clean.test/r?utm_source=x")
        .await
        .unwrap();
    assert_eq!(
        url(handle.tabs().await.unwrap()),
        "https://clean.test/r?utm_source=x"
    );
    let off = handle
        .open_tab("https://clean.test/s?fbclid=1", false)
        .await
        .unwrap();
    let tabs = handle.tabs().await.unwrap();
    assert_eq!(
        tabs.iter().find(|t| t.id == off).unwrap().url.as_str(),
        "https://clean.test/s?fbclid=1"
    );
}

/// Minimal HTTP server answering every GET with one fixed list body.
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
async fn update_filters_swaps_rules_live_and_keeps_modes_and_counters() {
    let dir = TempDir::new();
    seed_filters(&dir, "||ads.example^\n");
    let base = serve_list("||ads.example^\n||tracker.example^\n").await;
    let mut config = offline(dir.path().to_path_buf());
    config.filter_lists = vec![FilterList::new("test", u(&format!("{base}/list.txt")))];
    config.danger_sources = Vec::new();
    let (handle, seen) = start_with(config).await;
    handle
        .set_privacy_mode(Some("quiet.test"), PrivacyMode::Off)
        .await
        .unwrap();
    let tab = handle.open_tab("https://news.test/", true).await.unwrap();
    assert_eq!(blocked_urls(&seen), ["https://ads.example/a.js"]);
    assert_eq!(handle.blocked_counts().await.unwrap().0, 1);

    let report = handle.update_filters(true).await.unwrap();
    assert_eq!(
        report.lists,
        vec![("test".to_owned(), ListOutcome::Updated)]
    );
    assert!(report.engine_rebuilt);

    seen.lock().unwrap().clear();
    handle.reload(tab).await.unwrap();
    assert_eq!(
        blocked_urls(&seen),
        ["https://ads.example/a.js", "https://tracker.example/t.gif"]
    );
    assert_eq!(handle.blocked_counts().await.unwrap().0, 3);
    assert_eq!(
        handle.privacy_mode(Some("quiet.test")).await.unwrap(),
        PrivacyMode::Off
    );
}

#[tokio::test]
async fn shield_info_reports_counts_top_hosts_and_mode() {
    let dir = TempDir::new();
    seed_filters(&dir, "||ads.example^\n||tracker.example^\n");
    let (handle, _) = start(&dir).await;
    let tab = handle.open_tab("https://news.test/", true).await.unwrap();

    let info = handle.shield_info(tab, 5).await.unwrap();
    assert_eq!(info.host.as_deref(), Some("news.test"));
    assert!(!info.protected);
    assert_eq!((info.blocked_page, info.blocked_total), (2, 2));
    assert_eq!(
        info.top,
        [
            ("ads.example".to_owned(), 1),
            ("tracker.example".to_owned(), 1)
        ]
    );
    assert_eq!(handle.shield_info(tab, 1).await.unwrap().top.len(), 1);
    assert_eq!(info.mode, Some(PrivacyMode::Balanced));
    assert_eq!(info.default_mode, PrivacyMode::Balanced);
    assert!(!info.site_override && !info.inherited_override);

    handle
        .set_privacy_mode(Some("news.test"), PrivacyMode::Off)
        .await
        .unwrap();
    let info = handle.shield_info(tab, 5).await.unwrap();
    assert_eq!(info.mode, Some(PrivacyMode::Off));
    assert!(info.site_override);

    // A parent-domain override is inherited, not the site's own.
    handle
        .set_privacy_mode(Some("test"), PrivacyMode::Strict)
        .await
        .unwrap();
    handle.clear_privacy_mode("news.test").await.unwrap();
    let info = handle.shield_info(tab, 5).await.unwrap();
    assert_eq!(info.mode, Some(PrivacyMode::Strict));
    assert!(!info.site_override && info.inherited_override);

    // Reload with the new mode resets the page counts and top hosts, not the total.
    handle.reload(tab).await.unwrap();
    let info = handle.shield_info(tab, 5).await.unwrap();
    assert_eq!(info.blocked_page, 2);
    assert!(info.blocked_total >= 2);
}

#[tokio::test]
async fn shield_info_without_host_and_unknown_tab() {
    let dir = TempDir::new();
    let (handle, _) = start(&dir).await;
    let tab = handle.open_tab("about:blank", true).await.unwrap();
    let info = handle.shield_info(tab, 5).await.unwrap();
    assert_eq!(info.host, None);
    assert_eq!(info.mode, None);
    assert!(info.top.is_empty());
    let gone = handle.open_tab("about:blank", false).await.unwrap();
    handle.close_tab(gone).await.unwrap();
    assert!(handle.shield_info(gone, 5).await.is_err());
}
