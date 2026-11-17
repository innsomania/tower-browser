//! Saved logins: origin, user name and an already encrypted password.
//!
//! This module only stores bytes. Encryption happens in the caller, so a
//! plain password never reaches the database file.

use rusqlite::params;

use crate::{Storage, StorageError};

/// One stored login with its encrypted password.
#[derive(Clone, PartialEq, Eq)]
pub struct LoginRow {
    /// Row id.
    pub id: i64,
    /// The origin the login belongs to (`https://example.com`).
    pub origin: String,
    /// The user name.
    pub username: String,
    /// The encrypted password blob, exactly as it was saved.
    pub password: Vec<u8>,
}

impl std::fmt::Debug for LoginRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoginRow")
            .field("id", &self.id)
            .field("origin", &self.origin)
            .field("username", &self.username)
            .field("password", &"<sealed>")
            .finish()
    }
}

/// A login without its password, for lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginSummaryRow {
    /// Row id.
    pub id: i64,
    /// The origin the login belongs to.
    pub origin: String,
    /// The user name.
    pub username: String,
}

impl Storage {
    /// Saves a login. The same origin and user name replace the earlier
    /// password (keeping the row id and `created`). Returns the row id.
    ///
    /// # Errors
    /// [`StorageError::Sqlite`] on a database failure.
    pub fn save_login(
        &self,
        origin: &str,
        username: &str,
        sealed: &[u8],
        now: i64,
    ) -> Result<i64, StorageError> {
        Ok(self.conn.query_row(
            "INSERT INTO logins(origin, username, password, created) VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT(origin, username) DO UPDATE SET password = excluded.password \
             RETURNING id",
            params![origin, username, sealed, now],
            |r| r.get(0),
        )?)
    }

