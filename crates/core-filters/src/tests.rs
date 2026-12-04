use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use engine_api::{RequestDecision, RequestPolicy, ResourceRequest, ResourceType, ViewId};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;

const DAY: i64 = UPDATE_INTERVAL_MS;
const RULES: &str = "||ads.example^\n";
const TRACK_RULES: &str = "||track.example^\n";

#[derive(Clone)]
enum Route {
    /// 200 with `body`; 304 when `If-None-Match` equals `etag`.
    Body {
        body: Vec<u8>,
        etag: Option<String>,
        announce_len: bool,
    },
    Status(u16),
    Drop,
}

#[derive(Clone, Debug)]
struct Seen {
    path: String,
    headers: HashMap<String, String>,
}

struct Server {
    base: String,
    routes: Arc<Mutex<HashMap<String, Route>>>,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Server {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let routes: Arc<Mutex<HashMap<String, Route>>> = Arc::default();
        let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
        let (r, s) = (routes.clone(), seen.clone());
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let (r, s) = (r.clone(), s.clone());
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 1024];
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match sock.read(&mut tmp).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&tmp[..n]),
                        }
                    }
                    let text = String::from_utf8_lossy(&buf).into_owned();
                    let mut lines = text.split("\r\n");
                    let first = lines.next().unwrap_or_default();
                    assert!(first.starts_with("GET "), "only GET expected: {first}");
                    let path = first.split(' ').nth(1).unwrap_or_default().to_owned();
                    let headers = lines
                        .filter_map(|l| l.split_once(':'))
                        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
                        .collect::<HashMap<_, _>>();
                    let route = r.lock().unwrap().get(&path).cloned();
                    let inm = headers.get("if-none-match").cloned();
                    s.lock().unwrap().push(Seen { path, headers });
                    let head = match route {
                        None => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
                        Some(Route::Drop) => return,
                        Some(Route::Status(c)) => {
                            format!("HTTP/1.1 {c} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        }
                        Some(Route::Body { body, etag, announce_len }) => {
                            if etag.is_some() && etag == inm {
                                let _ = sock
                                    .write_all(b"HTTP/1.1 304 Not Modified\r\nConnection: close\r\n\r\n")
                                    .await;
                                return;
                            }
                            let mut h = String::from("HTTP/1.1 200 OK\r\nConnection: close\r\n");
                            if let Some(e) = etag {
                                h.push_str(&format!("ETag: {e}\r\n"));
                            }
                            h.push_str("Last-Modified: Mon, 01 Jan 2024 00:00:00 GMT\r\n");
                            if announce_len {
                                h.push_str(&format!("Content-Length: {}\r\n", body.len()));
                            }
                            h.push_str("\r\n");
                            let _ = sock.write_all(h.as_bytes()).await;
                            let _ = sock.write_all(&body).await;
                            return;
                        }
                    };
                    let _ = sock.write_all(head.as_bytes()).await;
                });
            }
        });
        Self { base, routes, seen }
    }

    fn set(&self, path: &str, route: Route) {
        self.routes.lock().unwrap().insert(path.to_owned(), route);
    }

    fn body(&self, path: &str, body: &str, etag: Option<&str>) {
        self.set(
            path,
            Route::Body {
                body: body.as_bytes().to_vec(),
                etag: etag.map(str::to_owned),
                announce_len: true,
            },
        );
    }

    fn lists(&self) -> Vec<FilterList> {
        ["a", "b"]
            .iter()
            .map(|id| FilterList::new(*id, Url::parse(&format!("{}/{id}.txt", self.base)).unwrap()))
            .collect()
    }

    fn count(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        Self(std::env::temp_dir().join(format!("tower-filters-{}-{n}", std::process::id())))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn blocks(e: &PrivacyEngine, url: &str) -> bool {
    let req = ResourceRequest {
        view: ViewId(1),
        url: Url::parse(url).unwrap(),
        resource_type: ResourceType::Script,
        first_party: Some(Url::parse("https://news.test/").unwrap()),
    };
    e.check(&req).decision == RequestDecision::Block
}

fn outcomes(r: &UpdateReport) -> Vec<ListOutcome> {
    r.lists.iter().map(|(_, o)| o.clone()).collect()
}

async fn setup() -> (Server, TempDir, FilterCache, Client) {
    let server = Server::start().await;
    server.body("/a.txt", RULES, Some("\"v1a\""));
    server.body("/b.txt", TRACK_RULES, Some("\"v1b\""));
    let dir = TempDir::new();
    let cache = FilterCache::new(dir.0.clone());
    (server, dir, cache, http_client().unwrap())
}

#[test]
fn default_lists_are_easylist_easyprivacy_and_ublock() {
    let l = default_lists();
    let got: Vec<(&str, &str)> = l.iter().map(|x| (x.id.as_str(), x.url.as_str())).collect();
    assert_eq!(
        got,
        vec![
            ("easylist", "https://easylist.to/easylist/easylist.txt"),
            (
                "easyprivacy",
                "https://easylist.to/easylist/easyprivacy.txt"
            ),
            (
                "ublock-filters",
                "https://ublockorigin.github.io/uAssets/filters/filters.txt"
            ),
            (
                "ublock-privacy",
                "https://ublockorigin.github.io/uAssets/filters/privacy.txt"
            ),
            (
                "ublock-unbreak",
                "https://ublockorigin.github.io/uAssets/filters/unbreak.txt"
            ),
            (
                "ublock-quick-fixes",
                "https://ublockorigin.github.io/uAssets/filters/quick-fixes.txt"
            ),
        ]
    );
    assert!(l.iter().all(|x| valid_id(&x.id)));
    let r = default_resources();
    assert_eq!(r.id, "ublock-resources");
    assert!(r.url.as_str().ends_with("/ublock-origin/resources.json"));
    assert!(valid_id(&r.id));
}

const RES_JSON: &str = r#"{"scriptlets":[
    {"name":"trusted-set-constant.js","aliases":["trusted-set.js"],"body":"function trustedSetConstant(){ /*TS*/ }","dependencies":[]}
],"redirects":[]}"#;
const SCRIPTLET_RULE: &str = "example.com##+js(trusted-set, a, 1)\n";

