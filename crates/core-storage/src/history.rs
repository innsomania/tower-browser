//! Browsing history: visits, full-text search, paging, deletion.

use rusqlite::params;
use url::Url;

use crate::{Storage, StorageError};

/// One page in the history, aggregated over its visits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryEntry {
    /// Page address.
    pub url: Url,
    /// Last known title (may be empty).
    pub title: String,
    /// Number of recorded visits.
    pub visit_count: u32,
    /// Time of the latest visit, Unix milliseconds.
    pub last_visit: i64,
}

type Raw = (String, String, i64, i64);

fn to_entries(raw: Vec<Raw>) -> Vec<HistoryEntry> {
    raw.into_iter()
        .filter_map(|(url, title, count, last_visit)| {
            Some(HistoryEntry {
                url: Url::parse(&url).ok()?,
                title,
                visit_count: u32::try_from(count).unwrap_or(0),
                last_visit,
            })
        })
        .collect()
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Raw> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
}

fn limit_param(limit: usize) -> i64 {
    i64::try_from(limit).unwrap_or(i64::MAX)
}

/// Builds a safe FTS5 MATCH expression from user text, or `None` when empty.
fn fts_query(query: &str) -> Option<String> {
    // NUL would truncate the SQL text, so treat it as a separator.
    let cleaned = query.replace('\0', " ");
    let tokens: Vec<String> = cleaned
        .split_whitespace()
        .map(|t| format!("\"{}\"*", t.replace('"', "\"\"")))
        .collect();
    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" AND "))
    }
}

