//! Download history: one row per download, kept across restarts.

use std::path::Path;

use rusqlite::{OptionalExtension, params};

use crate::{Storage, StorageError};

/// Where a download is in its life.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadState {
    /// Bytes are being transferred.
    InProgress,
    /// The user paused the transfer.
    Paused,
    /// The transfer stopped early (crash, quit or network loss) and may resume.
    Interrupted,
    /// The file was saved completely.
    Completed,
    /// The transfer failed for good.
    Failed,
    /// The user cancelled the transfer.
    Cancelled,
}

impl DownloadState {
    /// The string stored on disk.
    pub fn as_str(self) -> &'static str {
        match self {
            DownloadState::InProgress => "in_progress",
            DownloadState::Paused => "paused",
            DownloadState::Interrupted => "interrupted",
            DownloadState::Completed => "completed",
            DownloadState::Failed => "failed",
            DownloadState::Cancelled => "cancelled",
        }
    }

    /// Parses a stored string; an unknown value maps to [`DownloadState::Interrupted`].
    pub fn from_db(s: &str) -> Self {
        match s {
            "in_progress" => DownloadState::InProgress,
            "paused" => DownloadState::Paused,
            "completed" => DownloadState::Completed,
            "failed" => DownloadState::Failed,
            "cancelled" => DownloadState::Cancelled,
            _ => DownloadState::Interrupted,
        }
    }
}

/// A download to add to the history. It starts as [`DownloadState::InProgress`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewDownload<'a> {
    /// Address the file is downloaded from.
    pub url: &'a str,
    /// Safe file name chosen for the download.
    pub file_name: &'a str,
    /// Path of the in-progress `.part` file, if known.
    pub part_path: Option<&'a Path>,
    /// MIME type reported by the server.
    pub mime: Option<&'a str>,
    /// Total size in bytes, if known.
    pub total_bytes: Option<i64>,
    /// Start time, Unix milliseconds.
    pub started_ms: i64,
}

/// One stored download.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadRecord {
    /// Row id.
    pub id: i64,
    /// Address the file is downloaded from.
    pub url: String,
    /// Safe file name chosen for the download.
    pub file_name: String,
    /// Final path once the file is saved.
    pub final_path: Option<String>,
    /// Path of the `.part` file while unfinished.
    pub part_path: Option<String>,
    /// MIME type reported by the server.
    pub mime: Option<String>,
    /// Total size in bytes, if known.
    pub total_bytes: Option<i64>,
    /// Bytes received so far.
    pub received_bytes: i64,
    /// Current state.
    pub state: DownloadState,
    /// Error text for failed downloads.
    pub error: Option<String>,
    /// Start time, Unix milliseconds.
    pub started_ms: i64,
    /// End time, Unix milliseconds, once finished.
    pub finished_ms: Option<i64>,
}

const COLUMNS: &str = "id, url, file_name, final_path, part_path, mime, total_bytes, \
                       received_bytes, state, error, started_ms, finished_ms";

fn record(r: &rusqlite::Row<'_>) -> rusqlite::Result<DownloadRecord> {
    let state: String = r.get(8)?;
    Ok(DownloadRecord {
        id: r.get(0)?,
        url: r.get(1)?,
        file_name: r.get(2)?,
        final_path: r.get(3)?,
        part_path: r.get(4)?,
        mime: r.get(5)?,
        total_bytes: r.get(6)?,
        received_bytes: r.get(7)?,
        state: DownloadState::from_db(&state),
        error: r.get(9)?,
        started_ms: r.get(10)?,
        finished_ms: r.get(11)?,
    })
}

fn path_text(path: &Path) -> Result<&str, StorageError> {
    path.to_str().ok_or(StorageError::InvalidPath)
}