fn resources_list(server: &Server) -> FilterList {
    FilterList::new(
        "ublock-resources",
        Url::parse(&format!("{}/res.json", server.base)).unwrap(),
    )
}

fn script_for_example(e: &PrivacyEngine) -> String {
    e.cosmetic_hiding(&Url::parse("https://example.com/").unwrap())
        .map(|c| c.injected_script)
        .unwrap_or_default()
}

#[tokio::test]
async fn resources_are_stored_as_json_and_not_fed_to_the_parser() {
    let server = Server::start().await;
    server.body("/res.json", RES_JSON, Some("\"r1\""));
    let dir = TempDir::new();
    let cache = FilterCache::new(dir.0.clone());
    let client = http_client().unwrap();
    let rep = cache
        .update_resources(&client, &resources_list(&server), 1_000, false)
        .await;
    assert_eq!(rep.outcome, ListOutcome::Updated);
    assert!(rep.changed);
    assert_eq!(
        fs::read_to_string(dir.0.join("ublock-resources.json")).unwrap(),
        RES_JSON
    );
    assert!(dir.0.join("ublock-resources.meta").is_file());
    assert!(!dir.0.join("ublock-resources.txt").exists());
    assert!(cached_texts(&dir.0).is_empty());
    // Only resources cached: still no engine to load.
    assert!(cache.load_engine().is_none());
}

