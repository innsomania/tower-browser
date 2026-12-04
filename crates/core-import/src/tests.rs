//! Tests on sample files built in temporary directories. Nothing here reads a
//! real browser profile.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use plist::{Dictionary, Value};
use rusqlite::Connection;

use crate::{
    ChromiumKind, ImportError, ImportedLogin, Source, chromium, csv_passwords, detect, firefox,
    read_bookmarks, read_history, read_logins, safari,
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "tower-import-test-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

// ---- Chromium ----

const CHROME_BOOKMARKS: &str = r#"{
  "checksum": "x",
  "roots": {
    "bookmark_bar": {"name": "Bookmarks bar", "type": "folder", "children": [
      {"name": "Rust", "type": "url", "url": "https://www.rust-lang.org/"},
      {"name": "Dev", "type": "folder", "children": [
        {"name": "Docs é😀", "type": "url", "url": "https://docs.rs/"},
        {"name": "Deep", "type": "folder", "children": [
          {"name": "Crates", "type": "url", "url": "http://crates.io/"}
        ]}
      ]},
      {"name": "Script", "type": "url", "url": "javascript:alert(1)"},
      {"name": "Settings", "type": "url", "url": "chrome://settings"}
    ]},
    "other": {"name": "Other bookmarks", "type": "folder", "children": [
      {"name": "Later", "type": "url", "url": "https://example.com/later"}
    ]},
    "synced": {"name": "Mobile bookmarks", "type": "folder", "children": []}
  },
  "version": 1
}"#;

#[test]
fn chromium_bookmarks_keep_nested_folders_and_skip_non_web() {
    let got = chromium::parse_bookmarks(CHROME_BOOKMARKS.as_bytes()).unwrap();
    assert_eq!(got.skipped, 2);
    let rows: Vec<(&str, &str, Vec<&str>)> = got
        .items
        .iter()
        .map(|b| {
            (
                b.title.as_str(),
                b.url.as_str(),
                b.folder_path.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            ("Rust", "https://www.rust-lang.org/", vec!["Bookmarks bar"]),
            ("Docs é😀", "https://docs.rs/", vec!["Bookmarks bar", "Dev"]),
            (
                "Crates",
                "http://crates.io/",
                vec!["Bookmarks bar", "Dev", "Deep"]
            ),
            (
                "Later",
                "https://example.com/later",
                vec!["Other bookmarks"]
            ),
        ]
    );
}

#[test]
fn chromium_bookmarks_reject_garbage() {
    assert!(matches!(
        chromium::parse_bookmarks(b"{not json"),
        Err(ImportError::Format(_))
    ));
    assert!(matches!(
        chromium::parse_bookmarks(b"{}"),
        Err(ImportError::Format(_))
    ));
}

fn chromium_history_db(path: &Path, rows: &[(&str, &str, i64)]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "CREATE TABLE urls (id INTEGER PRIMARY KEY, url LONGVARCHAR, title LONGVARCHAR);
         CREATE TABLE visits (id INTEGER PRIMARY KEY, url INTEGER, visit_time INTEGER);",
    )
    .unwrap();
    for (i, (url, title, time)) in rows.iter().enumerate() {
        let id = i64::try_from(i).unwrap() + 1;
        conn.execute(
            "INSERT INTO urls(id, url, title) VALUES (?1, ?2, ?3)",
            rusqlite::params![id, url, title],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO visits(url, visit_time) VALUES (?1, ?2)",
            rusqlite::params![id, time],
        )
        .unwrap();
    }
}

/// 2024-01-01T00:00:00Z as Chromium time (microseconds since 1601).
const WEBKIT_2024: i64 = (1_704_067_200 + 11_644_473_600) * 1_000_000;

#[test]
fn chromium_history_converts_the_1601_epoch_and_skips_non_web() {
    let dir = TempDir::new();
    let db = dir.path().join("History");
    chromium_history_db(
        &db,
        &[
            ("https://a.example/", "A", WEBKIT_2024),
            ("chrome://version/", "V", WEBKIT_2024 + 1_000_000),
            ("https://b.example/", "B", WEBKIT_2024 + 2_000_000),
        ],
    );
    let got = chromium::history(&db, 100).unwrap();
    assert_eq!(got.skipped, 1);
    assert_eq!(got.items.len(), 2);
    // Newest first.
    assert_eq!(got.items[0].url, "https://b.example/");
    assert_eq!(got.items[0].at_unix, 1_704_067_202);
    assert_eq!(got.items[1].title, "A");
    assert_eq!(got.items[1].at_unix, 1_704_067_200);
    assert_eq!(chromium::webkit_to_unix(11_644_473_600 * 1_000_000), 0);
}

