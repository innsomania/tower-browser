//! Importing from other browsers through the real actor. Sample files live in
//! temporary folders; the home folder is a temporary one, so no test reads a
//! real browser profile or the system keychain.

mod common;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use app_core::{
    AppError, Browser, BrowserHandle, ChromiumKind, ImportError, ImportReport, ImportSource,
    ImportWhat, Url, ViewId,
};
use common::{TempDir, factory, offline};

const BOOKMARKS: &str = r#"{"roots": {
  "bookmark_bar": {"name": "Bookmarks bar", "type": "folder", "children": [
    {"name": "Rust", "type": "url", "url": "https://www.rust-lang.org/"},
    {"name": "Dev", "type": "folder", "children": [
      {"name": "Docs", "type": "url", "url": "https://docs.rs/"}]},
    {"name": "Bad", "type": "url", "url": "javascript:alert(1)"}]},
  "other": {"name": "Other bookmarks", "type": "folder", "children": []}}}"#;

/// 2024-01-01T00:00:00Z in Chromium time.
const WEBKIT_2024: i64 = (1_704_067_200 + 11_644_473_600) * 1_000_000;
const PASSWORD: &str = "Imp0rted-plain-unique-pw";

fn chrome() -> ImportSource {
    ImportSource::Chromium(ChromiumKind::Chrome)
}

fn all() -> ImportWhat {
    ImportWhat {
        bookmarks: true,
        history: true,
        passwords: false,
    }
}

/// A fake home with a small Chrome profile.
fn fake_home(dir: &TempDir) -> PathBuf {
    let home = dir.path().join("home");
    let profile = home.join("Library/Application Support/Google/Chrome/Default");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::write(profile.join("Bookmarks"), BOOKMARKS).unwrap();
    let conn = rusqlite::Connection::open(profile.join("History")).unwrap();
    conn.execute_batch(
        "CREATE TABLE urls (id INTEGER PRIMARY KEY, url TEXT, title TEXT);
         CREATE TABLE visits (id INTEGER PRIMARY KEY, url INTEGER, visit_time INTEGER);
         INSERT INTO urls VALUES (1, 'https://a.example/', 'A'), (2, 'chrome://flags/', 'F');",
    )
    .unwrap();
    for (url, time) in [
        (1, WEBKIT_2024),
        (1, WEBKIT_2024 + 60_000_000),
        (2, WEBKIT_2024),
    ] {
        conn.execute(
            "INSERT INTO visits(url, visit_time) VALUES (?1, ?2)",
            rusqlite::params![url, time],
        )
        .unwrap();
    }
    home
}

async fn start(dir: &TempDir, home: &Path) -> BrowserHandle {
    let config = offline(dir.path().join("profile")).with_home_dir(home.to_path_buf());
    let log = Arc::new(Mutex::new(Vec::new()));
    Browser::start(config, factory(log, Arc::default()))
        .await
        .unwrap()
        .0
}

async fn normal_view(handle: &BrowserHandle) -> ViewId {
    handle.tabs().await.unwrap()[0].id.view()
}