#[tokio::test]
async fn trusted_list_with_resources_gets_a_script_untrusted_does_not() {
    let server = Server::start().await;
    server.body("/res.json", RES_JSON, None);
    server.body("/ublock-x.txt", SCRIPTLET_RULE, None);
    server.body("/plain-x.txt", SCRIPTLET_RULE, None);
    let client = http_client().unwrap();
    let list = |id: &str| {
        FilterList::new(
            id,
            Url::parse(&format!("{}/{id}.txt", server.base)).unwrap(),
        )
    };

    // Trusted `ublock-` list.
    let dir = TempDir::new();
    let cache = FilterCache::new(dir.0.clone());
    cache
        .update_resources(&client, &resources_list(&server), 1_000, false)
        .await;
    let rep = cache
        .update(&client, &[list("ublock-x")], 1_000, false)
        .await;
    assert!(rep.engine_rebuilt);
    assert!(script_for_example(&cache.load_engine().unwrap()).contains("trustedSetConstant"));
    // engine.bin fast path: resources are applied after deserialize.
    assert!(dir.0.join("engine.bin").is_file());
    let engine = PrivacyEngine::deserialize(&fs::read(dir.0.join("engine.bin")).unwrap()).unwrap();
    assert!(script_for_example(&engine).is_empty());
    assert!(script_for_example(&cache.load_engine().unwrap()).contains("trustedSetConstant"));
    // Rebuild path (engine.bin removed) applies them too.
    fs::remove_file(dir.0.join("engine.bin")).unwrap();
    assert!(script_for_example(&cache.load_engine().unwrap()).contains("trustedSetConstant"));

    // Untrusted list: the trusted scriptlet is refused.
    let dir2 = TempDir::new();
    let cache2 = FilterCache::new(dir2.0.clone());
    cache2
        .update_resources(&client, &resources_list(&server), 1_000, false)
        .await;
    cache2
        .update(&client, &[list("plain-x")], 1_000, false)
        .await;
    assert!(script_for_example(&cache2.load_engine().unwrap()).is_empty());
}

#[tokio::test]
async fn resources_skip_within_24h_and_failure_keeps_old_copy() {
    let server = Server::start().await;
    server.body("/res.json", RES_JSON, Some("\"r1\""));
    let dir = TempDir::new();
    let cache = FilterCache::new(dir.0.clone());
    let client = http_client().unwrap();
    let res = resources_list(&server);
    assert_eq!(
        cache
            .update_resources(&client, &res, 1_000, false)
            .await
            .outcome,
        ListOutcome::Updated
    );
    let n = server.count();
    let skipped = cache.update_resources(&client, &res, 2_000, false).await;
    assert_eq!(skipped.outcome, ListOutcome::Skipped);
    assert!(!skipped.changed);
    assert_eq!(server.count(), n);
    // Forced and unchanged: conditional 304.
    let nm = cache.update_resources(&client, &res, 3_000, true).await;
    assert_eq!(nm.outcome, ListOutcome::NotModified);
    assert!(!nm.changed);
    // Server error after a day: old copy stays.
    server.set("/res.json", Route::Status(500));
    let failed = cache
        .update_resources(&client, &res, 3_000 + DAY, false)
        .await;
    assert!(matches!(failed.outcome, ListOutcome::Failed(_)));
    assert!(!failed.changed);
    assert_eq!(
        fs::read_to_string(dir.0.join("ublock-resources.json")).unwrap(),
        RES_JSON
    );
}

