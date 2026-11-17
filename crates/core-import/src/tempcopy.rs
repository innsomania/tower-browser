//! Read-only access to another browser's SQLite file through a private copy.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::{Connection, OpenFlags};

use crate::{ImportError, db_error, io_error};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A private (mode 0700) temporary directory removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Result<Self, ImportError> {
        use std::os::unix::fs::DirBuilderExt;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "oxira-import-{}-{}-{nanos}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(|e| ImportError::Io(e.to_string()))?;
        Ok(Self(path))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Copies `db` (and its `-wal` / `-shm` files when present) into a private
/// temporary directory, opens the copy read-only and runs `work` on it. The
/// original is only read, never written; the copy is deleted afterwards.
///
/// # Errors
/// [`ImportError::NotFound`] / [`ImportError::NeedsFullDiskAccess`] /
/// [`ImportError::Io`] from the copy, [`ImportError::Database`] from SQLite,
/// or whatever `work` returns.
pub(crate) fn with_copy<T>(
    db: &Path,
    work: impl FnOnce(&Connection) -> Result<T, ImportError>,
) -> Result<T, ImportError> {
    let dir = TempDir::new()?;
    let target = dir.0.join("copy.sqlite");
    std::fs::copy(db, &target).map_err(|e| io_error(&e, db))?;
    for suffix in ["-wal", "-shm"] {
        let mut side = db.as_os_str().to_owned();
        side.push(suffix);
        let side = PathBuf::from(side);
        if side.exists() {
            let mut dest = target.as_os_str().to_owned();
            dest.push(suffix);
            // A side file that cannot be copied only costs the newest rows.
            let _ = std::fs::copy(&side, PathBuf::from(dest));
        }
    }
    let conn = Connection::open_with_flags(
        &target,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| db_error(&e))?;
    work(&conn)
}
