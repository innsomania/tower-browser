//! Bookmark tree: folders and bookmarks with dense sibling positions.

use rusqlite::{OptionalExtension, Transaction, params};
use url::Url;

use crate::{Storage, StorageError};

/// Identifier of a bookmark or folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BookmarkId(pub i64);

/// Whether a node is a folder or a bookmark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BookmarkKind {
    /// A container of other nodes.
    Folder,
    /// A link to a page.
    Bookmark,
}

/// A node of the bookmark tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bookmark {
    /// Node id.
    pub id: BookmarkId,
    /// Parent folder; `None` for the root level.
    pub parent: Option<BookmarkId>,
    /// Folder or bookmark.
    pub kind: BookmarkKind,
    /// Display title.
    pub title: String,
    /// Address; `None` for folders.
    pub url: Option<Url>,
    /// Zero-based position among siblings.
    pub position: u32,
    /// Creation time, Unix milliseconds.
    pub created_at: i64,
}

const COLS: &str = "id, parent_id, kind, title, url, position, created_at";

fn map_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Option<Bookmark>> {
    let kind = match r.get::<_, String>(2)?.as_str() {
        "folder" => BookmarkKind::Folder,
        _ => BookmarkKind::Bookmark,
    };
    let raw_url: Option<String> = r.get(4)?;
    let url = match (kind, raw_url) {
        (BookmarkKind::Folder, _) => None,
        (BookmarkKind::Bookmark, Some(u)) => match Url::parse(&u) {
            Ok(u) => Some(u),
            Err(_) => return Ok(None),
        },
        (BookmarkKind::Bookmark, None) => return Ok(None),
    };
    Ok(Some(Bookmark {
        id: BookmarkId(r.get(0)?),
        parent: r.get::<_, Option<i64>>(1)?.map(BookmarkId),
        kind,
        title: r.get(3)?,
        url,
        position: u32::try_from(r.get::<_, i64>(5)?).unwrap_or(0),
        created_at: r.get(6)?,
    }))
}

fn parent_of(tx: &Transaction<'_>, id: i64) -> Result<Option<i64>, StorageError> {
    tx.query_row("SELECT parent_id FROM bookmarks WHERE id = ?1", [id], |r| {
        r.get(0)
    })
    .optional()?
    .ok_or(StorageError::NotFound)
}

fn require_folder(tx: &Transaction<'_>, parent: Option<BookmarkId>) -> Result<(), StorageError> {
    let Some(p) = parent else { return Ok(()) };
    let kind: Option<String> = tx
        .query_row("SELECT kind FROM bookmarks WHERE id = ?1", [p.0], |r| {
            r.get(0)
        })
        .optional()?;
    match kind.as_deref() {
        Some("folder") => Ok(()),
        _ => Err(StorageError::InvalidParent),
    }
}

fn sibling_ids(
    tx: &Transaction<'_>,
    parent: Option<i64>,
    exclude: Option<i64>,
) -> Result<Vec<i64>, StorageError> {
    let mut stmt = tx.prepare(
        "SELECT id FROM bookmarks WHERE parent_id IS ?1 AND id IS NOT ?2 ORDER BY position, id",
    )?;
    Ok(stmt
        .query_map(params![parent, exclude], |r| r.get(0))?
        .collect::<Result<Vec<_>, _>>()?)
}

fn renumber(tx: &Transaction<'_>, parent: Option<i64>, ids: &[i64]) -> Result<(), StorageError> {
    for (pos, id) in ids.iter().enumerate() {
        tx.execute(
            "UPDATE bookmarks SET parent_id = ?1, position = ?2 WHERE id = ?3",
            params![parent, i64::try_from(pos).unwrap_or(i64::MAX), id],
        )?;
    }
    Ok(())
}