#[tokio::test]
async fn first_update_downloads_and_builds_engine() {
    let (server, dir, cache, client) = setup().await;
    let report = cache.update(&client, &server.lists(), 1_000, false).await;
    assert_eq!(outcomes(&report), vec![ListOutcome::Updated; 2]);
    assert!(report.engine_rebuilt);
    assert_eq!(report.engine_error, None);
    for f in ["a.txt", "a.meta", "b.txt", "b.meta", "engine.bin"] {
        assert!(dir.0.join(f).is_file(), "{f} missing");
    }
    assert_eq!(fs::read_to_string(dir.0.join("a.txt")).unwrap(), RULES);
    let meta = Meta::parse(&fs::read_to_string(dir.0.join("a.meta")).unwrap()).unwrap();
    assert_eq!(meta.etag.as_deref(), Some("\"v1a\""));
    assert_eq!(
        meta.last_modified.as_deref(),
        Some("Mon, 01 Jan 2024 00:00:00 GMT")
    );
    assert_eq!(meta.fetched_at_ms, 1_000);
    // No leftover temp files.
    assert!(
        fs::read_dir(&dir.0).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".tmp"))
    );
    let engine = cache.load_engine().unwrap();
    assert!(blocks(&engine, "https://ads.example/x.js"));
    assert!(blocks(&engine, "https://track.example/x.js"));
    assert!(!blocks(&engine, "https://news.test/app.js"));
}

#[tokio::test]
async fn second_update_within_24h_is_skipped_without_requests() {
    let (server, _dir, cache, client) = setup().await;
    cache.update(&client, &server.lists(), 1_000, false).await;
    assert_eq!(server.count(), 2);
    let report = cache
        .update(&client, &server.lists(), 1_000 + DAY - 1, false)
        .await;
    assert_eq!(outcomes(&report), vec![ListOutcome::Skipped; 2]);
    assert!(!report.engine_rebuilt);
    assert_eq!(server.count(), 2);
}

#[tokio::test]
async fn after_24h_conditional_request_gets_304() {
    let (server, dir, cache, client) = setup().await;
    cache.update(&client, &server.lists(), 1_000, false).await;
    let engine_before = fs::read(dir.0.join("engine.bin")).unwrap();
    let report = cache
        .update(&client, &server.lists(), 1_000 + DAY, false)
        .await;
    assert_eq!(outcomes(&report), vec![ListOutcome::NotModified; 2]);
    assert!(!report.engine_rebuilt);
    let seen = server.seen.lock().unwrap().clone();
    let second = &seen[2];
    assert_eq!(
        second.headers.get("if-none-match").map(String::as_str),
        Some("\"v1a\"")
    );
    assert_eq!(
        second.headers.get("if-modified-since").map(String::as_str),
        Some("Mon, 01 Jan 2024 00:00:00 GMT")
    );
    assert_eq!(fs::read_to_string(dir.0.join("a.txt")).unwrap(), RULES);
    assert_eq!(fs::read(dir.0.join("engine.bin")).unwrap(), engine_before);
    let meta = Meta::parse(&fs::read_to_string(dir.0.join("a.meta")).unwrap()).unwrap();
    assert_eq!(meta.fetched_at_ms, 1_000 + DAY);
    assert_eq!(meta.etag.as_deref(), Some("\"v1a\""));
}

#[tokio::test]
async fn changed_list_is_updated_and_engine_rebuilt() {
    let (server, dir, cache, client) = setup().await;
    cache.update(&client, &server.lists(), 1_000, false).await;
    server.body("/a.txt", "||new.example^\n", Some("\"v2a\""));
    let report = cache
        .update(&client, &server.lists(), 1_000 + DAY, false)
        .await;
    assert_eq!(
        outcomes(&report),
        vec![ListOutcome::Updated, ListOutcome::NotModified]
    );
    assert!(report.engine_rebuilt);
    assert_eq!(
        fs::read_to_string(dir.0.join("a.txt")).unwrap(),
        "||new.example^\n"
    );
    let engine = cache.load_engine().unwrap();
    assert!(blocks(&engine, "https://new.example/x.js"));
    assert!(!blocks(&engine, "https://ads.example/x.js"));
}