#[test]
fn chromium_history_keeps_only_the_newest_visits_up_to_the_cap() {
    let dir = TempDir::new();
    let db = dir.path().join("History");
    let urls: Vec<String> = (0..10).map(|i| format!("https://s{i}.example/")).collect();
    let rows: Vec<(&str, &str, i64)> = urls
        .iter()
        .enumerate()
        .map(|(i, u)| {
            (
                u.as_str(),
                "t",
                WEBKIT_2024 + i64::try_from(i).unwrap() * 1_000_000,
            )
        })
        .collect();
    chromium_history_db(&db, &rows);
    let got = chromium::history(&db, 3).unwrap();
    let urls: Vec<&str> = got.items.iter().map(|v| v.url.as_str()).collect();
    assert_eq!(
        urls,
        [
            "https://s9.example/",
            "https://s8.example/",
            "https://s7.example/"
        ]
    );
}

#[test]
fn missing_database_is_an_error_not_a_panic() {
    let dir = TempDir::new();
    assert!(matches!(
        chromium::history(&dir.path().join("History"), 10),
        Err(ImportError::NotFound(_))
    ));
}

#[test]
fn broken_database_is_an_error_not_a_panic() {
    let dir = TempDir::new();
    let db = dir.path().join("History");
    write(
        &db,
        "this is not a sqlite file, just text padding padding padding",
    );
    assert!(matches!(
        chromium::history(&db, 10),
        Err(ImportError::Database(_))
    ));
    // A valid database without the expected tables.
    let other = dir.path().join("Other");
    Connection::open(&other)
        .unwrap()
        .execute_batch("CREATE TABLE x (a)")
        .unwrap();
    assert!(matches!(
        chromium::history(&other, 10),
        Err(ImportError::Database(_))
    ));
}

#[test]
fn a_database_held_open_by_another_writer_still_reads() {
    let dir = TempDir::new();
    let db = dir.path().join("History");
    chromium_history_db(&db, &[("https://a.example/", "A", WEBKIT_2024)]);
    // Simulate the browser holding the file with an open write transaction.
    let holder = Connection::open(&db).unwrap();
    holder.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let got = chromium::history(&db, 10).unwrap();
    assert_eq!(got.items.len(), 1);
    holder.execute_batch("ROLLBACK").unwrap();
}

// ---- Safari ----

fn dict(pairs: Vec<(&str, Value)>) -> Value {
    let mut d = Dictionary::new();
    for (k, v) in pairs {
        d.insert(k.to_owned(), v);
    }
    Value::Dictionary(d)
}

fn s(text: &str) -> Value {
    Value::String(text.to_owned())
}

fn leaf(title: &str, url: &str) -> Value {
    dict(vec![
        ("WebBookmarkType", s("WebBookmarkTypeLeaf")),
        ("URLString", s(url)),
        ("URIDictionary", dict(vec![("title", s(title))])),
    ])
}

fn list(title: &str, children: Vec<Value>) -> Value {
    dict(vec![
        ("WebBookmarkType", s("WebBookmarkTypeList")),
        ("Title", s(title)),
        ("Children", Value::Array(children)),
    ])
}

fn safari_plist(path: &Path) {
    let root = list(
        "",
        vec![
            dict(vec![
                ("WebBookmarkType", s("WebBookmarkTypeProxy")),
                ("Title", s("History")),
            ]),
            list(
                "BookmarksBar",
                vec![
                    leaf("Apple", "https://www.apple.com/"),
                    list("News", vec![leaf("BBC", "https://www.bbc.com/")]),
                    leaf("Bad", "file:///etc/passwd"),
                ],
            ),
            list("BookmarksMenu", vec![]),
            list(
                "com.apple.ReadingList",
                vec![leaf("Saved", "https://saved.example/")],
            ),
        ],
    );
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    root.to_file_binary(path).unwrap();
}

