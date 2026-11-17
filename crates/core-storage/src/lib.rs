//! SQLite-backed history, bookmarks and session storage.
//!
//! The API is synchronous; callers pass timestamps (Unix milliseconds) in,
//! so behaviour is deterministic. The only clock read is the backup name of a
//! corrupt database file.

mod bookmarks;
mod downloads;
mod history;
mod logins;
mod session;
mod settings;
mod site_permissions;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, ErrorCode};
use thiserror::Error;

pub use bookmarks::{Bookmark, BookmarkId, BookmarkKind};
pub use downloads::{DownloadRecord, DownloadState, NewDownload};
pub use history::HistoryEntry;
pub use logins::{LoginRow, LoginSummaryRow};
pub use site_permissions::SitePermissionRow;

/// Errors returned by [`Storage`].
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum StorageError {
    /// An error from SQLite.
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    /// A filesystem error.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    /// The database was written by a newer version of the application.
    #[error("database schema version {0} is newer than this build supports")]
    TooNew(i64),
    /// The referenced row does not exist.
    #[error("not found")]
    NotFound,
    /// A path is not valid UTF-8 and cannot be stored.
    #[error("path is not valid UTF-8")]
    InvalidPath,
    /// The parent is missing or is not a folder.
    #[error("invalid parent")]
    InvalidParent,
    /// A folder cannot be moved into itself or one of its descendants.
    #[error("invalid move")]
    InvalidMove,
}

/// What happened while opening a database file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OpenReport {
    /// Path the corrupt database was moved to, if recovery was needed.
    pub recovered_from: Option<PathBuf>,
}

/// Handle to the on-disk (or in-memory) database.
#[derive(Debug)]
pub struct Storage {
    pub(crate) conn: Connection,
}

const MIGRATIONS: &[&str] = &[
    include_str!("migrations/v1.sql"),
    include_str!("migrations/v2.sql"),
    include_str!("migrations/v3.sql"),
    include_str!("migrations/v4.sql"),
    include_str!("migrations/v5.sql"),
    include_str!("migrations/v6.sql"),
];

fn schema_version() -> i64 {
    i64::try_from(MIGRATIONS.len()).unwrap_or(i64::MAX)
}

fn is_corruption(err: &StorageError) -> bool {
    matches!(
        err,
        StorageError::Sqlite(rusqlite::Error::SqliteFailure(f, _))
            if matches!(f.code, ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
    )
}

fn user_version(conn: &Connection) -> Result<i64, StorageError> {
    Ok(conn.pragma_query_value(None, "user_version", |r| r.get(0))?)
}

fn migrate(conn: &mut Connection) -> Result<(), StorageError> {
    let current = user_version(conn)?;
    if current > schema_version() {
        return Err(StorageError::TooNew(current));
    }
    let done = usize::try_from(current).unwrap_or(0);
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(done) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(
            None,
            "user_version",
            i64::try_from(i + 1).unwrap_or(i64::MAX),
        )?;
        tx.commit()?;
    }
    Ok(())
}

fn try_open(path: &Path) -> Result<Connection, StorageError> {
    let mut conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    // Version check first so a too-new database is never modified.
    if user_version(&conn)? > schema_version() {
        return Err(StorageError::TooNew(user_version(&conn)?));
    }
    conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get::<_, String>(0))?;
    conn.pragma_update(None, "foreign_keys", true)?;
    let check: String = conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    if check != "ok" {
        return Err(StorageError::Sqlite(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
            Some(check),
        )));
    }
    migrate(&mut conn)?;
    Ok(conn)
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s: OsString = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Moves the database and its `-wal`/`-shm` files aside; returns the backup path.
fn quarantine(path: &Path) -> Result<PathBuf, StorageError> {
    let tag = format!(".corrupt-{}", now_ms());
    let backup = with_suffix(path, &tag);
    std::fs::rename(path, &backup)?;
    for side in ["-wal", "-shm"] {
        let from = with_suffix(path, side);
        if from.exists() {
            std::fs::rename(&from, with_suffix(&backup, side))?;
        }
    }
    Ok(backup)
}

impl Storage {
    /// Opens (creating if needed) the database at `path`, migrating it.
    ///
    /// A corrupt file is renamed to `<file>.corrupt-<unix_ms>` and replaced by a
    /// fresh database; the backup path is reported in [`OpenReport`].
    pub fn open(path: &Path) -> Result<(Storage, OpenReport), StorageError> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        match try_open(path) {
            Ok(conn) => Ok((Storage { conn }, OpenReport::default())),
            Err(err) if is_corruption(&err) => {
                let backup = quarantine(path)?;
                let conn = try_open(path)?;
                Ok((
                    Storage { conn },
                    OpenReport {
                        recovered_from: Some(backup),
                    },
                ))
            }
            Err(err) => Err(err),
        }
    }

    /// Opens a fresh in-memory database.
    pub fn open_in_memory() -> Result<Storage, StorageError> {
        let mut conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "foreign_keys", true)?;
        migrate(&mut conn)?;
        Ok(Storage { conn })
    }
}

#[cfg(test)]
pub(crate) mod testutil {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    /// Unique temp directory removed on drop.
    pub struct TempDir(PathBuf);

