//! Readers for the bookmarks, history and passwords of other browsers.
//!
//! This crate only reads: it returns plain data and never writes anywhere
//! except to its own temporary directory, and never touches another browser's
//! files in place.
//!
//! - Chromium family (Chrome, Edge, Brave, Arc, Vivaldi): the `Bookmarks`
//!   JSON file and the `History` SQLite file of the `Default` profile.
//! - Safari: `Bookmarks.plist` (binary plist) and `History.db`. macOS only
//!   lets an app read them with Full Disk Access, which shows up as
//!   [`ImportError::NeedsFullDiskAccess`].
//! - Firefox: `places.sqlite` of the profile named in `profiles.ini`
//!   (the install default, else the profile marked default, else the first).
//! - Passwords: a CSV export only ([`Source::PasswordCsv`]). Encrypted
//!   password stores and other browsers' keychain items are never read.
//!
//! SQLite files are copied (with their `-wal` / `-shm` files) into a private
//! temporary directory and opened read-only there, because the other browser
//! may be running and hold a lock. The copy is deleted afterwards.
//!
//! Only `http` and `https` addresses are imported; every other address is
//! counted in [`Imported::skipped`]. History is capped at the newest
//! [`HISTORY_CAP`] visits per source. Only the `Default` profile of the
//! Chromium family is read, and empty bookmark folders are not reproduced.

mod chromium;
mod csv_passwords;
mod firefox;
mod safari;
mod tempcopy;

#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use url::Url;
use zeroize::Zeroize;

/// The newest visits kept per source when importing history.
pub const HISTORY_CAP: usize = 50_000;

/// A browser of the Chromium family.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChromiumKind {
    /// Google Chrome.
    Chrome,
    /// Microsoft Edge.
    Edge,
    /// Brave.
    Brave,
    /// Arc.
    Arc,
    /// Vivaldi.
    Vivaldi,
}

impl ChromiumKind {
    /// Every kind, in the order they are offered.
    pub const ALL: [ChromiumKind; 5] = [
        ChromiumKind::Chrome,
        ChromiumKind::Edge,
        ChromiumKind::Brave,
        ChromiumKind::Arc,
        ChromiumKind::Vivaldi,
    ];

    /// The display name (`Chrome`, `Edge`, ...).
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            ChromiumKind::Chrome => "Chrome",
            ChromiumKind::Edge => "Edge",
            ChromiumKind::Brave => "Brave",
            ChromiumKind::Arc => "Arc",
            ChromiumKind::Vivaldi => "Vivaldi",
        }
    }

    /// The `Default` profile directory below `home` on macOS.
    #[must_use]
    pub fn profile_dir(self, home: &Path) -> PathBuf {
        let rel = match self {
            ChromiumKind::Chrome => "Google/Chrome/Default",
            ChromiumKind::Edge => "Microsoft Edge/Default",
            ChromiumKind::Brave => "BraveSoftware/Brave-Browser/Default",
            ChromiumKind::Arc => "Arc/User Data/Default",
            ChromiumKind::Vivaldi => "Vivaldi/Default",
        };
        app_support(home).join(rel)
    }
}

/// Where data can be imported from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// A browser of the Chromium family.
    Chromium(ChromiumKind),
    /// Safari.
    Safari,
    /// Firefox.
    Firefox,
    /// A password CSV file chosen by the user.
    PasswordCsv(PathBuf),
}

impl Source {
    /// The display name of the browser (`Chrome`, `Safari`, ...); `CSV file`
    /// for a password file.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Source::Chromium(kind) => kind.name(),
            Source::Safari => "Safari",
            Source::Firefox => "Firefox",
            Source::PasswordCsv(_) => "CSV file",
        }
    }
}

/// Why an import failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ImportError {
    /// macOS refused to read Safari data: the app needs Full Disk Access.
    #[error("Full Disk Access is needed to read this data")]
    NeedsFullDiskAccess,
    /// The file does not exist.
    #[error("not found: {0}")]
    NotFound(String),
    /// Another read or copy problem.
    #[error("cannot read: {0}")]
    Io(String),
    /// The file is not in the expected format.
    #[error("unexpected format: {0}")]
    Format(String),
    /// The SQLite file could not be opened or queried.
    #[error("database: {0}")]
    Database(String),
    /// This source has no data of the requested kind.
    #[error("not supported for this source")]
    Unsupported,
}

/// A bookmark found in another browser.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedBookmark {
    /// Display title (may be empty).
    pub title: String,
    /// The `http` or `https` address.
    pub url: String,
    /// The folders it sits in, outermost first (empty at the top level).
    pub folder_path: Vec<String>,
}

/// A page visit found in another browser.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedVisit {
    /// The `http` or `https` address.
    pub url: String,
    /// The page title (may be empty).
    pub title: String,
    /// When it was visited, Unix seconds.
    pub at_unix: i64,
}