#[tokio::test]
async fn failures_keep_old_cache_intact() {
    for case in 0..6 {
        let (server, dir, _cache, client) = setup().await;
        // Cap of 1 KiB so the over-cap cases stay small.
        let cache = FilterCache::with_max_body_bytes(dir.0.clone(), 1024);
        cache.update(&client, &server.lists(), 1_000, false).await;
        let snapshot = |f: &str| fs::read(dir.0.join(f)).unwrap();
        let before: Vec<Vec<u8>> = ["a.txt", "a.meta", "engine.bin"]
            .iter()
            .map(|f| snapshot(f))
            .collect();
        let big_body = "x".repeat(2048);
        match case {
            0 => server.set("/a.txt", Route::Status(500)),
            1 => server.set("/a.txt", Route::Drop),
            2 => server.body("/a.txt", "", Some("\"e\"")),
            3 => server.body("/a.txt", &big_body, Some("\"e\"")),
            4 => server.set(
                "/a.txt",
                Route::Body {
                    body: big_body.into_bytes(),
                    etag: None,
                    announce_len: false,
                },
            ),
            _ => server.set(
                "/a.txt",
                Route::Body {
                    body: vec![0xff, 0xfe, 0xfd],
                    etag: None,
                    announce_len: true,
                },
            ),
        }
        let report = cache
            .update(&client, &server.lists(), 1_000 + DAY, false)
            .await;
        assert!(
            matches!(report.lists[0].1, ListOutcome::Failed(_)),
            "case {case}: {:?}",
            report.lists[0].1
        );
        assert_eq!(report.lists[1].1, ListOutcome::NotModified, "case {case}");
        assert!(!report.engine_rebuilt, "case {case}");
        let after: Vec<Vec<u8>> = ["a.txt", "a.meta", "engine.bin"]
            .iter()
            .map(|f| snapshot(f))
            .collect();
        assert_eq!(before, after, "case {case}");
        assert!(blocks(
            &cache.load_engine().unwrap(),
            "https://ads.example/x.js"
        ));
    }
}

#[tokio::test]
async fn failure_on_first_fetch_leaves_nothing_behind() {
    let (server, dir, cache, client) = setup().await;
    server.set("/a.txt", Route::Status(500));
    server.set("/b.txt", Route::Status(404));
    let report = cache.update(&client, &server.lists(), 1_000, false).await;
    assert!(
        outcomes(&report)
            .iter()
            .all(|o| matches!(o, ListOutcome::Failed(_)))
    );
    assert!(!report.engine_rebuilt);
    assert!(cache.load_engine().is_none());
    assert!(!dir.0.join("a.txt").exists());
}

#[tokio::test]
async fn invalid_id_is_rejected_without_request() {
    let (server, _dir, cache, client) = setup().await;
    let bad = FilterList::new(
        "../x",
        Url::parse(&format!("{}/a.txt", server.base)).unwrap(),
    );
    let report = cache.update(&client, &[bad], 1_000, false).await;
    assert!(matches!(report.lists[0].1, ListOutcome::Failed(_)));
    assert_eq!(server.count(), 0);
}

#[tokio::test]
async fn request_headers_carry_no_user_data() {
    let (server, _dir, cache, client) = setup().await;
    cache.update(&client, &server.lists(), 1_000, false).await;
    let seen = server.seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2);
    for s in &seen {
        assert!(!s.path.contains('?'));
        assert_eq!(
            s.headers.get("user-agent").map(String::as_str),
            Some("Tower-FilterUpdater")
        );
        for h in ["cookie", "referer", "authorization", "origin"] {
            assert!(!s.headers.contains_key(h), "{h} must not be sent");
        }
        // First fetch has no cached copy, so no conditional headers either.
        assert!(!s.headers.contains_key("if-none-match"));
    }
}

#[tokio::test]
async fn force_refetches_inside_24h() {
    let (server, _dir, cache, client) = setup().await;
    cache.update(&client, &server.lists(), 1_000, false).await;
    let report = cache.update(&client, &server.lists(), 2_000, true).await;
    assert_eq!(outcomes(&report), vec![ListOutcome::NotModified; 2]);
    assert_eq!(server.count(), 4);
}