    /// The logins saved for exactly `origin`, newest first.
    ///
    /// # Errors
    /// [`StorageError::Sqlite`] on a database failure.
    pub fn logins_for_origin(&self, origin: &str) -> Result<Vec<LoginRow>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, origin, username, password FROM logins \
             WHERE origin = ?1 ORDER BY id DESC",
        )?;
        let rows = stmt.query_map([origin], |r| {
            Ok(LoginRow {
                id: r.get(0)?,
                origin: r.get(1)?,
                username: r.get(2)?,
                password: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// One login by id, or `None`.
    ///
    /// # Errors
    /// [`StorageError::Sqlite`] on a database failure.
    pub fn login_by_id(&self, id: i64) -> Result<Option<LoginRow>, StorageError> {
        use rusqlite::OptionalExtension;
        Ok(self
            .conn
            .query_row(
                "SELECT id, origin, username, password FROM logins WHERE id = ?1",
                [id],
                |r| {
                    Ok(LoginRow {
                        id: r.get(0)?,
                        origin: r.get(1)?,
                        username: r.get(2)?,
                        password: r.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    /// All logins without passwords, newest first.
    ///
    /// # Errors
    /// [`StorageError::Sqlite`] on a database failure.
    pub fn all_logins(&self) -> Result<Vec<LoginSummaryRow>, StorageError> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, origin, username FROM logins ORDER BY id DESC")?;
        let rows = stmt.query_map([], |r| {
            Ok(LoginSummaryRow {
                id: r.get(0)?,
                origin: r.get(1)?,
                username: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Deletes a login; a missing id is not an error.
    ///
    /// # Errors
    /// [`StorageError::Sqlite`] on a database failure.
    pub fn delete_login(&self, id: i64) -> Result<(), StorageError> {
        self.conn
            .execute("DELETE FROM logins WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Records that a login was used at `now`.
    ///
    /// # Errors
    /// [`StorageError::Sqlite`] on a database failure.
    pub fn touch_login(&self, id: i64, now: i64) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE logins SET last_used = ?2 WHERE id = ?1",
            params![id, now],
        )?;
        Ok(())
    }

    /// When the login was last used, if ever (for tests and lists).
    ///
    /// # Errors
    /// [`StorageError::Sqlite`] on a database failure.
    pub fn login_last_used(&self, id: i64) -> Result<Option<i64>, StorageError> {
        Ok(self
            .conn
            .query_row("SELECT last_used FROM logins WHERE id = ?1", [id], |r| {
                r.get(0)
            })?)
    }
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use crate::testutil::TempDir;
    use crate::{MIGRATIONS, Storage};

    #[test]
    fn save_list_upsert_delete_touch() {
        let s = Storage::open_in_memory().unwrap();
        let a = s.save_login("https://a.test", "ann", b"blob1", 10).unwrap();
        let b = s.save_login("https://a.test", "bob", b"blob2", 20).unwrap();
        s.save_login("https://b.test", "ann", b"blob3", 30).unwrap();

        let rows = s.logins_for_origin("https://a.test").unwrap();
        assert_eq!(rows.iter().map(|r| r.id).collect::<Vec<_>>(), vec![b, a]);
        assert!(s.logins_for_origin("https://c.test").unwrap().is_empty());
        // Origin match is exact: no prefix or sub-domain matches.
        assert!(
            s.logins_for_origin("https://a.test:8443")
                .unwrap()
                .is_empty()
        );

        // Same origin and user name replace the password and keep the row.
        let again = s.save_login("https://a.test", "ann", b"new", 99).unwrap();
        assert_eq!(again, a);
        let rows = s.logins_for_origin("https://a.test").unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(s.login_by_id(a).unwrap().unwrap().password, b"new");

        let all = s.all_logins().unwrap();
        assert_eq!(all.len(), 3);
        assert!(all[0].id > all[2].id, "newest first");

        assert_eq!(s.login_last_used(a).unwrap(), None);
        s.touch_login(a, 123).unwrap();
        assert_eq!(s.login_last_used(a).unwrap(), Some(123));

        s.delete_login(a).unwrap();
        s.delete_login(a).unwrap();
        assert!(s.login_by_id(a).unwrap().is_none());
        assert_eq!(s.all_logins().unwrap().len(), 2);
    }

    #[test]
    fn debug_hides_the_password_bytes() {
        let s = Storage::open_in_memory().unwrap();
        s.save_login("https://a.test", "ann", b"zzzSECRETzzz", 1)
            .unwrap();
        let row = &s.logins_for_origin("https://a.test").unwrap()[0];
        assert!(!format!("{row:?}").contains("SECRET"));
    }

    #[test]
    fn v4_database_upgrades_to_v5_keeping_data() {
        let dir = TempDir::new();
        let db = dir.path().join("o.db");
        {
            let c = Connection::open(&db).unwrap();
            for sql in &MIGRATIONS[..4] {
                c.execute_batch(sql).unwrap();
            }
            c.pragma_update(None, "user_version", 4).unwrap();
            c.execute("INSERT INTO settings(key, value) VALUES ('k', 'v')", [])
                .unwrap();
        }
        let (s, report) = Storage::open(&db).unwrap();
        assert!(report.recovered_from.is_none());
        assert_eq!(crate::user_version(&s.conn).unwrap(), 5);
        assert_eq!(s.get_setting("k").unwrap().as_deref(), Some("v"));
        assert!(s.all_logins().unwrap().is_empty());
        s.save_login("https://a.test", "ann", b"x", 1).unwrap();
        assert_eq!(s.all_logins().unwrap().len(), 1);
    }

    #[test]
    fn logins_survive_reopen() {
        let dir = TempDir::new();
        let db = dir.path().join("o.db");
        let (s, _) = Storage::open(&db).unwrap();
        s.save_login("https://a.test", "ann", b"x", 1).unwrap();
        drop(s);
        let (s, _) = Storage::open(&db).unwrap();
        assert_eq!(s.logins_for_origin("https://a.test").unwrap().len(), 1);
    }
}