impl Storage {
    /// Adds a download in state `in_progress` and returns its row id.
    ///
    /// Fails with [`StorageError::InvalidPath`] if the part path is not UTF-8.
    pub fn insert_download(&self, new: &NewDownload<'_>) -> Result<i64, StorageError> {
        let part = new.part_path.map(path_text).transpose()?;
        self.conn.execute(
            "INSERT INTO downloads(url, file_name, part_path, mime, total_bytes, state, started_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, 'in_progress', ?6)",
            params![
                new.url,
                new.file_name,
                part,
                new.mime,
                new.total_bytes,
                new.started_ms
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Updates the byte counts; `total` replaces the stored total only when `Some`.
    pub fn update_download_progress(
        &self,
        id: i64,
        received: i64,
        total: Option<i64>,
    ) -> Result<(), StorageError> {
        let n = self.conn.execute(
            "UPDATE downloads SET received_bytes = ?2, total_bytes = coalesce(?3, total_bytes)
             WHERE id = ?1",
            params![id, received, total],
        )?;
        if n == 0 {
            Err(StorageError::NotFound)
        } else {
            Ok(())
        }
    }

    /// Sets the state. `error`, `final_path` and `finished_ms` replace the
    /// stored values only when `Some`. A final path clears the part path.
    pub fn set_download_state(
        &self,
        id: i64,
        state: DownloadState,
        error: Option<&str>,
        final_path: Option<&Path>,
        finished_ms: Option<i64>,
    ) -> Result<(), StorageError> {
        let final_text = final_path.map(path_text).transpose()?;
        let n = self.conn.execute(
            "UPDATE downloads SET state = ?2,
                error = coalesce(?3, error),
                final_path = coalesce(?4, final_path),
                part_path = CASE WHEN ?4 IS NOT NULL THEN NULL ELSE part_path END,
                finished_ms = coalesce(?5, finished_ms)
             WHERE id = ?1",
            params![id, state.as_str(), error, final_text, finished_ms],
        )?;
        if n == 0 {
            Err(StorageError::NotFound)
        } else {
            Ok(())
        }
    }

    /// Returns up to `limit` downloads, newest first.
    pub fn list_downloads(&self, limit: usize) -> Result<Vec<DownloadRecord>, StorageError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM downloads ORDER BY started_ms DESC, id DESC LIMIT ?1"
        ))?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        Ok(stmt
            .query_map([limit], record)?
            .collect::<Result<Vec<_>, _>>()?)
    }