    impl TempDir {
        pub fn new() -> Self {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("oxira-storage-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("create temp dir");
            TempDir(dir)
        }
        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::TempDir;
    use super::*;

    fn version(s: &Storage) -> i64 {
        user_version(&s.conn).unwrap()
    }

    #[test]
    fn migrates_fresh_file_and_reopen_is_idempotent() {
        let dir = TempDir::new();
        let db = dir.path().join("o.db");
        let (s, report) = Storage::open(&db).unwrap();
        assert_eq!(report, OpenReport::default());
        assert_eq!(version(&s), schema_version());
        drop(s);
        let (s, report) = Storage::open(&db).unwrap();
        assert!(report.recovered_from.is_none());
        assert_eq!(version(&s), schema_version());
    }

    #[test]
    fn v1_database_upgrades_to_latest_keeping_data() {
        let dir = TempDir::new();
        let db = dir.path().join("o.db");
        {
            let c = Connection::open(&db).unwrap();
            c.execute_batch(MIGRATIONS[0]).unwrap();
            c.pragma_update(None, "user_version", 1).unwrap();
            c.execute(
                "INSERT INTO urls(url, title) VALUES ('https://a.test/', 'A')",
                [],
            )
            .unwrap();
        }
        let (s, report) = Storage::open(&db).unwrap();
        assert!(report.recovered_from.is_none());
        assert_eq!(version(&s), 6);
        let n: i64 = s
            .conn
            .query_row("SELECT count(*) FROM urls", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
        s.set_setting("k", "v").unwrap();
        assert_eq!(s.get_setting("k").unwrap().as_deref(), Some("v"));
    }

    #[test]
    fn v2_database_upgrades_to_latest_keeping_history_and_settings() {
        let dir = TempDir::new();
        let db = dir.path().join("o.db");
        {
            let c = Connection::open(&db).unwrap();
            c.execute_batch(MIGRATIONS[0]).unwrap();
            c.execute_batch(MIGRATIONS[1]).unwrap();
            c.pragma_update(None, "user_version", 2).unwrap();
            c.execute(
                "INSERT INTO urls(url, title) VALUES ('https://a.test/', 'A')",
                [],
            )
            .unwrap();
            c.execute("INSERT INTO settings(key, value) VALUES ('k', 'v')", [])
                .unwrap();
        }
        let (s, report) = Storage::open(&db).unwrap();
        assert!(report.recovered_from.is_none());
        assert_eq!(version(&s), 6);
        let n: i64 = s
            .conn
            .query_row("SELECT count(*) FROM urls", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
        assert_eq!(s.get_setting("k").unwrap().as_deref(), Some("v"));
        assert!(s.list_downloads(10).unwrap().is_empty());
    }

    #[test]
    fn too_new_boundary_with_six_migrations() {
        assert_eq!(schema_version(), 6);
        let dir = TempDir::new();
        let db = dir.path().join("o.db");
        {
            let c = Connection::open(&db).unwrap();
            c.pragma_update(None, "user_version", 7).unwrap();
        }
        assert!(matches!(Storage::open(&db), Err(StorageError::TooNew(7))));
        let db2 = dir.path().join("p.db");
        drop(Storage::open(&db2).unwrap());
        assert!(Storage::open(&db2).is_ok());
    }

    #[test]
    fn newer_database_is_rejected_untouched() {
        let dir = TempDir::new();
        let db = dir.path().join("o.db");
        {
            let c = Connection::open(&db).unwrap();
            c.pragma_update(None, "user_version", 999).unwrap();
        }
        let before = std::fs::read(&db).unwrap();
        match Storage::open(&db) {
            Err(StorageError::TooNew(999)) => {}
            other => panic!("unexpected: {other:?}"),
        }
        assert_eq!(std::fs::read(&db).unwrap(), before);
        assert!(!with_suffix(&db, "-wal").exists());
    }

    #[test]
    fn corrupt_file_is_backed_up_and_replaced() {
        let dir = TempDir::new();
        let db = dir.path().join("o.db");
        let garbage = b"definitely not a sqlite database, just garbage bytes. ".repeat(40);
        std::fs::write(&db, &garbage).unwrap();
        let (s, report) = Storage::open(&db).unwrap();
        let backup = report.recovered_from.expect("recovered");
        assert!(
            backup
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("o.db.corrupt-")
        );
        assert_eq!(std::fs::read(&backup).unwrap(), garbage);
        assert_eq!(version(&s), schema_version());
        s.conn.execute_batch("SELECT count(*) FROM urls").unwrap();
    }

    #[test]
    fn file_databases_use_wal() {
        let dir = TempDir::new();
        let (s, _) = Storage::open(&dir.path().join("o.db")).unwrap();
        let mode: String = s
            .conn
            .pragma_query_value(None, "journal_mode", |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        let fk: i64 = s
            .conn
            .pragma_query_value(None, "foreign_keys", |r| r.get(0))
            .unwrap();
        assert_eq!(fk, 1);
    }

    #[test]
    fn fts5_is_available() {
        let s = Storage::open_in_memory().unwrap();
        s.conn
            .execute_batch(
                "CREATE VIRTUAL TABLE t USING fts5(a); INSERT INTO t(a) VALUES('hello');",
            )
            .unwrap();
        let n: i64 = s
            .conn
            .query_row("SELECT count(*) FROM t WHERE t MATCH 'hel*'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(n, 1);
    }
}