/// A saved login read from a CSV file. The password is overwritten in memory
/// when the value is dropped and never shown by `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct ImportedLogin {
    /// The page address.
    pub url: String,
    /// The user name (may be empty).
    pub username: String,
    /// The plain password.
    pub password: String,
}

impl std::fmt::Debug for ImportedLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImportedLogin")
            .field("url", &self.url)
            .field("username", &self.username)
            .field("password", &"<hidden>")
            .finish()
    }
}

impl Drop for ImportedLogin {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}

/// What a reader found, and how many entries it left out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Imported<T> {
    /// The entries that can be imported.
    pub items: Vec<T>,
    /// Entries left out: not `http` / `https`, or rows missing a required value.
    pub skipped: usize,
}

impl<T> Default for Imported<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            skipped: 0,
        }
    }
}

/// `~/Library/Application Support`.
fn app_support(home: &Path) -> PathBuf {
    home.join("Library/Application Support")
}

/// The sources that are installed below `home`: a Chromium `Default` profile
/// or the Firefox profile exists, or the Safari folder exists (or is
/// protected, which still means Safari is there). A password CSV is never
/// listed. Order: Chrome, Edge, Brave, Arc, Vivaldi, Safari, Firefox.
#[must_use]
pub fn detect(home: &Path) -> Vec<Source> {
    let mut out: Vec<Source> = ChromiumKind::ALL
        .into_iter()
        .filter(|k| k.profile_dir(home).is_dir())
        .map(Source::Chromium)
        .collect();
    if safari::installed(home) {
        out.push(Source::Safari);
    }
    if firefox::profile_dir(home).is_some_and(|p| p.is_dir()) {
        out.push(Source::Firefox);
    }
    out
}

/// Reads the bookmarks of `source`.
///
/// # Errors
/// [`ImportError::NeedsFullDiskAccess`] for protected Safari files,
/// [`ImportError::NotFound`], [`ImportError::Io`], [`ImportError::Format`],
/// [`ImportError::Database`], or [`ImportError::Unsupported`] for a CSV file.
pub fn read_bookmarks(
    source: &Source,
    home: &Path,
) -> Result<Imported<ImportedBookmark>, ImportError> {
    match source {
        Source::Chromium(kind) => chromium::bookmarks(&kind.profile_dir(home).join("Bookmarks")),
        Source::Safari => safari::bookmarks(&safari::dir(home).join("Bookmarks.plist")),
        Source::Firefox => firefox::bookmarks(&firefox_places(home)?),
        Source::PasswordCsv(_) => Err(ImportError::Unsupported),
    }
}

/// Reads the newest [`HISTORY_CAP`] visits of `source`, newest first.
///
/// # Errors
/// Same as [`read_bookmarks`].
pub fn read_history(source: &Source, home: &Path) -> Result<Imported<ImportedVisit>, ImportError> {
    match source {
        Source::Chromium(kind) => {
            chromium::history(&kind.profile_dir(home).join("History"), HISTORY_CAP)
        }
        Source::Safari => safari::history(&safari::dir(home).join("History.db"), HISTORY_CAP),
        Source::Firefox => firefox::history(&firefox_places(home)?, HISTORY_CAP),
        Source::PasswordCsv(_) => Err(ImportError::Unsupported),
    }
}

/// Reads the logins of a password CSV file. Only [`Source::PasswordCsv`]
/// holds passwords; every other source is [`ImportError::Unsupported`].
///
/// # Errors
/// [`ImportError::NotFound`], [`ImportError::Io`], [`ImportError::Format`]
/// (no `url` or no `password` column), or [`ImportError::Unsupported`].
pub fn read_logins(source: &Source) -> Result<Imported<ImportedLogin>, ImportError> {
    match source {
        Source::PasswordCsv(path) => csv_passwords::logins(path),
        _ => Err(ImportError::Unsupported),
    }
}

fn firefox_places(home: &Path) -> Result<PathBuf, ImportError> {
    firefox::profile_dir(home)
        .map(|p| p.join("places.sqlite"))
        .ok_or_else(|| ImportError::NotFound("Firefox profile".into()))
}

/// The normalized address when it is an `http` or `https` page with a host.
pub(crate) fn web_url(raw: &str) -> Option<String> {
    let url = Url::parse(raw.trim()).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.host_str().is_some()).then(|| url.into())
}

/// Maps an I/O error. A permission error on a protected file is
/// [`ImportError::NeedsFullDiskAccess`].
pub(crate) fn io_error(err: &std::io::Error, path: &Path) -> ImportError {
    match err.kind() {
        std::io::ErrorKind::PermissionDenied => ImportError::NeedsFullDiskAccess,
        std::io::ErrorKind::NotFound => ImportError::NotFound(
            path.file_name()
                .map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned()),
        ),
        kind => ImportError::Io(format!("{kind}")),
    }
}

pub(crate) fn db_error(err: &rusqlite::Error) -> ImportError {
    ImportError::Database(err.to_string())
}
