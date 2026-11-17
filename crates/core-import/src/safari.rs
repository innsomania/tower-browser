//! Safari: `Bookmarks.plist` (binary plist) and `History.db`.
//!
//! macOS protects these files; without Full Disk Access every read fails with
//! a permission error, reported as [`ImportError::NeedsFullDiskAccess`].

use std::path::{Path, PathBuf};

use plist::{Dictionary, Value};

use crate::tempcopy::with_copy;
use crate::{ImportError, Imported, ImportedBookmark, ImportedVisit, db_error, io_error, web_url};

/// Seconds between 2001-01-01 (Core Data time origin) and the Unix epoch.
const CORE_DATA_TO_UNIX_SECS: f64 = 978_307_200.0;

/// `~/Library/Safari`.
pub(crate) fn dir(home: &Path) -> PathBuf {
    home.join("Library/Safari")
}

/// Safari counts as installed when its folder exists, or when macOS refuses
/// even to look at it (a protected folder is still there).
pub(crate) fn installed(home: &Path) -> bool {
    match std::fs::metadata(dir(home)) {
        Ok(meta) => meta.is_dir(),
        Err(err) => err.kind() == std::io::ErrorKind::PermissionDenied,
    }
}

/// Core Data time (seconds since 2001) to Unix seconds.
pub(crate) fn core_data_to_unix(secs: f64) -> i64 {
    #[allow(clippy::cast_possible_truncation)]
    {
        (secs + CORE_DATA_TO_UNIX_SECS).floor() as i64
    }
}

/// Reads `Bookmarks.plist`, skipping the Reading List and the history proxy.
pub(crate) fn bookmarks(path: &Path) -> Result<Imported<ImportedBookmark>, ImportError> {
    let file = std::fs::File::open(path).map_err(|e| io_error(&e, path))?;
    let root = Value::from_reader(std::io::BufReader::new(file))
        .map_err(|e| ImportError::Format(format!("Bookmarks.plist: {e}")))?;
    let dict = root
        .as_dictionary()
        .ok_or_else(|| ImportError::Format("Bookmarks.plist is not a dictionary".into()))?;
    let mut out = Imported::default();
    walk(dict, &mut Vec::new(), &mut out, 0);
    Ok(out)
}

fn folder_name(raw: &str) -> &str {
    match raw {
        "BookmarksBar" => "Favorites",
        "BookmarksMenu" => "Bookmarks Menu",
        other => other,
    }
}

fn walk(
    folder: &Dictionary,
    path: &mut Vec<String>,
    out: &mut Imported<ImportedBookmark>,
    depth: usize,
) {
    if depth > 64 {
        return;
    }
    let Some(children) = folder.get("Children").and_then(Value::as_array) else {
        return;
    };
    for child in children.iter().filter_map(Value::as_dictionary) {
        let title = child.get("Title").and_then(Value::as_string).unwrap_or("");
        match child.get("WebBookmarkType").and_then(Value::as_string) {
            Some("WebBookmarkTypeList") => {
                // The Reading List holds saved pages, not bookmarks.
                if title == "com.apple.ReadingList" {
                    continue;
                }
                path.push(folder_name(title).to_owned());
                walk(child, path, out, depth + 1);
                path.pop();
            }
            Some("WebBookmarkTypeLeaf") => {
                let raw = child
                    .get("URLString")
                    .and_then(Value::as_string)
                    .unwrap_or("");
                let title = child
                    .get("URIDictionary")
                    .and_then(Value::as_dictionary)
                    .and_then(|d| d.get("title"))
                    .and_then(Value::as_string)
                    .unwrap_or("");
                match web_url(raw) {
                    Some(url) => out.items.push(ImportedBookmark {
                        title: title.to_owned(),
                        url,
                        folder_path: path.clone(),
                    }),
                    None => out.skipped += 1,
                }
            }
            // "WebBookmarkTypeProxy" is the History entry: not a bookmark.
            _ => {}
        }
    }
}

/// Reads the newest `cap` visits of `History.db`.
pub(crate) fn history(path: &Path, cap: usize) -> Result<Imported<ImportedVisit>, ImportError> {
    with_copy(path, |conn| {
        let mut stmt = conn
            .prepare(
                "SELECT i.url, v.title, v.visit_time FROM history_visits v \
                 JOIN history_items i ON i.id = v.history_item ORDER BY v.visit_time DESC",
            )
            .map_err(|e| db_error(&e))?;
        let mut rows = stmt.query([]).map_err(|e| db_error(&e))?;
        let mut out = Imported::default();
        while out.items.len() < cap {
            let Some(row) = rows.next().map_err(|e| db_error(&e))? else {
                break;
            };
            let raw: String = row.get(0).map_err(|e| db_error(&e))?;
            let title: Option<String> = row.get(1).map_err(|e| db_error(&e))?;
            let time: f64 = row.get(2).map_err(|e| db_error(&e))?;
            match web_url(&raw) {
                Some(url) => out.items.push(ImportedVisit {
                    url,
                    title: title.unwrap_or_default(),
                    at_unix: core_data_to_unix(time),
                }),
                None => out.skipped += 1,
            }
        }
        Ok(out)
    })
}