#[test]
fn safari_binary_plist_skips_reading_list_and_history_proxy() {
    let dir = TempDir::new();
    let file = dir.path().join("Bookmarks.plist");
    safari_plist(&file);
    let got = safari::bookmarks(&file).unwrap();
    assert_eq!(got.skipped, 1);
    let rows: Vec<(&str, Vec<&str>)> = got
        .items
        .iter()
        .map(|b| {
            (
                b.url.as_str(),
                b.folder_path.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            ("https://www.apple.com/", vec!["Favorites"]),
            ("https://www.bbc.com/", vec!["Favorites", "News"]),
        ]
    );
    assert_eq!(got.items[0].title, "Apple");
}

#[test]
fn safari_history_converts_the_2001_epoch() {
    let dir = TempDir::new();
    let db = dir.path().join("History.db");
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TABLE history_items (id INTEGER PRIMARY KEY, url TEXT);
         CREATE TABLE history_visits (id INTEGER PRIMARY KEY, history_item INTEGER,
                                      visit_time REAL, title TEXT);
         INSERT INTO history_items VALUES (1, 'https://a.example/'), (2, 'about:blank');
         INSERT INTO history_visits(history_item, visit_time, title) VALUES
           (1, 725760000.5, 'A page'), (2, 725760100.0, NULL), (1, 725759900.0, NULL);",
    )
    .unwrap();
    drop(conn);
    let got = safari::history(&db, 100).unwrap();
    assert_eq!(got.skipped, 1);
    assert_eq!(got.items.len(), 2);
    // 725_760_000 s after 2001-01-01 is 2024-01-01T00:00:00Z.
    assert_eq!(got.items[0].at_unix, 1_704_067_200);
    assert_eq!(got.items[0].title, "A page");
    assert_eq!(got.items[1].at_unix, 1_704_067_100);
    assert_eq!(got.items[1].title, "");
}

#[test]
fn a_protected_safari_file_needs_full_disk_access() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new();
    let file = dir.path().join("Bookmarks.plist");
    safari_plist(&file);
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::File::open(&file).is_ok() {
        // Running with rights that ignore file modes (root): nothing to check.
        return;
    }
    assert_eq!(
        safari::bookmarks(&file).unwrap_err(),
        ImportError::NeedsFullDiskAccess
    );
    let db = dir.path().join("History.db");
    std::fs::write(&db, "x").unwrap();
    std::fs::set_permissions(&db, std::fs::Permissions::from_mode(0o000)).unwrap();
    assert_eq!(
        safari::history(&db, 10).unwrap_err(),
        ImportError::NeedsFullDiskAccess
    );
}

// ---- Firefox ----

fn places_db(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "CREATE TABLE moz_places (id INTEGER PRIMARY KEY, url TEXT, title TEXT);
         CREATE TABLE moz_historyvisits (id INTEGER PRIMARY KEY, place_id INTEGER, visit_date INTEGER);
         CREATE TABLE moz_bookmarks (id INTEGER PRIMARY KEY, type INTEGER, fk INTEGER,
                                     parent INTEGER, position INTEGER, title TEXT, guid TEXT);
         INSERT INTO moz_places VALUES
           (1, 'https://mozilla.org/', 'Mozilla'),
           (2, 'place:type=6&sort=14', NULL),
           (3, 'https://example.org/deep', 'Deep');
         INSERT INTO moz_historyvisits(place_id, visit_date) VALUES
           (1, 1704067200000000), (2, 1704067300000000), (3, 1704067250000000);
         INSERT INTO moz_bookmarks VALUES
           (1, 2, NULL, 0, 0, '', 'root________'),
           (2, 2, NULL, 1, 0, 'menu', 'menu________'),
           (3, 2, NULL, 1, 1, 'toolbar', 'toolbar_____'),
           (4, 2, NULL, 1, 2, 'unfiled', 'unfiled_____'),
           (5, 1, 1, 3, 0, 'Mozilla', 'a'),
           (6, 2, NULL, 3, 1, 'Work', 'b'),
           (7, 1, 3, 6, 0, 'Deep', 'c'),
           (8, 1, 2, 3, 2, 'Smart', 'd'),
           (9, 3, NULL, 3, 3, NULL, 'e');",
    )
    .unwrap();
}