impl Storage {
    /// Records a visit to `url` at `at` (Unix ms), updating the aggregate row.
    ///
    /// The stored title is replaced only when `title` is non-empty.
    pub fn record_visit(&mut self, url: &Url, title: &str, at: i64) -> Result<(), StorageError> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO urls(url, title, visit_count, last_visit) VALUES (?1, ?2, 1, ?3)
             ON CONFLICT(url) DO UPDATE SET
                title = CASE WHEN excluded.title <> '' THEN excluded.title ELSE urls.title END,
                visit_count = urls.visit_count + 1,
                last_visit = max(urls.last_visit, excluded.last_visit)",
            params![url.as_str(), title, at],
        )?;
        let id: i64 = tx.query_row("SELECT id FROM urls WHERE url = ?1", [url.as_str()], |r| {
            r.get(0)
        })?;
        tx.execute(
            "INSERT INTO visits(url_id, visited_at) VALUES (?1, ?2)",
            params![id, at],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Imports visits from another browser in one transaction. Each item is
    /// `(url, title, time in Unix ms)`. A visit of the same url at the same
    /// time is already there and is skipped, so importing the same data twice
    /// adds nothing. An existing title is kept; an empty one is filled.
    /// Returns how many visits were added.
    pub fn import_visits(&mut self, visits: &[(Url, String, i64)]) -> Result<usize, StorageError> {
        let tx = self.conn.transaction()?;
        let mut added = 0;
        for (url, title, at) in visits {
            let known: Option<i64> = {
                use rusqlite::OptionalExtension;
                tx.query_row(
                    "SELECT 1 FROM visits v JOIN urls u ON u.id = v.url_id
                     WHERE u.url = ?1 AND v.visited_at = ?2",
                    params![url.as_str(), at],
                    |r| r.get(0),
                )
                .optional()?
            };
            if known.is_some() {
                continue;
            }
            tx.execute(
                "INSERT INTO urls(url, title, visit_count, last_visit) VALUES (?1, ?2, 1, ?3)
                 ON CONFLICT(url) DO UPDATE SET
                    title = CASE WHEN urls.title = '' THEN excluded.title ELSE urls.title END,
                    visit_count = urls.visit_count + 1,
                    last_visit = max(urls.last_visit, excluded.last_visit)",
                params![url.as_str(), title, at],
            )?;
            let id: i64 =
                tx.query_row("SELECT id FROM urls WHERE url = ?1", [url.as_str()], |r| {
                    r.get(0)
                })?;
            tx.execute(
                "INSERT INTO visits(url_id, visited_at) VALUES (?1, ?2)",
                params![id, at],
            )?;
            added += 1;
        }
        tx.commit()?;
        Ok(added)
    }

    /// Replaces the stored title of an already visited `url` without counting a visit.
    ///
    /// Does nothing when the url was never visited or `title` is empty.
    pub fn update_title(&mut self, url: &Url, title: &str) -> Result<(), StorageError> {
        if !title.is_empty() {
            self.conn.execute(
                "UPDATE urls SET title = ?2 WHERE url = ?1",
                params![url.as_str(), title],
            )?;
        }
        Ok(())
    }

    /// Prefix-searches url and title; every whitespace-separated token must match.
    ///
    /// User text is quoted per token and never reaches FTS5 as syntax.
    pub fn search_history(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<HistoryEntry>, StorageError> {
        let Some(expr) = fts_query(query) else {
            return Ok(Vec::new());
        };
        let mut stmt = self.conn.prepare(
            "SELECT u.url, u.title, u.visit_count, u.last_visit
             FROM urls_fts JOIN urls u ON u.id = urls_fts.rowid
             WHERE urls_fts MATCH ?1
             ORDER BY bm25(urls_fts), u.last_visit DESC, u.id DESC
             LIMIT ?2",
        )?;
        let raw = stmt
            .query_map(params![expr, limit_param(limit)], row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(to_entries(raw))
    }

    /// Most recently visited pages first; `before` (exclusive) pages by `last_visit`.
    pub fn recent_history(
        &self,
        limit: usize,
        before: Option<i64>,
    ) -> Result<Vec<HistoryEntry>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT url, title, visit_count, last_visit FROM urls
             WHERE (?1 IS NULL OR last_visit < ?1)
             ORDER BY last_visit DESC, id DESC LIMIT ?2",
        )?;
        let raw = stmt
            .query_map(params![before, limit_param(limit)], row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(to_entries(raw))
    }

    /// Most recently visited pages first, skipping the first `offset` ones.
    ///
    /// Unlike [`Storage::recent_history`] this pages by position, so pages
    /// that share one `last_visit` are never skipped between two pages.
    pub fn recent_history_page(
        &self,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<HistoryEntry>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT url, title, visit_count, last_visit FROM urls
             ORDER BY last_visit DESC, id DESC LIMIT ?1 OFFSET ?2",
        )?;
        let raw = stmt
            .query_map(params![limit_param(limit), limit_param(offset)], row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(to_entries(raw))
    }

    /// Removes a page and all its visits. Unknown urls are ignored.
    pub fn delete_url(&mut self, url: &Url) -> Result<(), StorageError> {
        self.conn
            .execute("DELETE FROM urls WHERE url = ?1", [url.as_str()])?;
        Ok(())
    }

    /// Deletes visits with `from <= visited_at <= to`, drops pages left without
    /// visits and recomputes `visit_count`/`last_visit` for the remaining ones.
    pub fn clear_history(&mut self, from: i64, to: i64) -> Result<(), StorageError> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM visits WHERE visited_at BETWEEN ?1 AND ?2",
            params![from, to],
        )?;
        tx.execute(
            "DELETE FROM urls WHERE NOT EXISTS (SELECT 1 FROM visits WHERE url_id = urls.id)",
            [],
        )?;
        tx.execute(
            "UPDATE urls SET
                visit_count = (SELECT count(*) FROM visits WHERE url_id = urls.id),
                last_visit = (SELECT max(visited_at) FROM visits WHERE url_id = urls.id)",
            [],
        )?;
        tx.commit()?;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn visit_rows(&self, url: &Url) -> i64 {
        self.conn
            .query_row(
                "SELECT count(*) FROM visits v JOIN urls u ON u.id = v.url_id WHERE u.url = ?1",
                [url.as_str()],
                |r| r.get(0),
            )
            .unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn import_visits_keeps_times_skips_repeats_and_keeps_titles() {
        let mut s = Storage::open_in_memory().unwrap();
        s.record_visit(&u("https://a.example/"), "Mine", 5_000)
            .unwrap();
        let batch = vec![
            (u("https://a.example/"), "Theirs".to_owned(), 1_000),
            (u("https://a.example/"), String::new(), 5_000),
            (u("https://b.example/"), "B".to_owned(), 2_000),
        ];
        // The visit of a.example at 5000 exists already; the other two are new.
        assert_eq!(s.import_visits(&batch).unwrap(), 2);
        assert_eq!(s.import_visits(&batch).unwrap(), 0);
        let all = s.recent_history(10, None).unwrap();
        let a = all
            .iter()
            .find(|e| e.url.host_str() == Some("a.example"))
            .unwrap();
        assert_eq!(
            (a.title.as_str(), a.visit_count, a.last_visit),
            ("Mine", 2, 5_000)
        );
        let b = all
            .iter()
            .find(|e| e.url.host_str() == Some("b.example"))
            .unwrap();
        assert_eq!((b.title.as_str(), b.last_visit), ("B", 2_000));
    }

    #[test]
    fn recent_history_page_pages_by_position_even_with_equal_times() {
        let mut s = Storage::open_in_memory().unwrap();
        for i in 0..5 {
            s.record_visit(&u(&format!("https://example.com/{i}")), "", 100)
                .unwrap();
        }
        let first = s.recent_history_page(2, 0).unwrap();
        let second = s.recent_history_page(2, 2).unwrap();
        let third = s.recent_history_page(2, 4).unwrap();
        let all: Vec<String> = first
            .iter()
            .chain(&second)
            .chain(&third)
            .map(|e| e.url.to_string())
            .collect();
        assert_eq!(all.len(), 5);
        let mut unique = all.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), 5, "no page is skipped or repeated");
        assert!(s.recent_history_page(2, 5).unwrap().is_empty());
    }

    #[test]
    fn record_visit_upserts() {
        let mut s = Storage::open_in_memory().unwrap();
        let url = u("https://example.com/a");
        s.record_visit(&url, "First", 100).unwrap();
        s.record_visit(&url, "", 300).unwrap();
        s.record_visit(&url, "Third", 200).unwrap();
        let all = s.recent_history(10, None).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].title, "Third");
        assert_eq!(all[0].visit_count, 3);
        assert_eq!(all[0].last_visit, 300);
        assert_eq!(s.visit_rows(&url), 3);
    }

    #[test]
    fn update_title_does_not_count_a_visit() {
        let mut s = Storage::open_in_memory().unwrap();
        let url = u("https://example.com/a");
        s.record_visit(&url, "Loading", 100).unwrap();
        s.update_title(&url, "Real title").unwrap();
        s.update_title(&url, "").unwrap();
        s.update_title(&u("https://never.example/"), "x").unwrap();
        let all = s.recent_history(10, None).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].title, "Real title");
        assert_eq!(all[0].visit_count, 1);
        assert_eq!(s.visit_rows(&url), 1);
        assert_eq!(s.search_history("real", 10).unwrap().len(), 1);
    }

    #[test]
    fn empty_title_keeps_existing() {
        let mut s = Storage::open_in_memory().unwrap();
        let url = u("https://example.com/");
        s.record_visit(&url, "Home", 1).unwrap();
        s.record_visit(&url, "", 2).unwrap();
        assert_eq!(s.recent_history(1, None).unwrap()[0].title, "Home");
    }

    #[test]
    fn search_prefix_tokens_and_updates() {
        let mut s = Storage::open_in_memory().unwrap();
        s.record_visit(&u("https://rust-lang.org/"), "Rust Programming Language", 1)
            .unwrap();
        s.record_visit(&u("https://example.com/cooking"), "Pasta recipes", 2)
            .unwrap();
        assert_eq!(s.search_history("prog", 10).unwrap().len(), 1);
        assert_eq!(s.search_history("rust lang", 10).unwrap().len(), 1);
        assert_eq!(s.search_history("rust pasta", 10).unwrap().len(), 0);
        assert_eq!(s.search_history("EXAMPLE", 10).unwrap().len(), 1);
        assert!(s.search_history("   ", 10).unwrap().is_empty());
        assert!(s.search_history("", 10).unwrap().is_empty());
        // Title update is reflected by the triggers.
        s.record_visit(&u("https://example.com/cooking"), "Soup", 3)
            .unwrap();
        assert!(s.search_history("pasta", 10).unwrap().is_empty());
        assert_eq!(s.search_history("soup", 10).unwrap().len(), 1);
        assert_eq!(s.search_history("rust", 0).unwrap().len(), 0);
    }

    #[test]
    fn hostile_search_input_never_errors() {
        let mut s = Storage::open_in_memory().unwrap();
        s.record_visit(&u("https://example.com/"), "NEAR AND OR \"quoted\"", 1)
            .unwrap();
        for q in [
            "\"",
            "\"\"",
            "*",
            "**",
            "NEAR",
            "NEAR(",
            ")",
            "(",
            "a OR b",
            "NOT",
            "AND",
            "title:x",
            "\"unterminated",
            "^foo",
            "-bar",
            "a\"b*",
            "'; DROP TABLE urls;--",
            "{a b}",
            "col:",
            "\u{0}",
            "NEAR/3 x",
            "+",
            ":",
            "(((",
            "\\",
        ] {
            s.search_history(q, 10)
                .unwrap_or_else(|e| panic!("query {q:?} failed: {e}"));
        }
        assert_eq!(s.search_history("quoted", 10).unwrap().len(), 1);
        assert_eq!(s.search_history("near", 10).unwrap().len(), 1);
    }

    #[test]
    fn recent_history_pages() {
        let mut s = Storage::open_in_memory().unwrap();
        for i in 1..=5 {
            s.record_visit(&u(&format!("https://example.com/{i}")), "", i * 10)
                .unwrap();
        }
        let p1 = s.recent_history(2, None).unwrap();
        assert_eq!(
            p1.iter().map(|e| e.last_visit).collect::<Vec<_>>(),
            vec![50, 40]
        );
        let p2 = s.recent_history(2, Some(40)).unwrap();
        assert_eq!(
            p2.iter().map(|e| e.last_visit).collect::<Vec<_>>(),
            vec![30, 20]
        );
        let p3 = s.recent_history(2, Some(20)).unwrap();
        assert_eq!(p3.len(), 1);
    }

    #[test]
    fn clear_history_recomputes() {
        let mut s = Storage::open_in_memory().unwrap();
        let a = u("https://example.com/a");
        let b = u("https://example.com/b");
        for t in [10, 20, 30] {
            s.record_visit(&a, "A", t).unwrap();
        }
        s.record_visit(&b, "B", 20).unwrap();
        s.clear_history(20, 30).unwrap();
        let all = s.recent_history(10, None).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].url, a);
        assert_eq!(all[0].visit_count, 1);
        assert_eq!(all[0].last_visit, 10);
        assert!(s.search_history("B", 10).unwrap().is_empty());
        assert_eq!(s.visit_rows(&b), 0);
    }

    #[test]
    fn delete_url_removes_everything() {
        let mut s = Storage::open_in_memory().unwrap();
        let a = u("https://example.com/a");
        s.record_visit(&a, "Alpha", 1).unwrap();
        s.record_visit(&a, "Alpha", 2).unwrap();
        s.delete_url(&a).unwrap();
        s.delete_url(&a).unwrap();
        assert!(s.recent_history(10, None).unwrap().is_empty());
        assert!(s.search_history("alpha", 10).unwrap().is_empty());
        assert_eq!(s.visit_rows(&a), 0);
    }

    #[test]
    fn unparsable_stored_urls_are_skipped() {
        let mut s = Storage::open_in_memory().unwrap();
        s.record_visit(&u("https://example.com/ok"), "ok", 5)
            .unwrap();
        s.conn
            .execute(
                "INSERT INTO urls(url, title, visit_count, last_visit) VALUES ('not a url', 'bad', 1, 9)",
                [],
            )
            .unwrap();
        let all = s.recent_history(10, None).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(s.search_history("bad", 10).unwrap().len(), 0);
    }
}