#[tokio::test]
async fn load_engine_rebuilds_from_txt_when_engine_bin_is_corrupt_or_missing() {
    let (server, dir, cache, client) = setup().await;
    cache.update(&client, &server.lists(), 1_000, false).await;
    fs::write(dir.0.join("engine.bin"), b"garbage").unwrap();
    let e = cache.load_engine().unwrap();
    assert!(blocks(&e, "https://ads.example/x.js"));
    let rewritten = fs::read(dir.0.join("engine.bin")).unwrap();
    assert_ne!(rewritten, b"garbage");
    assert!(PrivacyEngine::deserialize(&rewritten).is_ok());
    fs::remove_file(dir.0.join("engine.bin")).unwrap();
    assert!(blocks(
        &cache.load_engine().unwrap(),
        "https://track.example/x.js"
    ));
    assert!(dir.0.join("engine.bin").is_file());
}

#[tokio::test]
async fn update_rebuilds_missing_engine_bin() {
    let (server, dir, cache, client) = setup().await;
    cache.update(&client, &server.lists(), 1_000, false).await;
    fs::remove_file(dir.0.join("engine.bin")).unwrap();
    let report = cache.update(&client, &server.lists(), 1_001, false).await;
    assert_eq!(outcomes(&report), vec![ListOutcome::Skipped; 2]);
    assert!(report.engine_rebuilt);
}

#[test]
fn load_engine_on_empty_or_missing_dir_is_none() {
    let dir = TempDir::new();
    assert!(FilterCache::new(dir.0.clone()).load_engine().is_none());
    fs::create_dir_all(&dir.0).unwrap();
    assert!(FilterCache::new(dir.0.clone()).load_engine().is_none());
}

#[test]
fn corrupt_meta_and_stray_files_do_not_panic() {
    let dir = TempDir::new();
    fs::create_dir_all(&dir.0).unwrap();
    fs::write(dir.0.join("a.txt"), RULES).unwrap();
    fs::write(dir.0.join("a.meta"), [0xff, 0x00, 0x3d]).unwrap();
    fs::write(dir.0.join("c.txt"), [0xff, 0xfe]).unwrap();
    let cache = FilterCache::new(dir.0.clone());
    assert!(cache.read_meta("a").is_none());
    assert!(blocks(
        &cache.load_engine().unwrap(),
        "https://ads.example/x.js"
    ));
}

#[test]
fn meta_round_trip() {
    let m = Meta {
        etag: Some("W/\"x=1\"".into()),
        last_modified: None,
        fetched_at_ms: -5,
    };
    assert_eq!(Meta::parse(&m.render()), Some(m));
    assert_eq!(Meta::parse("etag=a\n"), None);
}

// ---- dangerous-site list -------------------------------------------------

fn danger(text: &str) -> DangerList {
    DangerList::parse(&[text])
}

fn bad(list: &DangerList, url: &str) -> bool {
    list.is_dangerous(&Url::parse(url).unwrap())
}

#[test]
fn danger_parser_skips_comments_blanks_and_invalid_lines() {
    let l = danger(
        "# comment\n\n  Evil.Example  \r\nevil.example\nbad host.test\nhttp://x.test/a\n\
         -.\n.lead.test\ntrail..test\nok_1.test\nünï.test\n   \n#another\n",
    );
    // Case is folded, whitespace trimmed, duplicates merged, junk skipped.
    assert_eq!(l.len(), 2);
    assert!(bad(&l, "https://evil.example/"));
    assert!(bad(&l, "https://ok_1.test/"));
    assert!(!bad(&l, "https://x.test/a"));
    assert!(DangerList::empty().is_empty());
    assert_eq!(danger("# only a comment\n").len(), 0);
}