impl Storage {
    fn add_node(
        &mut self,
        parent: Option<BookmarkId>,
        kind: &str,
        title: &str,
        url: Option<&Url>,
        at: i64,
    ) -> Result<BookmarkId, StorageError> {
        let tx = self.conn.transaction()?;
        require_folder(&tx, parent)?;
        let pos = sibling_ids(&tx, parent.map(|p| p.0), None)?.len();
        tx.execute(
            "INSERT INTO bookmarks(parent_id, kind, title, url, position, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                parent.map(|p| p.0),
                kind,
                title,
                url.map(Url::as_str),
                i64::try_from(pos).unwrap_or(i64::MAX),
                at
            ],
        )?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(BookmarkId(id))
    }

    /// Appends a folder to `parent` (`None` = root level).
    pub fn add_folder(
        &mut self,
        parent: Option<BookmarkId>,
        title: &str,
        at: i64,
    ) -> Result<BookmarkId, StorageError> {
        self.add_node(parent, "folder", title, None, at)
    }

    /// Appends a bookmark to `parent` (`None` = root level).
    pub fn add_bookmark(
        &mut self,
        parent: Option<BookmarkId>,
        title: &str,
        url: &Url,
        at: i64,
    ) -> Result<BookmarkId, StorageError> {
        self.add_node(parent, "bookmark", title, Some(url), at)
    }

    /// Children of `parent` ordered by position. Entries with unparsable urls are skipped.
    pub fn children(&self, parent: Option<BookmarkId>) -> Result<Vec<Bookmark>, StorageError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLS} FROM bookmarks WHERE parent_id IS ?1 ORDER BY position, id"
        ))?;
        let rows = stmt
            .query_map([parent.map(|p| p.0)], map_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows.into_iter().flatten().collect())
    }

    /// Moves `id` under `new_parent` at `index` (clamped to the end).
    pub fn move_bookmark(
        &mut self,
        id: BookmarkId,
        new_parent: Option<BookmarkId>,
        index: usize,
    ) -> Result<(), StorageError> {
        let tx = self.conn.transaction()?;
        let old_parent = parent_of(&tx, id.0)?;
        require_folder(&tx, new_parent)?;
        // Walk from the target up to the root; hitting `id` means a cycle.
        let mut cursor = new_parent.map(|p| p.0);
        while let Some(c) = cursor {
            if c == id.0 {
                return Err(StorageError::InvalidMove);
            }
            cursor = parent_of(&tx, c)?;
        }
        let new_parent_raw = new_parent.map(|p| p.0);
        let mut target = sibling_ids(&tx, new_parent_raw, Some(id.0))?;
        target.insert(index.min(target.len()), id.0);
        if old_parent != new_parent_raw {
            let old = sibling_ids(&tx, old_parent, Some(id.0))?;
            renumber(&tx, old_parent, &old)?;
        }
        renumber(&tx, new_parent_raw, &target)?;
        tx.commit()?;
        Ok(())
    }

    /// Changes the title of a bookmark or folder.
    pub fn rename(&mut self, id: BookmarkId, title: &str) -> Result<(), StorageError> {
        let n = self.conn.execute(
            "UPDATE bookmarks SET title = ?1 WHERE id = ?2",
            params![title, id.0],
        )?;
        if n == 0 {
            return Err(StorageError::NotFound);
        }
        Ok(())
    }

    /// Deletes a bookmark, or a folder together with its whole subtree.
    pub fn delete_bookmark(&mut self, id: BookmarkId) -> Result<(), StorageError> {
        let tx = self.conn.transaction()?;
        let parent = parent_of(&tx, id.0)?;
        tx.execute("DELETE FROM bookmarks WHERE id = ?1", [id.0])?;
        let rest = sibling_ids(&tx, parent, None)?;
        renumber(&tx, parent, &rest)?;
        tx.commit()?;
        Ok(())
    }

    /// All bookmarks pointing at `url`, oldest first.
    pub fn bookmarks_for_url(&self, url: &Url) -> Result<Vec<Bookmark>, StorageError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLS} FROM bookmarks WHERE kind = 'bookmark' AND url = ?1
             ORDER BY created_at, id"
        ))?;
        let rows = stmt
            .query_map([url.as_str()], map_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows.into_iter().flatten().collect())
    }

    /// Every bookmark (folders are skipped, nesting is flattened), newest first.
    pub fn all_bookmarks(&self) -> Result<Vec<Bookmark>, StorageError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLS} FROM bookmarks WHERE kind = 'bookmark'
             ORDER BY created_at DESC, id DESC"
        ))?;
        let rows = stmt
            .query_map([], map_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows.into_iter().flatten().collect())
    }

    /// Bookmarks whose title or address contains `query` (case-insensitive),
    /// newest first, at most `limit`. Folders are never returned; an empty
    /// (or blank) query matches nothing.
    pub fn search_bookmarks(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<Bookmark>, StorageError> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self
            .all_bookmarks()?
            .into_iter()
            .filter(|b| {
                b.title.to_lowercase().contains(&needle)
                    || b.url
                        .as_ref()
                        .is_some_and(|u| u.as_str().to_lowercase().contains(&needle))
            })
            .take(limit)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    fn titles(s: &Storage, p: Option<BookmarkId>) -> Vec<String> {
        let kids = s.children(p).unwrap();
        for (i, k) in kids.iter().enumerate() {
            assert_eq!(k.position as usize, i, "positions must be dense");
        }
        kids.into_iter().map(|k| k.title).collect()
    }

    fn count(s: &Storage) -> i64 {
        s.conn
            .query_row("SELECT count(*) FROM bookmarks", [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn add_and_children() {
        let mut s = Storage::open_in_memory().unwrap();
        let f = s.add_folder(None, "F", 1).unwrap();
        let b = s
            .add_bookmark(Some(f), "B", &u("https://a.example/"), 2)
            .unwrap();
        s.add_bookmark(None, "R", &u("https://r.example/"), 3)
            .unwrap();
        assert_eq!(titles(&s, None), ["F", "R"]);
        let kids = s.children(Some(f)).unwrap();
        assert_eq!(kids.len(), 1);
        assert_eq!(kids[0].id, b);
        assert_eq!(kids[0].parent, Some(f));
        assert_eq!(kids[0].kind, BookmarkKind::Bookmark);
        assert_eq!(kids[0].url, Some(u("https://a.example/")));
        assert_eq!(kids[0].created_at, 2);
        let root = s.children(None).unwrap();
        assert_eq!(root[0].kind, BookmarkKind::Folder);
        assert!(root[0].url.is_none());
    }

    #[test]
    fn invalid_parent() {
        let mut s = Storage::open_in_memory().unwrap();
        let b = s
            .add_bookmark(None, "B", &u("https://a.example/"), 1)
            .unwrap();
        assert!(matches!(
            s.add_folder(Some(b), "x", 2),
            Err(StorageError::InvalidParent)
        ));
        assert!(matches!(
            s.add_bookmark(Some(BookmarkId(999)), "x", &u("https://a.example/"), 2),
            Err(StorageError::InvalidParent)
        ));
        assert!(matches!(
            s.move_bookmark(b, Some(b), 0),
            Err(StorageError::InvalidParent)
        ));
    }

    #[test]
    fn move_within_and_across_folders() {
        let mut s = Storage::open_in_memory().unwrap();
        let url = u("https://a.example/");
        let a = s.add_bookmark(None, "a", &url, 1).unwrap();
        let _b = s.add_bookmark(None, "b", &url, 2).unwrap();
        let _c = s.add_bookmark(None, "c", &url, 3).unwrap();
        let f = s.add_folder(None, "f", 4).unwrap();
        s.move_bookmark(a, None, 2).unwrap();
        assert_eq!(titles(&s, None), ["b", "c", "a", "f"]);
        s.move_bookmark(a, None, 0).unwrap();
        assert_eq!(titles(&s, None), ["a", "b", "c", "f"]);
        s.move_bookmark(a, Some(f), 99).unwrap();
        assert_eq!(titles(&s, None), ["b", "c", "f"]);
        assert_eq!(titles(&s, Some(f)), ["a"]);
        let b = s.children(None).unwrap()[0].id;
        s.move_bookmark(b, Some(f), 0).unwrap();
        assert_eq!(titles(&s, Some(f)), ["b", "a"]);
        assert_eq!(titles(&s, None), ["c", "f"]);
        s.move_bookmark(a, None, 1).unwrap();
        assert_eq!(titles(&s, None), ["c", "a", "f"]);
        assert_eq!(titles(&s, Some(f)), ["b"]);
        assert!(matches!(
            s.move_bookmark(BookmarkId(999), None, 0),
            Err(StorageError::NotFound)
        ));
    }

    #[test]
    fn move_into_self_or_descendant_rejected() {
        let mut s = Storage::open_in_memory().unwrap();
        let a = s.add_folder(None, "a", 1).unwrap();
        let b = s.add_folder(Some(a), "b", 2).unwrap();
        let c = s.add_folder(Some(b), "c", 3).unwrap();
        for target in [a, b, c] {
            assert!(matches!(
                s.move_bookmark(a, Some(target), 0),
                Err(StorageError::InvalidMove)
            ));
        }
        s.move_bookmark(c, None, 0).unwrap();
        assert_eq!(titles(&s, None), ["c", "a"]);
        assert_eq!(titles(&s, Some(a)), ["b"]);
    }

    #[test]
    fn delete_subtree_and_densify() {
        let mut s = Storage::open_in_memory().unwrap();
        let url = u("https://a.example/");
        s.add_bookmark(None, "x", &url, 1).unwrap();
        let f = s.add_folder(None, "f", 2).unwrap();
        s.add_bookmark(None, "y", &url, 3).unwrap();
        let g = s.add_folder(Some(f), "g", 4).unwrap();
        s.add_bookmark(Some(g), "deep", &url, 5).unwrap();
        s.add_bookmark(Some(f), "k", &url, 6).unwrap();
        assert_eq!(count(&s), 6);
        s.delete_bookmark(f).unwrap();
        assert_eq!(titles(&s, None), ["x", "y"]);
        assert_eq!(count(&s), 2);
        assert!(matches!(s.delete_bookmark(f), Err(StorageError::NotFound)));
        let x = s.children(None).unwrap()[0].id;
        s.delete_bookmark(x).unwrap();
        assert_eq!(titles(&s, None), ["y"]);
    }

    #[test]
    fn rename_and_lookup_by_url() {
        let mut s = Storage::open_in_memory().unwrap();
        let url = u("https://a.example/page");
        let f = s.add_folder(None, "f", 1).unwrap();
        let b1 = s.add_bookmark(Some(f), "one", &url, 20).unwrap();
        let b2 = s.add_bookmark(None, "two", &url, 10).unwrap();
        s.add_bookmark(None, "other", &u("https://b.example/"), 5)
            .unwrap();
        let found = s.bookmarks_for_url(&url).unwrap();
        assert_eq!(found.iter().map(|b| b.id).collect::<Vec<_>>(), vec![b2, b1]);
        s.rename(b1, "uno").unwrap();
        assert_eq!(s.children(Some(f)).unwrap()[0].title, "uno");
        assert!(matches!(
            s.rename(BookmarkId(999), "x"),
            Err(StorageError::NotFound)
        ));
        assert!(
            s.bookmarks_for_url(&u("https://none.example/"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn search_matches_title_and_url_case_insensitively() {
        let mut s = Storage::open_in_memory().unwrap();
        let f = s.add_folder(None, "Rust folder", 1).unwrap();
        s.add_bookmark(Some(f), "Rust Book", &u("https://doc.example/book"), 10)
            .unwrap();
        s.add_bookmark(None, "Other", &u("https://RUSTlang.example/x"), 20)
            .unwrap();
        s.add_bookmark(None, "Unrelated", &u("https://c.example/"), 30)
            .unwrap();
        let hits = s.search_bookmarks("rUsT", 10).unwrap();
        let titles: Vec<_> = hits.iter().map(|b| b.title.as_str()).collect();
        // Folder title matches but folders are skipped; newest first.
        assert_eq!(titles, ["Other", "Rust Book"]);
        assert!(s.search_bookmarks("  ", 10).unwrap().is_empty());
        assert!(s.search_bookmarks("zzz", 10).unwrap().is_empty());
    }

    #[test]
    fn search_respects_limit_and_all_is_newest_first() {
        let mut s = Storage::open_in_memory().unwrap();
        let f = s.add_folder(None, "f", 1).unwrap();
        for (i, t) in ["a", "b", "c"].iter().enumerate() {
            let parent = if i == 1 { Some(f) } else { None };
            s.add_bookmark(
                parent,
                t,
                &u(&format!("https://x.example/{t}")),
                10 + i as i64,
            )
            .unwrap();
        }
        let all: Vec<_> = s
            .all_bookmarks()
            .unwrap()
            .into_iter()
            .map(|b| b.title)
            .collect();
        assert_eq!(all, ["c", "b", "a"]);
        let hits = s.search_bookmarks("x.example", 2).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].title, "c");
    }
}
