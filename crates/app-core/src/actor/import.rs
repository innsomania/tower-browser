//! Importing bookmarks, history and logins read from another browser.
//!
//! The files are read on a blocking thread by the handle; these functions
//! only write the already read data, in small batches, so the actor stays
//! responsive. Nothing here logs passwords or file contents.

use std::collections::{HashMap, HashSet};

use core_import::{ImportedBookmark, ImportedLogin, ImportedVisit};
use core_passwords::{open, origin_of, seal};
use core_storage::BookmarkId;
use engine_api::{Url, ViewId};
use zeroize::Zeroize;

use super::Actor;
use crate::AppError;

impl Actor {
    /// Fails for an unknown view and for a private or protected window: an
    /// import writes the normal profile.
    pub(super) fn import_check(&self, view: ViewId) -> Result<(), AppError> {
        self.require_view(view)?;
        if self.windows.is_private_view(view) || self.windows.is_protected_view(view) {
            return Err(AppError::ImportRefused);
        }
        Ok(())
    }

    /// Adds `items` under the root folder `folder` (created when missing),
    /// keeping their folder tree. An address that is already bookmarked
    /// anywhere is skipped. Returns `(added, skipped)`.
    pub(super) fn import_bookmarks(
        &mut self,
        view: ViewId,
        folder: &str,
        items: Vec<ImportedBookmark>,
    ) -> Result<(usize, usize), AppError> {
        self.import_check(view)?;
        let mut known: HashSet<String> = self
            .storage
            .all_bookmarks()?
            .into_iter()
            .filter_map(|b| b.url.map(String::from))
            .collect();
        let now = (self.config.clock)();
        let mut folders: HashMap<Vec<String>, BookmarkId> = HashMap::new();
        let (mut added, mut skipped) = (0, 0);
        for item in items {
            let Ok(url) = Url::parse(&item.url) else {
                skipped += 1;
                continue;
            };
            if !known.insert(url.to_string()) {
                skipped += 1;
                continue;
            }
            let mut path = vec![folder.to_owned()];
            path.extend(item.folder_path.iter().cloned());
            let parent = self.import_folder(&path, &mut folders, now)?;
            self.storage
                .add_bookmark(Some(parent), item.title.trim(), &url, now)?;
            added += 1;
        }
        self.refresh_bookmarked();
        Ok((added, skipped))
    }

    /// The folder for `path` (outermost first, below the root level), found
    /// or created along the way. `cache` remembers folders made in this batch.
    fn import_folder(
        &mut self,
        path: &[String],
        cache: &mut HashMap<Vec<String>, BookmarkId>,
        now: i64,
    ) -> Result<BookmarkId, AppError> {
        let mut parent: Option<BookmarkId> = None;
        for depth in 1..=path.len() {
            let key = path[..depth].to_vec();
            let id = if let Some(id) = cache.get(&key) {
                *id
            } else {
                let name = &path[depth - 1];
                let existing = self
                    .storage
                    .children(parent)?
                    .into_iter()
                    .find(|c| c.kind == core_storage::BookmarkKind::Folder && c.title == *name)
                    .map(|c| c.id);
                let id = match existing {
                    Some(id) => id,
                    None => self.storage.add_folder(parent, name, now)?,
                };
                cache.insert(key, id);
                id
            };
            parent = Some(id);
        }
        parent.ok_or(AppError::Storage(core_storage::StorageError::NotFound))
    }

    /// Adds visits with their original times. Returns `(added, skipped)`;
    /// a visit of the same address at the same time counts as skipped.
    pub(super) fn import_visits(
        &mut self,
        view: ViewId,
        items: &[ImportedVisit],
    ) -> Result<(usize, usize), AppError> {
        self.import_check(view)?;
        let mut batch = Vec::with_capacity(items.len());
        let mut skipped = 0;
        for item in items {
            match Url::parse(&item.url) {
                Ok(url) => batch.push((
                    url,
                    item.title.trim().to_owned(),
                    item.at_unix.saturating_mul(1000),
                )),
                Err(_) => skipped += 1,
            }
        }
        let added = self.storage.import_visits(&batch)?;
        Ok((added, skipped + batch.len() - added))
    }

    /// Stores logins read from a CSV file through the same sealing as a login
    /// saved from a page. A login that exists with the same password is left
    /// alone (skipped); with another password it is overwritten (updated).
    /// Returns `(added, updated, skipped)`.
    pub(super) fn import_logins(
        &mut self,
        view: ViewId,
        items: &[ImportedLogin],
    ) -> Result<(usize, usize, usize), AppError> {
        self.import_check(view)?;
        let key = self.password_key()?;
        let now = (self.config.clock)();
        let (mut added, mut updated, mut skipped) = (0, 0, 0);
        for item in items {
            let Some(origin) = origin_of(&item.url) else {
                skipped += 1;
                continue;
            };
            if item.password.is_empty() {
                skipped += 1;
                continue;
            }
            let existing = self
                .storage
                .logins_for_origin(&origin)?
                .into_iter()
                .find(|r| r.username == item.username);
            if let Some(row) = &existing
                && let Ok(mut plain) = open(&key, &row.password)
            {
                let same = plain == item.password.as_bytes();
                plain.zeroize();
                if same {
                    skipped += 1;
                    continue;
                }
            }
            let sealed = seal(&key, item.password.as_bytes())?;
            self.storage
                .save_login(&origin, &item.username, &sealed, now)?;
            if existing.is_some() {
                updated += 1;
            } else {
                added += 1;
            }
        }
        self.refresh_login_origins();
        Ok((added, updated, skipped))
    }
}