    /// Returns one download, or `None` if the id does not exist.
    pub fn get_download(&self, id: i64) -> Result<Option<DownloadRecord>, StorageError> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM downloads WHERE id = ?1"),
                [id],
                record,
            )
            .optional()?)
    }

    /// Removes one download row; a missing id is not an error.
    pub fn delete_download(&self, id: i64) -> Result<(), StorageError> {
        self.conn
            .execute("DELETE FROM downloads WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Removes completed, failed and cancelled rows; returns how many.
    pub fn clear_finished_downloads(&self) -> Result<usize, StorageError> {
        Ok(self.conn.execute(
            "DELETE FROM downloads WHERE state IN ('completed', 'failed', 'cancelled')",
            [],
        )?)
    }

    /// Turns `in_progress` and `paused` rows into `interrupted` and returns
    /// how many changed. Call it at startup after a crash or quit.
    pub fn mark_unfinished_interrupted(&self) -> Result<usize, StorageError> {
        Ok(self.conn.execute(
            "UPDATE downloads SET state = 'interrupted'
             WHERE state IN ('in_progress', 'paused')",
            [],
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    fn new(url: &str, started_ms: i64) -> NewDownload<'_> {
        NewDownload {
            url,
            file_name: "f.zip",
            part_path: Some(Path::new("/d/f.zip.part")),
            mime: Some("application/zip"),
            total_bytes: None,
            started_ms,
        }
    }

    #[test]
    fn insert_progress_state_and_order() {
        let s = Storage::open_in_memory().unwrap();
        let a = s.insert_download(&new("https://a.test/a", 100)).unwrap();
        let b = s.insert_download(&new("https://a.test/b", 200)).unwrap();
        let got = s.get_download(a).unwrap().unwrap();
        assert_eq!(got.state, DownloadState::InProgress);
        assert_eq!(got.received_bytes, 0);
        assert_eq!(got.part_path.as_deref(), Some("/d/f.zip.part"));
        s.update_download_progress(a, 50, Some(500)).unwrap();
        s.update_download_progress(a, 60, None).unwrap();
        let got = s.get_download(a).unwrap().unwrap();
        assert_eq!((got.received_bytes, got.total_bytes), (60, Some(500)));
        s.set_download_state(
            a,
            DownloadState::Completed,
            None,
            Some(Path::new("/d/f.zip")),
            Some(300),
        )
        .unwrap();
        let got = s.get_download(a).unwrap().unwrap();
        assert_eq!(got.state, DownloadState::Completed);
        assert_eq!(got.final_path.as_deref(), Some("/d/f.zip"));
        assert_eq!(got.part_path, None);
        assert_eq!(got.finished_ms, Some(300));
        s.set_download_state(b, DownloadState::Failed, Some("boom"), None, Some(400))
            .unwrap();
        assert_eq!(
            s.get_download(b).unwrap().unwrap().error.as_deref(),
            Some("boom")
        );
        let ids: Vec<i64> = s.list_downloads(10).unwrap().iter().map(|d| d.id).collect();
        assert_eq!(ids, vec![b, a]);
        assert_eq!(s.list_downloads(1).unwrap().len(), 1);
        s.delete_download(a).unwrap();
        s.delete_download(a).unwrap();
        assert!(s.get_download(a).unwrap().is_none());
        assert!(matches!(
            s.update_download_progress(999, 1, None),
            Err(StorageError::NotFound)
        ));
    }

    #[test]
    fn mark_unfinished_interrupted_touches_only_unfinished() {
        let s = Storage::open_in_memory().unwrap();
        let ids: Vec<i64> = (0..6)
            .map(|i| s.insert_download(&new("https://a.test/", i)).unwrap())
            .collect();
        let states = [
            DownloadState::InProgress,
            DownloadState::Paused,
            DownloadState::Interrupted,
            DownloadState::Completed,
            DownloadState::Failed,
            DownloadState::Cancelled,
        ];
        for (id, st) in ids.iter().zip(states) {
            s.set_download_state(*id, st, None, None, None).unwrap();
        }
        assert_eq!(s.mark_unfinished_interrupted().unwrap(), 2);
        let after: Vec<DownloadState> = ids
            .iter()
            .map(|id| s.get_download(*id).unwrap().unwrap().state)
            .collect();
        assert_eq!(
            after,
            vec![
                DownloadState::Interrupted,
                DownloadState::Interrupted,
                DownloadState::Interrupted,
                DownloadState::Completed,
                DownloadState::Failed,
                DownloadState::Cancelled,
            ]
        );
        assert_eq!(s.mark_unfinished_interrupted().unwrap(), 0);
    }

    #[test]
    fn clear_finished_removes_only_finished() {
        let s = Storage::open_in_memory().unwrap();
        for (i, st) in [
            DownloadState::InProgress,
            DownloadState::Paused,
            DownloadState::Interrupted,
            DownloadState::Completed,
            DownloadState::Failed,
            DownloadState::Cancelled,
        ]
        .into_iter()
        .enumerate()
        {
            let id = s
                .insert_download(&new("https://a.test/", i as i64))
                .unwrap();
            s.set_download_state(id, st, None, None, None).unwrap();
        }
        assert_eq!(s.clear_finished_downloads().unwrap(), 3);
        let left: Vec<DownloadState> = s
            .list_downloads(10)
            .unwrap()
            .iter()
            .map(|d| d.state)
            .collect();
        assert_eq!(left.len(), 3);
        assert!(left.iter().all(|st| matches!(
            st,
            DownloadState::InProgress | DownloadState::Paused | DownloadState::Interrupted
        )));
    }

    #[test]
    fn unknown_state_reads_as_interrupted() {
        let s = Storage::open_in_memory().unwrap();
        let id = s.insert_download(&new("https://a.test/", 1)).unwrap();
        s.conn
            .execute("UPDATE downloads SET state = 'weird' WHERE id = ?1", [id])
            .unwrap();
        assert_eq!(
            s.get_download(id).unwrap().unwrap().state,
            DownloadState::Interrupted
        );
        for st in [
            DownloadState::InProgress,
            DownloadState::Paused,
            DownloadState::Interrupted,
            DownloadState::Completed,
            DownloadState::Failed,
            DownloadState::Cancelled,
        ] {
            assert_eq!(DownloadState::from_db(st.as_str()), st);
        }
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_paths_are_rejected() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let s = Storage::open_in_memory().unwrap();
        let bad = Path::new(OsStr::from_bytes(b"/d/\xff.part"));
        let mut n = new("https://a.test/", 1);
        n.part_path = Some(bad);
        assert!(matches!(
            s.insert_download(&n),
            Err(StorageError::InvalidPath)
        ));
        let id = s.insert_download(&new("https://a.test/", 1)).unwrap();
        assert!(matches!(
            s.set_download_state(id, DownloadState::Completed, None, Some(bad), None),
            Err(StorageError::InvalidPath)
        ));
        assert_eq!(s.list_downloads(10).unwrap().len(), 1);
    }

    #[test]
    fn downloads_survive_reopen() {
        let dir = TempDir::new();
        let db = dir.path().join("o.db");
        let (s, _) = Storage::open(&db).unwrap();
        let id = s.insert_download(&new("https://a.test/", 5)).unwrap();
        drop(s);
        let (s, _) = Storage::open(&db).unwrap();
        assert_eq!(s.mark_unfinished_interrupted().unwrap(), 1);
        assert_eq!(
            s.get_download(id).unwrap().unwrap().state,
            DownloadState::Interrupted
        );
    }
}