#[test]
fn danger_match_rule() {
    let l = danger("evil.example\nwww.only-www.test\na.github.io\n");
    // Exact host, any path / port / case of the URL.
    assert!(bad(&l, "https://evil.example/a?b=1"));
    assert!(bad(&l, "http://EVIL.example:8080/"));
    // A leading www. is removed from the URL's host.
    assert!(bad(&l, "https://www.evil.example/"));
    // A listed www. host matches itself exactly, not its bare form.
    assert!(bad(&l, "https://www.only-www.test/"));
    assert!(!bad(&l, "https://only-www.test/"));
    // No parent or subdomain matching.
    assert!(!bad(&l, "https://github.io/"));
    assert!(bad(&l, "https://a.github.io/"));
    assert!(!bad(&l, "https://b.github.io/"));
    assert!(!bad(&l, "https://sub.evil.example/"));
    assert!(!bad(&l, "https://notevil.example/"));
    // Only http(s) is checked.
    assert!(!bad(&l, "ftp://evil.example/"));
    assert!(!bad(&l, "data:text/plain,evil.example"));
    assert!(!bad(&l, "about:blank"));
}

#[test]
fn danger_test_host_is_always_dangerous() {
    let empty = DangerList::empty();
    assert!(bad(&empty, "http://dangerous.tower.test/"));
    assert!(bad(&empty, "https://www.dangerous.tower.test/x"));
    assert!(!bad(&empty, "https://tower.test/"));
    assert!(!bad(&empty, "https://other.dangerous.tower.test/"));
}

#[test]
fn danger_default_source_is_one_open_list() {
    let s = default_danger_sources();
    assert_eq!(s.len(), 1);
    assert!(valid_id(&s[0].id));
    assert!(s[0].url.as_str().contains("Phishing-Database"));
}

#[tokio::test]
async fn danger_cache_downloads_loads_offline_and_stays_apart_from_filters() {
    let server = Server::start().await;
    server.body(
        "/a.txt",
        "# list\nevil.example\nphish.test\n",
        Some("\"d1\""),
    );
    let dir = TempDir::new();
    let cache = DangerCache::new(dir.0.join("danger"));
    let client = http_client().unwrap();
    let sources = vec![server.lists().remove(0)];
    // Nothing cached yet: empty list, no network.
    assert!(cache.load(&sources).is_empty());
    assert_eq!(server.count(), 0);

    let out = cache.update(&client, &sources, 1_000, false).await;
    assert_eq!(out, vec![("a".to_owned(), ListOutcome::Updated)]);
    assert_eq!(server.count(), 1);
    // The privacy engine file is not created by a danger update.
    assert!(!dir.0.join("danger").join("engine.bin").exists());
    // Second run inside 24 h: no request.
    let out = cache.update(&client, &sources, 2_000, false).await;
    assert_eq!(out[0].1, ListOutcome::Skipped);
    assert_eq!(server.count(), 1);

    // Loading from the cache never touches the network.
    let list = DangerCache::new(dir.0.join("danger")).load(&sources);
    assert_eq!(server.count(), 1);
    assert_eq!(list.len(), 2);
    assert!(bad(&list, "https://phish.test/"));
    assert!(!bad(&list, "https://fine.test/"));
}

#[tokio::test]
async fn danger_failed_download_keeps_cache_and_reports() {
    let server = Server::start().await;
    server.body("/a.txt", "evil.example\n", Some("\"d1\""));
    let dir = TempDir::new();
    let cache = DangerCache::new(dir.0.clone());
    let client = http_client().unwrap();
    let sources = vec![server.lists().remove(0)];
    cache.update(&client, &sources, 1_000, false).await;
    server.set("/a.txt", Route::Status(500));
    let out = cache
        .update(&client, &sources, 1_000 + 2 * DAY, false)
        .await;
    assert!(matches!(out[0].1, ListOutcome::Failed(_)));
    assert!(bad(&cache.load(&sources), "https://evil.example/"));
}
