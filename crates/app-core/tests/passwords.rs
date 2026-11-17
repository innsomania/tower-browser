//! Saved logins through the real actor with a mock engine and in-memory keys.
//! No test touches the system keychain.

mod common;

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use app_core::{
    AppError, Browser, BrowserConfig, BrowserHandle, Key, KeyStore, MemoryKeyStore, PasswordError,
    TabInfo, Url, ViewId,
};
use common::{TempDir, factory, offline};

const SITE: &str = "https://example.com/login";
const PASSWORD: &str = "Tr0ub4dor&3-plain-unique";

/// A memory key store that counts how often the key is requested.
struct Counting {
    inner: MemoryKeyStore,
    calls: Arc<AtomicUsize>,
}

impl KeyStore for Counting {
    fn load_or_create_key(&self) -> Result<Key, PasswordError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inner.load_or_create_key()
    }
}

async fn start_with(config: BrowserConfig) -> BrowserHandle {
    let log = Arc::new(Mutex::new(Vec::new()));
    Browser::start(config, factory(log, Arc::default()))
        .await
        .unwrap()
        .0
}

async fn start(dir: &TempDir) -> BrowserHandle {
    start_with(offline(dir.path().to_path_buf())).await
}

async fn normal_view(handle: &BrowserHandle) -> ViewId {
    handle.tabs().await.unwrap()[0].id.view()
}

async fn view_in_new_window(handle: &BrowserHandle, private: bool) -> ViewId {
    let window = handle.new_window(private).await.unwrap();
    let tab: TabInfo = handle
        .tabs()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.window == window)
        .unwrap();
    tab.id.view()
}

async fn protected_view(handle: &BrowserHandle) -> ViewId {
    let window = handle
        .new_protected_window(Url::parse("https://example.com/").unwrap())
        .await
        .unwrap();
    handle
        .tabs()
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.window == window)
        .unwrap()
        .id
        .view()
}

