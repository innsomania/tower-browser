//! Session persistence: the open tabs and the active tab.

use core_tabs::{SessionSnapshot, TabSnapshot};
use rusqlite::params;
use url::Url;

use crate::{Storage, StorageError};

impl Storage {
    /// Atomically replaces the stored session with `snapshot`.
    pub fn save_session(&mut self, snapshot: &SessionSnapshot) -> Result<(), StorageError> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM session_tabs", [])?;
        tx.execute("DELETE FROM session_meta", [])?;
        for (pos, tab) in snapshot.tabs.iter().enumerate() {
            tx.execute(
                "INSERT INTO session_tabs(position, url, title, pinned) VALUES (?1, ?2, ?3, ?4)",
                params![
                    i64::try_from(pos).unwrap_or(i64::MAX),
                    tab.url.as_str(),
                    tab.title,
                    tab.pinned
                ],
            )?;
        }
        tx.execute(
            "INSERT INTO session_meta(id, active_index) VALUES (1, ?1)",
            [snapshot
                .active_index
                .map(|i| i64::try_from(i).unwrap_or(i64::MAX))],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Loads the stored session, or `None` if none was ever saved.
    ///
    /// Tabs with unparsable urls are dropped and `active_index` is adjusted
    /// (`None` if it pointed at a dropped or missing tab).
    pub fn load_session(&self) -> Result<Option<SessionSnapshot>, StorageError> {
        let active: Option<Option<i64>> = {
            let mut stmt = self
                .conn
                .prepare("SELECT active_index FROM session_meta WHERE id = 1")?;
            let mut rows = stmt.query_map([], |r| r.get::<_, Option<i64>>(0))?;
            rows.next().transpose()?
        };
        let Some(active) = active else {
            return Ok(None);
        };
        let mut stmt = self
            .conn
            .prepare("SELECT url, title, pinned FROM session_tabs ORDER BY position")?;
        let raw = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, bool>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let active = active.and_then(|a| usize::try_from(a).ok());
        let mut tabs = Vec::new();
        let mut new_active = None;
        for (i, (url, title, pinned)) in raw.into_iter().enumerate() {
            let Ok(url) = Url::parse(&url) else { continue };
            if active == Some(i) {
                new_active = Some(tabs.len());
            }
            tabs.push(TabSnapshot { url, title, pinned });
        }
        Ok(Some(SessionSnapshot {
            tabs,
            active_index: new_active,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(url: &str, title: &str, pinned: bool) -> TabSnapshot {
        TabSnapshot {
            url: Url::parse(url).unwrap(),
            title: title.into(),
            pinned,
        }
    }

    #[test]
    fn none_when_never_saved() {
        let s = Storage::open_in_memory().unwrap();
        assert_eq!(s.load_session().unwrap(), None);
    }

    #[test]
    fn round_trip_and_overwrite() {
        let mut s = Storage::open_in_memory().unwrap();
        let a = SessionSnapshot {
            tabs: vec![
                tab("https://a.example/", "A", true),
                tab("https://b.example/", "B", false),
            ],
            active_index: Some(1),
        };
        s.save_session(&a).unwrap();
        assert_eq!(s.load_session().unwrap(), Some(a));
        let b = SessionSnapshot {
            tabs: vec![tab("https://c.example/", "C", false)],
            active_index: None,
        };
        s.save_session(&b).unwrap();
        assert_eq!(s.load_session().unwrap(), Some(b));
        let empty = SessionSnapshot {
            tabs: vec![],
            active_index: None,
        };
        s.save_session(&empty).unwrap();
        assert_eq!(s.load_session().unwrap(), Some(empty));
    }

    #[test]
    fn invalid_urls_skipped_and_active_adjusted() {
        let mut s = Storage::open_in_memory().unwrap();
        let snap = SessionSnapshot {
            tabs: vec![
                tab("https://a.example/", "A", false),
                tab("https://b.example/", "B", false),
                tab("https://c.example/", "C", false),
            ],
            active_index: Some(2),
        };
        s.save_session(&snap).unwrap();
        s.conn
            .execute(
                "UPDATE session_tabs SET url = 'bad url' WHERE position = 0",
                [],
            )
            .unwrap();
        let loaded = s.load_session().unwrap().unwrap();
        assert_eq!(loaded.tabs.len(), 2);
        assert_eq!(loaded.active_index, Some(1));

        s.conn
            .execute(
                "UPDATE session_tabs SET url = 'bad url' WHERE position = 2",
                [],
            )
            .unwrap();
        let loaded = s.load_session().unwrap().unwrap();
        assert_eq!(loaded.tabs.len(), 1);
        assert_eq!(loaded.active_index, None);
    }

    #[test]
    fn out_of_range_active_index_becomes_none() {
        let mut s = Storage::open_in_memory().unwrap();
        s.save_session(&SessionSnapshot {
            tabs: vec![tab("https://a.example/", "A", false)],
            active_index: Some(5),
        })
        .unwrap();
        assert_eq!(s.load_session().unwrap().unwrap().active_index, None);
    }
}
