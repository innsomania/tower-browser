//! Key/value application settings.

use rusqlite::{OptionalExtension, params};

use crate::{Storage, StorageError};

impl Storage {
    /// Read a setting; `None` if it was never set.
    pub fn get_setting(&self, key: &str) -> Result<Option<String>, StorageError> {
        Ok(self
            .conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()?)
    }

    /// Set a setting, replacing any previous value.
    pub fn set_setting(&self, key: &str, value: &str) -> Result<(), StorageError> {
        self.conn.execute(
            "INSERT INTO settings(key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Remove a setting; removing a missing key is not an error.
    pub fn delete_setting(&self, key: &str) -> Result<(), StorageError> {
        self.conn
            .execute("DELETE FROM settings WHERE key = ?1", [key])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::Storage;
    use crate::testutil::TempDir;

    #[test]
    fn set_get_overwrite_delete() {
        let s = Storage::open_in_memory().unwrap();
        assert_eq!(s.get_setting("k").unwrap(), None);
        s.set_setting("k", "a").unwrap();
        assert_eq!(s.get_setting("k").unwrap().as_deref(), Some("a"));
        s.set_setting("k", "b").unwrap();
        assert_eq!(s.get_setting("k").unwrap().as_deref(), Some("b"));
        s.delete_setting("k").unwrap();
        assert_eq!(s.get_setting("k").unwrap(), None);
        s.delete_setting("k").unwrap();
    }

    #[test]
    fn persists_across_reopen() {
        let dir = TempDir::new();
        let db = dir.path().join("o.db");
        let (s, _) = Storage::open(&db).unwrap();
        s.set_setting("search.engine", "bing").unwrap();
        drop(s);
        let (s, _) = Storage::open(&db).unwrap();
        assert_eq!(
            s.get_setting("search.engine").unwrap().as_deref(),
            Some("bing")
        );
    }
}
