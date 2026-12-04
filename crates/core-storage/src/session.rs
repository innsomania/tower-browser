//! Session persistence: the open tabs and the active tab.

use core_tabs::{SessionSnapshot, TabSnapshot};
use rusqlite::params;
use url::Url;

use crate::{Storage, StorageError};

impl Storage {
    /// Atomically replaces the stored session with the strips of all normal
    /// windows, in window order (private windows are never passed here).
    pub fn save_windows(&mut self, windows: &[SessionSnapshot]) -> Result<(), StorageError> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM session_tabs", [])?;
        tx.execute("DELETE FROM session_windows", [])?;
        for (window, snapshot) in windows.iter().enumerate() {
            let window = i64::try_from(window).unwrap_or(i64::MAX);
            for (pos, tab) in snapshot.tabs.iter().enumerate() {
                tx.execute(
                    "INSERT INTO session_tabs(window, position, url, title, pinned) \
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        window,
                        i64::try_from(pos).unwrap_or(i64::MAX),
                        tab.url.as_str(),
                        tab.title,
                        tab.pinned
                    ],
                )?;
            }
            tx.execute(
                "INSERT INTO session_windows(window, active_index) VALUES (?1, ?2)",
                params![
                    window,
                    snapshot
                        .active_index
                        .map(|i| i64::try_from(i).unwrap_or(i64::MAX))
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Loads the stored windows in order, or `None` if no session was ever
    /// saved. A session saved before there were windows is one window.
    ///
    /// Tabs with unparsable urls are dropped and each `active_index` is
    /// adjusted (`None` if it pointed at a dropped or missing tab).
    pub fn load_windows(&self) -> Result<Option<Vec<SessionSnapshot>>, StorageError> {
        let windows: Vec<(i64, Option<i64>)> = {
            let mut stmt = self
                .conn
                .prepare("SELECT window, active_index FROM session_windows ORDER BY window")?;
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?
        };
        if windows.is_empty() {
            return Ok(None);
        }
        let mut stmt = self.conn.prepare(
            "SELECT url, title, pinned FROM session_tabs WHERE window = ?1 ORDER BY position",
        )?;
        let mut out = Vec::new();
        for (window, active) in windows {
            let raw = stmt
                .query_map([window], |r| {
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
            out.push(SessionSnapshot {
                tabs,
                active_index: new_active,
            });
        }
        Ok(Some(out))
    }

    /// Atomically replaces the stored session with one window.
    pub fn save_session(&mut self, snapshot: &SessionSnapshot) -> Result<(), StorageError> {
        self.save_windows(std::slice::from_ref(snapshot))
    }

    /// Loads the first stored window, or `None` if none was ever saved.
    pub fn load_session(&self) -> Result<Option<SessionSnapshot>, StorageError> {
        Ok(self
            .load_windows()?
            .and_then(|windows| windows.into_iter().next()))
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

    fn snap(tabs: &[&str], active: Option<usize>) -> SessionSnapshot {
        SessionSnapshot {
            tabs: tabs.iter().map(|u| tab(u, "t", false)).collect(),
            active_index: active,
        }
    }

    #[test]
    fn two_windows_round_trip_in_order_and_overwrite() {
        let mut s = Storage::open_in_memory().unwrap();
        assert_eq!(s.load_windows().unwrap(), None);
        let a = snap(&["https://a.example/", "https://b.example/"], Some(1));
        let b = snap(&["https://c.example/"], Some(0));
        s.save_windows(&[a.clone(), b.clone()]).unwrap();
        assert_eq!(s.load_windows().unwrap(), Some(vec![a, b.clone()]));
        // Saving one window replaces both.
        s.save_windows(std::slice::from_ref(&b)).unwrap();
        assert_eq!(s.load_windows().unwrap(), Some(vec![b]));
        // No windows at all means "nothing saved".
        s.save_windows(&[]).unwrap();
        assert_eq!(s.load_windows().unwrap(), None);
    }

    #[test]
    fn a_session_saved_before_windows_loads_as_one_window() {
        let dir = std::env::temp_dir().join(format!("tower-v3-session-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("o.db");
        let _ = std::fs::remove_file(&db);
        {
            // A version 3 file: the single-strip tables.
            let c = rusqlite::Connection::open(&db).unwrap();
            for sql in crate::MIGRATIONS.iter().take(3) {
                c.execute_batch(sql).unwrap();
            }
            c.pragma_update(None, "user_version", 3).unwrap();
            c.execute(
                "INSERT INTO session_tabs(position, url, title, pinned) VALUES \
                 (0, 'https://old-a.example/', 'A', 1), (1, 'https://old-b.example/', 'B', 0)",
                [],
            )
            .unwrap();
            c.execute(
                "INSERT INTO session_meta(id, active_index) VALUES (1, 1)",
                [],
            )
            .unwrap();
        }
        let (s, report) = Storage::open(&db).unwrap();
        assert!(report.recovered_from.is_none());
        let windows = s.load_windows().unwrap().unwrap();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].active_index, Some(1));
        assert_eq!(windows[0].tabs[0].url.as_str(), "https://old-a.example/");
        assert!(windows[0].tabs[0].pinned);
        assert_eq!(windows[0].tabs[1].title, "B");
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