fn all_bytes(dir: &Path) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(all_bytes(&path));
        } else if let Ok(bytes) = std::fs::read(&path) {
            out.push(bytes);
        }
    }
    out
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[tokio::test]
async fn save_list_and_read_back_for_the_same_origin() {
    let dir = TempDir::new();
    let handle = start(&dir).await;
    let view = normal_view(&handle).await;

    assert!(
        handle
            .save_login(view, SITE, "ann", PASSWORD)
            .await
            .unwrap()
    );
    let list = handle
        .logins_for(view, "https://example.com/other/page?x=1")
        .await
        .unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].username, "ann");
    assert_eq!(
        handle
            .login_password(view, list[0].id, SITE)
            .await
            .unwrap()
            .as_deref(),
        Some(PASSWORD)
    );

    // The same origin and user name replace the password.
    assert!(
        handle
            .save_login(view, SITE, "ann", "second-password")
            .await
            .unwrap()
    );
    let list = handle.logins_for(view, SITE).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(
        handle
            .login_password(view, list[0].id, SITE)
            .await
            .unwrap()
            .as_deref(),
        Some("second-password")
    );

    let saved = handle.saved_logins().await.unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].origin, "https://example.com");
    assert_eq!(saved[0].username, "ann");
    handle.delete_login(saved[0].id).await.unwrap();
    assert!(handle.saved_logins().await.unwrap().is_empty());
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn another_origin_gets_nothing() {
    let dir = TempDir::new();
    let handle = start(&dir).await;
    let view = normal_view(&handle).await;
    handle
        .save_login(view, SITE, "ann", PASSWORD)
        .await
        .unwrap();
    let id = handle.logins_for(view, SITE).await.unwrap()[0].id;

    for other in [
        "https://evil.test/login",
        "https://example.com:8443/login",
        "https://sub.example.com/",
        "http://example.com/login",
        "file:///tmp/a.html",
        "about:blank",
    ] {
        assert!(
            handle.logins_for(view, other).await.unwrap().is_empty(),
            "{other}"
        );
        assert_eq!(
            handle.login_password(view, id, other).await.unwrap(),
            None,
            "{other}"
        );
    }
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn refused_addresses_and_empty_passwords_save_nothing() {
    let dir = TempDir::new();
    let handle = start(&dir).await;
    let view = normal_view(&handle).await;
    for url in [
        "http://example.com/",
        "file:///tmp/a.html",
        "data:text/html,hi",
        "about:blank",
    ] {
        assert!(!handle.save_login(view, url, "ann", PASSWORD).await.unwrap());
    }
    assert!(!handle.save_login(view, SITE, "ann", "").await.unwrap());
    // Plain http is fine on localhost.
    assert!(
        handle
            .save_login(view, "http://localhost:3000/", "dev", PASSWORD)
            .await
            .unwrap()
    );
    assert_eq!(handle.saved_logins().await.unwrap().len(), 1);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn private_window_can_fill_but_not_save() {
    let dir = TempDir::new();
    let handle = start(&dir).await;
    let normal = normal_view(&handle).await;
    handle
        .save_login(normal, SITE, "ann", PASSWORD)
        .await
        .unwrap();

    let private = view_in_new_window(&handle, true).await;
    assert!(
        !handle
            .save_login(private, SITE, "bob", "x-private")
            .await
            .unwrap()
    );
    let list = handle.logins_for(private, SITE).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].username, "ann");
    assert_eq!(
        handle
            .login_password(private, list[0].id, SITE)
            .await
            .unwrap()
            .as_deref(),
        Some(PASSWORD)
    );
    assert_eq!(handle.saved_logins().await.unwrap().len(), 1);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn protected_window_cannot_save_or_list() {
    let dir = TempDir::new();
    let handle = start(&dir).await;
    let normal = normal_view(&handle).await;
    handle
        .save_login(normal, SITE, "ann", PASSWORD)
        .await
        .unwrap();
    let id = handle.logins_for(normal, SITE).await.unwrap()[0].id;

    let protected = protected_view(&handle).await;
    assert!(
        !handle
            .save_login(protected, SITE, "bob", "x-protected")
            .await
            .unwrap()
    );
    assert!(handle.logins_for(protected, SITE).await.unwrap().is_empty());
    assert_eq!(
        handle.login_password(protected, id, SITE).await.unwrap(),
        None
    );
    assert_eq!(handle.saved_logins().await.unwrap().len(), 1);
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn unknown_view_is_an_error() {
    let dir = TempDir::new();
    let handle = start(&dir).await;
    let err = handle
        .save_login(ViewId(9_999), SITE, "ann", PASSWORD)
        .await;
    assert!(matches!(err, Err(AppError::Tab(_))));
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn rows_that_do_not_decrypt_are_skipped_not_fatal() {
    let dir = TempDir::new();
    let handle = start(&dir).await;
    let view = normal_view(&handle).await;
    handle
        .save_login(view, SITE, "ann", PASSWORD)
        .await
        .unwrap();
    handle.shutdown().await.unwrap();

    // Restart with another key, as after a reset keychain item.
    let handle = start(&dir).await;
    let view = normal_view(&handle).await;
    assert!(handle.logins_for(view, SITE).await.unwrap().is_empty());
    let saved = handle.saved_logins().await.unwrap();
    assert_eq!(saved.len(), 1, "the row stays so the user can delete it");
    assert_eq!(
        handle
            .login_password(view, saved[0].id, SITE)
            .await
            .unwrap(),
        None
    );
    // A new login with the new key still works next to the old row.
    assert!(handle.save_login(view, SITE, "bob", "fresh").await.unwrap());
    let list = handle.logins_for(view, SITE).await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].username, "bob");
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn key_is_loaded_lazily() {
    let dir = TempDir::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let store = Counting {
        inner: MemoryKeyStore::new(),
        calls: Arc::clone(&calls),
    };
    let handle =
        start_with(offline(dir.path().to_path_buf()).with_key_store(Arc::new(store))).await;
    let view = normal_view(&handle).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0, "not at start");
    assert!(handle.logins_for(view, SITE).await.unwrap().is_empty());
    assert!(handle.saved_logins().await.unwrap().is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 0, "not for an empty origin");
    handle
        .save_login(view, SITE, "ann", PASSWORD)
        .await
        .unwrap();
    handle.logins_for(view, SITE).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1, "once, then cached");
    handle.shutdown().await.unwrap();
}

#[tokio::test]
async fn database_file_never_holds_the_plain_password() {
    let dir = TempDir::new();
    let handle = start(&dir).await;
    let view = normal_view(&handle).await;
    handle
        .save_login(view, SITE, "ann", PASSWORD)
        .await
        .unwrap();
    // Read while the app is still running (the WAL may hold the row) and again
    // after shutdown.
    for _ in 0..2 {
        let files = all_bytes(dir.path());
        assert!(files.iter().any(|f| contains(f, b"example.com")));
        assert!(
            files.iter().all(|f| !contains(f, PASSWORD.as_bytes())),
            "plain password found on disk"
        );
        handle.shutdown().await.ok();
    }
}