async fn window_view(handle: &BrowserHandle, window: app_core::WindowId) -> ViewId {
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

#[tokio::test]
async fn sources_are_the_browsers_found_in_the_home_folder() {
    let dir = TempDir::new();
    let home = fake_home(&dir);
    let handle = start(&dir, &home).await;
    assert_eq!(handle.import_sources().await, vec![chrome()]);
}

#[tokio::test]
async fn importing_twice_adds_no_duplicates_and_keeps_the_folder_tree() {
    let dir = TempDir::new();
    let home = fake_home(&dir);
    let handle = start(&dir, &home).await;
    let view = normal_view(&handle).await;
    // A bookmark the user already has: it must not be imported again.
    handle
        .add_bookmark("Mine", &Url::parse("https://docs.rs/").unwrap())
        .await
        .unwrap();

    let first = handle.import(view, chrome(), all()).await.unwrap();
    assert_eq!(
        first,
        ImportReport {
            bookmarks: 1,
            history: 2,
            passwords: 0,
            passwords_updated: 0,
            // javascript: bookmark, chrome:// visit, docs.rs already bookmarked.
            skipped: 3,
        }
    );
    let second = handle.import(view, chrome(), all()).await.unwrap();
    assert_eq!((second.bookmarks, second.history), (0, 0));
    assert_eq!(handle.bookmarks().await.unwrap().len(), 2);

    // History times are the originals (Unix ms), newest first.
    let history = handle.recent_history(10, 0).await.unwrap();
    let a = history
        .iter()
        .find(|e| e.url.host_str() == Some("a.example"))
        .unwrap();
    assert_eq!(a.title, "A");
    assert_eq!(a.visit_count, 2);
    assert_eq!(a.last_visit, 1_704_067_260_000);

    handle.shutdown().await.unwrap();
    let (storage, _) = core_storage::Storage::open(&dir.path().join("profile/oxira.db")).unwrap();
    let roots = storage.children(None).unwrap();
    let folder = roots
        .iter()
        .find(|b| b.title == "Imported from Chrome")
        .expect("import folder");
    assert_eq!(
        roots
            .iter()
            .filter(|b| b.title == "Imported from Chrome")
            .count(),
        1
    );
    let bar = &storage.children(Some(folder.id)).unwrap()[0];
    assert_eq!(bar.title, "Bookmarks bar");
    let in_bar: Vec<String> = storage
        .children(Some(bar.id))
        .unwrap()
        .into_iter()
        .map(|b| b.title)
        .collect();
    // docs.rs is skipped (already bookmarked), so "Dev" is never created.
    assert_eq!(in_bar, vec!["Rust".to_owned()]);
}

#[tokio::test]
async fn nested_folders_are_created_below_the_import_folder() {
    let dir = TempDir::new();
    let home = fake_home(&dir);
    let handle = start(&dir, &home).await;
    let view = normal_view(&handle).await;
    handle.import(view, chrome(), all()).await.unwrap();
    handle.shutdown().await.unwrap();
    let (storage, _) = core_storage::Storage::open(&dir.path().join("profile/oxira.db")).unwrap();
    let root = &storage.children(None).unwrap()[0];
    assert_eq!(root.title, "Imported from Chrome");
    let bar = &storage.children(Some(root.id)).unwrap()[0];
    let dev = storage
        .children(Some(bar.id))
        .unwrap()
        .into_iter()
        .find(|b| b.title == "Dev")
        .unwrap();
    let docs = storage.children(Some(dev.id)).unwrap();
    assert_eq!(docs[0].url.as_ref().unwrap().as_str(), "https://docs.rs/");
}

fn write_csv(dir: &TempDir, text: &str) -> ImportSource {
    let file = dir.path().join("passwords.csv");
    std::fs::write(&file, text).unwrap();
    ImportSource::PasswordCsv(file)
}

fn passwords_only() -> ImportWhat {
    ImportWhat {
        bookmarks: false,
        history: false,
        passwords: true,
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn files_in(dir: &Path, out: &mut Vec<Vec<u8>>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files_in(&path, out);
        } else if let Ok(bytes) = std::fs::read(&path) {
            out.push(bytes);
        }
    }
}

#[tokio::test]
async fn csv_passwords_are_sealed_and_an_existing_login_is_updated() {
    let dir = TempDir::new();
    let home = fake_home(&dir);
    let handle = start(&dir, &home).await;
    let view = normal_view(&handle).await;
    let site = "https://example.com/login";
    assert!(
        handle
            .save_login(view, site, "ann", "old-password")
            .await
            .unwrap()
    );

    let csv = write_csv(
        &dir,
        &format!(
            "name,url,username,password,note\n\
             Ex,{site},ann,{PASSWORD},\n\
             New,https://new.example/,bob,other-pw-value,\n\
             No,android://app,x,y,\n\
             Empty,https://e.example/,z,,\n"
        ),
    );
    let report = handle
        .import(view, csv.clone(), passwords_only())
        .await
        .unwrap();
    assert_eq!(
        report,
        ImportReport {
            bookmarks: 0,
            history: 0,
            passwords: 1,
            passwords_updated: 1,
            skipped: 2,
        }
    );
    let saved = handle.saved_logins().await.unwrap();
    assert_eq!(saved.len(), 2);
    let ann = handle.logins_for(view, site).await.unwrap();
    assert_eq!(
        handle
            .login_password(view, ann[0].id, site)
            .await
            .unwrap()
            .as_deref(),
        Some(PASSWORD)
    );

    // The same file again: nothing changes (same passwords are left alone).
    let again = handle.import(view, csv, passwords_only()).await.unwrap();
    assert_eq!(
        (again.passwords, again.passwords_updated, again.skipped),
        (0, 0, 4)
    );
    handle.shutdown().await.unwrap();

    // No plain password anywhere in the profile folder.
    let mut files = Vec::new();
    files_in(&dir.path().join("profile"), &mut files);
    assert!(!files.is_empty());
    for bytes in &files {
        assert!(!contains(bytes, PASSWORD.as_bytes()));
        assert!(!contains(bytes, b"other-pw-value"));
    }
}

#[tokio::test]
async fn private_and_protected_windows_refuse_to_import() {
    let dir = TempDir::new();
    let home = fake_home(&dir);
    let handle = start(&dir, &home).await;
    let private = handle.new_window(true).await.unwrap();
    let protected = handle
        .new_protected_window(Url::parse("https://example.com/").unwrap())
        .await
        .unwrap();
    for window in [private, protected] {
        let view = window_view(&handle, window).await;
        let err = handle.import(view, chrome(), all()).await.unwrap_err();
        assert!(matches!(err, AppError::ImportRefused), "{err:?}");
    }
    assert!(handle.bookmarks().await.unwrap().is_empty());
    assert!(handle.recent_history(10, 0).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_missing_profile_is_an_error_and_writes_nothing() {
    let dir = TempDir::new();
    let home = fake_home(&dir);
    let handle = start(&dir, &home).await;
    let view = normal_view(&handle).await;
    let err = handle
        .import(view, ImportSource::Chromium(ChromiumKind::Edge), all())
        .await
        .unwrap_err();
    assert!(
        matches!(err, AppError::Import(ImportError::NotFound(_))),
        "{err:?}"
    );
    let err = handle
        .import(view, ImportSource::Firefox, all())
        .await
        .unwrap_err();
    assert!(
        matches!(err, AppError::Import(ImportError::NotFound(_))),
        "{err:?}"
    );
    assert!(handle.bookmarks().await.unwrap().is_empty());
}

#[tokio::test]
async fn an_unknown_view_is_refused() {
    let dir = TempDir::new();
    let home = fake_home(&dir);
    let handle = start(&dir, &home).await;
    let err = handle
        .import(ViewId(987_654), chrome(), all())
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::Tab(_)), "{err:?}");
}
