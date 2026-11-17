//! Remembered site permissions: one decision per origin and kind.

use rusqlite::{OptionalExtension, params};

use crate::{Storage, StorageError};

/// One remembered decision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SitePermissionRow {
    /// Origin like `https://example.com`.
    pub origin: String,
    /// Stable kind name, like `camera`.
    pub kind: String,
    /// Whether the site is allowed (`false`: blocked).
    pub allow: bool,
}

impl Storage {
    /// Stores the decision for `origin` and `kind`, replacing an older one.
    ///
    /// # Errors
    /// [`StorageError::Sqlite`] on a database failure.
    pub fn set_site_permission(
        &self,
        origin: &str,
        kind: &str,
        allow: bool,
        now: i64,
    ) -> Result<(), StorageError> {
        self.conn.execute(
            "INSERT INTO site_permissions(origin, kind, allow, updated) VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT(origin, kind) DO UPDATE SET allow = excluded.allow, \
             updated = excluded.updated",
            params![origin, kind, i64::from(allow), now],
        )?;
        Ok(())
    }

    /// The remembered decision, or `None` when there is none.
    ///
    /// # Errors
    /// [`StorageError::Sqlite`] on a database failure.
    pub fn site_permission(&self, origin: &str, kind: &str) -> Result<Option<bool>, StorageError> {
        Ok(self
            .conn
            .query_row(
                "SELECT allow FROM site_permissions WHERE origin = ?1 AND kind = ?2",
                params![origin, kind],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .map(|v| v != 0))
    }

    /// Every remembered decision, ordered by origin, then kind.
    ///
    /// # Errors
    /// [`StorageError::Sqlite`] on a database failure.
    pub fn all_site_permissions(&self) -> Result<Vec<SitePermissionRow>, StorageError> {
        let mut stmt = self
            .conn
            .prepare("SELECT origin, kind, allow FROM site_permissions ORDER BY origin, kind")?;
        let rows = stmt.query_map([], |r| {
            Ok(SitePermissionRow {
                origin: r.get(0)?,
                kind: r.get(1)?,
                allow: r.get::<_, i64>(2)? != 0,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Forgets the decision for `origin` and `kind` (a missing one is fine).
    ///
    /// # Errors
    /// [`StorageError::Sqlite`] on a database failure.
    pub fn delete_site_permission(&self, origin: &str, kind: &str) -> Result<(), StorageError> {
        self.conn.execute(
            "DELETE FROM site_permissions WHERE origin = ?1 AND kind = ?2",
            params![origin, kind],
        )?;
        Ok(())
    }

    /// Forgets every decision for `origin`.
    ///
    /// # Errors
    /// [`StorageError::Sqlite`] on a database failure.
    pub fn delete_site_permissions(&self, origin: &str) -> Result<(), StorageError> {
        self.conn
            .execute("DELETE FROM site_permissions WHERE origin = ?1", [origin])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use crate::testutil::TempDir;
    use crate::{MIGRATIONS, SitePermissionRow, Storage};

    fn row(origin: &str, kind: &str, allow: bool) -> SitePermissionRow {
        SitePermissionRow {
            origin: origin.into(),
            kind: kind.into(),
            allow,
        }
    }

    #[test]
    fn upsert_and_get() {
        let s = Storage::open_in_memory().unwrap();
        assert_eq!(s.site_permission("https://a.test", "camera").unwrap(), None);
        s.set_site_permission("https://a.test", "camera", true, 1)
            .unwrap();
        assert_eq!(
            s.site_permission("https://a.test", "camera").unwrap(),
            Some(true)
        );
        s.set_site_permission("https://a.test", "camera", false, 2)
            .unwrap();
        assert_eq!(
            s.site_permission("https://a.test", "camera").unwrap(),
            Some(false)
        );
        assert_eq!(
            s.all_site_permissions().unwrap().len(),
            1,
            "no duplicate row"
        );
        assert_eq!(
            s.site_permission("https://a.test", "location").unwrap(),
            None
        );
    }

    #[test]
    fn list_is_in_origin_order_and_delete_works() {
        let s = Storage::open_in_memory().unwrap();
        s.set_site_permission("https://b.test", "location", true, 1)
            .unwrap();
        s.set_site_permission("https://a.test", "microphone", false, 1)
            .unwrap();
        s.set_site_permission("https://a.test", "camera", true, 1)
            .unwrap();
        assert_eq!(
            s.all_site_permissions().unwrap(),
            vec![
                row("https://a.test", "camera", true),
                row("https://a.test", "microphone", false),
                row("https://b.test", "location", true),
            ]
        );
        s.delete_site_permission("https://a.test", "camera")
            .unwrap();
        s.delete_site_permission("https://a.test", "camera")
            .unwrap();
        assert_eq!(s.all_site_permissions().unwrap().len(), 2);
        s.delete_site_permissions("https://a.test").unwrap();
        assert_eq!(
            s.all_site_permissions().unwrap(),
            vec![row("https://b.test", "location", true)]
        );
    }

    #[test]
    fn v5_database_upgrades_to_v6_keeping_data() {
        let dir = TempDir::new();
        let db = dir.path().join("o.db");
        {
            let c = Connection::open(&db).unwrap();
            for sql in &MIGRATIONS[..5] {
                c.execute_batch(sql).unwrap();
            }
            c.pragma_update(None, "user_version", 5).unwrap();
            c.execute("INSERT INTO settings(key, value) VALUES ('k', 'v')", [])
                .unwrap();
        }
        let (s, report) = Storage::open(&db).unwrap();
        assert!(report.recovered_from.is_none());
        assert_eq!(crate::user_version(&s.conn).unwrap(), 6);
        assert_eq!(s.get_setting("k").unwrap().as_deref(), Some("v"));
        assert!(s.all_site_permissions().unwrap().is_empty());
        s.set_site_permission("https://a.test", "camera", true, 1)
            .unwrap();
        assert_eq!(s.all_site_permissions().unwrap().len(), 1);
    }
}