#[test]
fn firefox_places_bookmark_tree_and_visits() {
    let dir = TempDir::new();
    let db = dir.path().join("places.sqlite");
    places_db(&db);
    let bm = firefox::bookmarks(&db).unwrap();
    assert_eq!(bm.skipped, 1);
    let rows: Vec<(&str, Vec<&str>)> = bm
        .items
        .iter()
        .map(|b| {
            (
                b.title.as_str(),
                b.folder_path.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            ("Mozilla", vec!["Bookmarks Toolbar"]),
            ("Deep", vec!["Bookmarks Toolbar", "Work"]),
        ]
    );
    let hist = firefox::history(&db, 100).unwrap();
    assert_eq!(hist.skipped, 1);
    assert_eq!(hist.items.len(), 2);
    assert_eq!(hist.items[0].url, "https://example.org/deep");
    assert_eq!(hist.items[0].at_unix, 1_704_067_250);
    assert_eq!(hist.items[1].title, "Mozilla");
    assert_eq!(firefox::history(&db, 1).unwrap().items.len(), 1);
}

#[test]
fn firefox_profile_is_found_through_profiles_ini() {
    let ini = "[Profile0]\nName=old\nIsRelative=1\nPath=Profiles/old.default\n\n\
               [Profile1]\nName=main\nIsRelative=1\nPath=Profiles/main.release\nDefault=1\n\n\
               [General]\nStartWithLastProfile=1\n";
    let home = TempDir::new();
    let root = home.path().join("Library/Application Support/Firefox");
    write(&root.join("profiles.ini"), ini);
    assert_eq!(
        firefox::profile_dir(home.path()).unwrap(),
        root.join("Profiles/main.release")
    );
    // An install default wins over a profile marked default.
    let ini2 = format!("{ini}[Install4F96D1932A9F858E]\nDefault=Profiles/old.default\nLocked=1\n");
    write(&root.join("profiles.ini"), &ini2);
    assert_eq!(
        firefox::profile_dir(home.path()).unwrap(),
        root.join("Profiles/old.default")
    );
    // Neither: the first profile.
    write(
        &root.join("profiles.ini"),
        "[Profile0]\nPath=Profiles/first\n[Profile1]\nPath=Profiles/second\n",
    );
    assert_eq!(
        firefox::profile_dir(home.path()).unwrap(),
        root.join("Profiles/first")
    );
}

// ---- detect and the public readers ----

#[test]
fn detect_lists_only_installed_sources_on_a_fake_home() {
    let home = TempDir::new();
    assert!(detect(home.path()).is_empty());
    let support = home.path().join("Library/Application Support");
    std::fs::create_dir_all(support.join("Google/Chrome/Default")).unwrap();
    std::fs::create_dir_all(support.join("BraveSoftware/Brave-Browser/Default")).unwrap();
    std::fs::create_dir_all(support.join("Arc/User Data/Default")).unwrap();
    std::fs::create_dir_all(home.path().join("Library/Safari")).unwrap();
    write(
        &support.join("Firefox/profiles.ini"),
        "[Profile0]\nPath=Profiles/x.default\nDefault=1\n",
    );
    // Firefox listed in profiles.ini but its folder is missing: not installed.
    assert_eq!(
        detect(home.path()),
        vec![
            Source::Chromium(ChromiumKind::Chrome),
            Source::Chromium(ChromiumKind::Brave),
            Source::Chromium(ChromiumKind::Arc),
            Source::Safari,
        ]
    );
    std::fs::create_dir_all(support.join("Firefox/Profiles/x.default")).unwrap();
    let all = detect(home.path());
    assert_eq!(all.last(), Some(&Source::Firefox));
    assert!(!all.iter().any(|s| matches!(s, Source::PasswordCsv(_))));
}

#[test]
fn public_readers_use_the_known_paths_of_each_source() {
    let home = TempDir::new();
    let support = home.path().join("Library/Application Support");
    write(
        &support.join("Google/Chrome/Default/Bookmarks"),
        CHROME_BOOKMARKS,
    );
    chromium_history_db(
        &support.join("Google/Chrome/Default/History"),
        &[("https://a.example/", "A", WEBKIT_2024)],
    );
    let chrome = Source::Chromium(ChromiumKind::Chrome);
    assert_eq!(read_bookmarks(&chrome, home.path()).unwrap().items.len(), 4);
    assert_eq!(read_history(&chrome, home.path()).unwrap().items.len(), 1);
    // Not installed: an error, not a panic.
    assert!(matches!(
        read_bookmarks(&Source::Chromium(ChromiumKind::Edge), home.path()),
        Err(ImportError::NotFound(_))
    ));
    assert!(matches!(
        read_bookmarks(&Source::Firefox, home.path()),
        Err(ImportError::NotFound(_))
    ));
    // A password CSV has no bookmarks or history; other sources have no logins.
    let csv = Source::PasswordCsv(home.path().join("p.csv"));
    assert_eq!(
        read_bookmarks(&csv, home.path()),
        Err(ImportError::Unsupported)
    );
    assert_eq!(
        read_history(&csv, home.path()),
        Err(ImportError::Unsupported)
    );
    assert_eq!(read_logins(&chrome), Err(ImportError::Unsupported));
}

// ---- Password CSV ----

fn parse_csv(text: &str) -> crate::Imported<ImportedLogin> {
    csv_passwords::parse(text.as_bytes()).unwrap()
}

fn triples(got: &crate::Imported<ImportedLogin>) -> Vec<(&str, &str, &str)> {
    got.items
        .iter()
        .map(|l| (l.url.as_str(), l.username.as_str(), l.password.as_str()))
        .collect()
}

#[test]
fn csv_chrome_header() {
    let got = parse_csv(
        "name,url,username,password,note\n\
         Example,https://example.com/login,ann,pw1,\n\
         Site,https://a.example/,bob,\"p,w\"\"2\",\"multi\nline note\"\n",
    );
    assert_eq!(
        triples(&got),
        vec![
            ("https://example.com/login", "ann", "pw1"),
            ("https://a.example/", "bob", "p,w\"2"),
        ]
    );
    assert_eq!(got.skipped, 0);
}

#[test]
fn csv_safari_header_is_case_insensitive() {
    let got = parse_csv(
        "Title,URL,Username,Password,Notes,OTPAuth\n\
         Ex,https://example.com,ann,secret,,\n",
    );
    assert_eq!(
        triples(&got),
        vec![("https://example.com/", "ann", "secret")]
    );
}

#[test]
fn csv_firefox_header_and_bom() {
    let got = parse_csv(
        "\u{feff}\"url\",\"username\",\"password\",\"httpRealm\",\"formActionOrigin\",\"guid\"\n\
         \"https://mozilla.org\",\"zed\",\"pw\",\"\",\"https://mozilla.org\",\"{g}\"\n",
    );
    assert_eq!(triples(&got), vec![("https://mozilla.org/", "zed", "pw")]);
}

#[test]
fn csv_missing_username_column_and_skipped_rows() {
    let got = parse_csv(
        "url,password\n\
         https://a.example/,pw\n\
         ,pw-without-url\n\
         https://b.example/,\n\
         android://hash@com.app,pw\n\
         javascript:alert(1),pw\n\
         short\n",
    );
    assert_eq!(triples(&got), vec![("https://a.example/", "", "pw")]);
    assert_eq!(got.skipped, 5);
}

#[test]
fn csv_without_url_or_password_column_is_a_format_error() {
    assert!(matches!(
        csv_passwords::parse("name,username\nx,y\n".as_bytes()),
        Err(ImportError::Format(_))
    ));
    assert!(matches!(
        csv_passwords::parse("".as_bytes()),
        Err(ImportError::Format(_))
    ));
}

#[test]
fn csv_file_reader_and_missing_file() {
    let dir = TempDir::new();
    let file = dir.path().join("p.csv");
    write(&file, "url,username,password\nhttps://a.example/,u,p\n");
    let got = read_logins(&Source::PasswordCsv(file)).unwrap();
    assert_eq!(got.items.len(), 1);
    assert!(matches!(
        read_logins(&Source::PasswordCsv(dir.path().join("none.csv"))),
        Err(ImportError::NotFound(_))
    ));
}

#[test]
fn imported_login_debug_hides_the_password() {
    let login = ImportedLogin {
        url: "https://a.example/".into(),
        username: "u".into(),
        password: "very-secret-value".into(),
    };
    let text = format!("{login:?}");
    assert!(!text.contains("very-secret-value"));
    assert!(text.contains("<hidden>"));
}
