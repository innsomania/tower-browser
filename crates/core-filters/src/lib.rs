//! Filter-list download and on-disk cache for the privacy engine, plus the
//! dangerous-site list ([`danger`]).
//!
//! This is the only place that talks to the network for privacy purposes. It
//! downloads two kinds of public lists: the ad/tracker filter lists (cache
//! directory `filters`) and the open phishing-domain list of the dangerous-site
//! warning (cache directory `danger`, see [`danger::default_danger_sources`]).
//! Both use the same client and cache code, so the rules below hold for both.
//! Requests carry no user data: no cookies, no referer, no query parameters, a
//! fixed `User-Agent` of `Oxira-FilterUpdater` (no version, OS or ID). Only
//! `GET` is used, with the `If-None-Match` / `If-Modified-Since` headers when a
//! cached copy exists. Nothing is logged or sent anywhere else.
//!
//! Disk layout inside the cache directory (all writes are atomic: a temp file
//! in the same directory, then a rename):
//!
//! - `<id>.txt`: the list body, exactly as downloaded.
//! - `<id>.meta`: text, one `key=value` line each: `etag`, `last_modified`
//!   (both omitted when the server sent none) and `fetched_at_ms`.
//! - `engine.bin`: [`PrivacyEngine::serialize`] output built from every
//!   `*.txt` file in the directory, in file-name order.
//!
//! One updater per cache directory is assumed.

use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use core_privacy::PrivacyEngine;
use reqwest::header::{ETAG, IF_MODIFIED_SINCE, IF_NONE_MATCH, LAST_MODIFIED};
use reqwest::{Client, StatusCode};
use url::Url;

pub mod danger;

pub use danger::{
    DangerCache, DangerList, DangerSource, TEST_DANGEROUS_HOST, default_danger_sources,
};

/// Fixed `User-Agent` sent with every request.
const USER_AGENT: &str = "Oxira-FilterUpdater";
/// A list fetched less than this long ago is not fetched again unless forced.
const UPDATE_INTERVAL_MS: i64 = 24 * 60 * 60 * 1000;
/// Hard cap on a downloaded list body.
const MAX_BODY_BYTES: usize = 20 * 1024 * 1024;
/// Per-request timeout.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum number of redirects followed.
const MAX_REDIRECTS: usize = 5;
const ENGINE_FILE: &str = "engine.bin";

/// Errors from this crate.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum FilterError {
    /// The HTTP client could not be built.
    #[error("cannot build HTTP client: {0}")]
    Client(String),
    /// A list id is empty or has characters other than `A-Z a-z 0-9 _ -`.
    #[error("invalid filter list id {0:?}")]
    InvalidId(String),
    /// Network failure or timeout.
    #[error("network error: {0}")]
    Network(String),
    /// The server answered with an unexpected status.
    #[error("unexpected HTTP status {0}")]
    Status(u16),
    /// The body exceeded the size cap.
    #[error("list is larger than {0} bytes")]
    TooLarge(usize),
    /// The body was empty.
    #[error("list is empty")]
    Empty,
    /// The body was not valid UTF-8.
    #[error("list is not valid UTF-8")]
    InvalidUtf8,
    /// A 304 arrived but no cached copy exists.
    #[error("304 Not Modified without a cached copy")]
    NoCachedCopy,
    /// Reading or writing the cache failed.
    #[error("cache I/O error: {0}")]
    Io(String),
}

/// A filter list to keep up to date.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterList {
    /// File-name-safe identifier (`A-Z a-z 0-9 _ -`), used for `<id>.txt` and `<id>.meta`.
    pub id: String,
    /// Where to download the list from.
    pub url: Url,
}

impl FilterList {
    /// Create a list entry.
    pub fn new(id: impl Into<String>, url: Url) -> Self {
        Self { id: id.into(), url }
    }
}

/// The default lists: `EasyList` and `EasyPrivacy`.
#[must_use]
pub fn default_lists() -> Vec<FilterList> {
    [
        ("easylist", "https://easylist.to/easylist/easylist.txt"),
        (
            "easyprivacy",
            "https://easylist.to/easylist/easyprivacy.txt",
        ),
    ]
    .into_iter()
    .filter_map(|(id, url)| Some(FilterList::new(id, Url::parse(url).ok()?)))
    .collect()
}

/// Build the HTTP client used for list downloads: fixed user agent, 30 s timeout,
/// no cookie store, no referer, at most 5 redirects, no proxy auto-detection.
///
/// # Errors
/// Returns [`FilterError::Client`] if the TLS backend cannot be initialised.
pub fn http_client() -> Result<Client, FilterError> {
    Client::builder()
        .user_agent(USER_AGENT)
        .timeout(REQUEST_TIMEOUT)
        .referer(false)
        .redirect(reqwest::redirect::Policy::limited(MAX_REDIRECTS))
        .build()
        .map_err(|e| FilterError::Client(e.to_string()))
}

/// Result for one list in an update run.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ListOutcome {
    /// A new body was downloaded and stored.
    Updated,
    /// The server answered 304; only the fetch time was refreshed.
    NotModified,
    /// Fetched less than 24 hours ago; no request was made.
    Skipped,
    /// The update failed; the previously cached copy was left untouched.
    Failed(String),
}

/// Result of [`FilterCache::update`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct UpdateReport {
    /// Outcome per list, in the order the lists were given: `(id, outcome)`.
    pub lists: Vec<(String, ListOutcome)>,
    /// Whether `engine.bin` was rebuilt.
    pub engine_rebuilt: bool,
    /// Why the rebuild failed, if it did (the old `engine.bin` is kept).
    pub engine_error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Meta {
    etag: Option<String>,
    last_modified: Option<String>,
    fetched_at_ms: i64,
}

impl Meta {
    fn render(&self) -> String {
        let mut s = String::new();
        if let Some(v) = &self.etag {
            let _ = writeln!(s, "etag={v}");
        }
        if let Some(v) = &self.last_modified {
            let _ = writeln!(s, "last_modified={v}");
        }
        let _ = writeln!(s, "fetched_at_ms={}", self.fetched_at_ms);
        s
    }

    /// Parse leniently; `None` when `fetched_at_ms` is missing or invalid.
    fn parse(text: &str) -> Option<Self> {
        let mut meta = Self::default();
        let mut fetched = None;
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            match k {
                "etag" => meta.etag = Some(v.to_owned()),
                "last_modified" => meta.last_modified = Some(v.to_owned()),
                "fetched_at_ms" => fetched = v.trim().parse().ok(),
                _ => {}
            }
        }
        meta.fetched_at_ms = fetched?;
        Some(meta)
    }
}

/// On-disk cache of filter lists plus the compiled engine.
#[derive(Clone, Debug)]
pub struct FilterCache {
    dir: PathBuf,
    max_body_bytes: usize,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn io_err(e: &std::io::Error) -> FilterError {
    FilterError::Io(e.to_string())
}

/// Write `bytes` to `path` atomically (temp file in the same directory, then rename).
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), FilterError> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.tmp"));
    let result = (|| {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(io_err(&e));
    }
    Ok(())
}

impl FilterCache {
    /// Use `dir` as the cache directory (created on first write).
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self::with_max_body_bytes(dir, MAX_BODY_BYTES)
    }

    pub(crate) fn with_max_body_bytes(dir: PathBuf, max_body_bytes: usize) -> Self {
        Self {
            dir,
            max_body_bytes,
        }
    }

    fn txt_path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.txt"))
    }

    fn meta_path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.meta"))
    }

    /// Cached metadata, only when the body file is readable too.
    fn read_meta(&self, id: &str) -> Option<Meta> {
        fs::metadata(self.txt_path(id)).ok()?;
        Meta::parse(&fs::read_to_string(self.meta_path(id)).ok()?)
    }

    /// Download one list into memory, enforcing the size cap while streaming.
    async fn download(
        &self,
        client: &Client,
        list: &FilterList,
        meta: Option<&Meta>,
    ) -> Result<Fetched, FilterError> {
        let mut req = client.get(list.url.clone());
        if let Some(m) = meta {
            if let Some(e) = &m.etag {
                req = req.header(IF_NONE_MATCH, e);
            }
            if let Some(l) = &m.last_modified {
                req = req.header(IF_MODIFIED_SINCE, l);
            }
        }
        let mut resp = req
            .send()
            .await
            .map_err(|e| FilterError::Network(e.without_url().to_string()))?;
        match resp.status() {
            StatusCode::NOT_MODIFIED if meta.is_some() => return Ok(Fetched::NotModified),
            StatusCode::NOT_MODIFIED => return Err(FilterError::NoCachedCopy),
            StatusCode::OK => {}
            s => return Err(FilterError::Status(s.as_u16())),
        }
        let header = |name| {
            resp.headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        let etag = header(ETAG);
        let last_modified = header(LAST_MODIFIED);
        if resp
            .content_length()
            .is_some_and(|n| n > self.max_body_bytes as u64)
        {
            return Err(FilterError::TooLarge(self.max_body_bytes));
        }
        let mut body = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| FilterError::Network(e.without_url().to_string()))?
        {
            if body.len() + chunk.len() > self.max_body_bytes {
                return Err(FilterError::TooLarge(self.max_body_bytes));
            }
            body.extend_from_slice(&chunk);
        }
        let text = String::from_utf8(body).map_err(|_| FilterError::InvalidUtf8)?;
        if text.trim().is_empty() {
            return Err(FilterError::Empty);
        }
        Ok(Fetched::Body {
            text,
            etag,
            last_modified,
        })
    }

    /// Fetch one list and update the cache. Returns the outcome and whether the
    /// body on disk changed.
    async fn update_one(
        &self,
        client: &Client,
        list: &FilterList,
        now_ms: i64,
        force: bool,
    ) -> (ListOutcome, bool) {
        if !valid_id(&list.id) {
            return (
                ListOutcome::Failed(FilterError::InvalidId(list.id.clone()).to_string()),
                false,
            );
        }
        let meta = self.read_meta(&list.id);
        if let Some(m) = &meta {
            let age = now_ms.saturating_sub(m.fetched_at_ms);
            if !force && (0..UPDATE_INTERVAL_MS).contains(&age) {
                return (ListOutcome::Skipped, false);
            }
        }
        let fetched = match self.download(client, list, meta.as_ref()).await {
            Ok(f) => f,
            Err(e) => return (ListOutcome::Failed(e.to_string()), false),
        };
        if let Err(e) = fs::create_dir_all(&self.dir) {
            return (ListOutcome::Failed(io_err(&e).to_string()), false);
        }
        match fetched {
            Fetched::NotModified => {
                let new_meta = Meta {
                    fetched_at_ms: now_ms,
                    ..meta.unwrap_or_default()
                };
                match write_atomic(&self.meta_path(&list.id), new_meta.render().as_bytes()) {
                    Ok(()) => (ListOutcome::NotModified, false),
                    Err(e) => (ListOutcome::Failed(e.to_string()), false),
                }
            }
            Fetched::Body {
                text,
                etag,
                last_modified,
            } => {
                if let Err(e) = write_atomic(&self.txt_path(&list.id), text.as_bytes()) {
                    return (ListOutcome::Failed(e.to_string()), false);
                }
                let new_meta = Meta {
                    etag,
                    last_modified,
                    fetched_at_ms: now_ms,
                };
                match write_atomic(&self.meta_path(&list.id), new_meta.render().as_bytes()) {
                    Ok(()) => (ListOutcome::Updated, true),
                    // The new body is on disk, so the engine must still be rebuilt.
                    Err(e) => (ListOutcome::Failed(e.to_string()), true),
                }
            }
        }
    }

    /// Download `lists` one after the other into the cache (24 h skip, conditional
    /// headers, atomic writes). Returns the outcome per list and whether any body
    /// on disk changed. Does not touch `engine.bin`.
    async fn fetch_all(
        &self,
        client: &Client,
        lists: &[FilterList],
        now_ms: i64,
        force: bool,
    ) -> (Vec<(String, ListOutcome)>, bool) {
        let mut results = Vec::with_capacity(lists.len());
        let mut changed = false;
        for list in lists {
            let (outcome, did_change) = self.update_one(client, list, now_ms, force).await;
            changed |= did_change;
            results.push((list.id.clone(), outcome));
        }
        (results, changed)
    }

    /// Update `lists` (sequentially): skip lists fetched less than 24 hours before
    /// `now_ms` unless `force`, send conditional headers when a cached copy exists,
    /// store valid new bodies, and rebuild `engine.bin` when any body changed (or
    /// when it is missing while lists are cached). A failure for one list never
    /// touches its previously cached copy and never stops the other lists.
    pub async fn update(
        &self,
        client: &Client,
        lists: &[FilterList],
        now_ms: i64,
        force: bool,
    ) -> UpdateReport {
        let (results, changed) = self.fetch_all(client, lists, now_ms, force).await;
        let engine_missing = !self.dir.join(ENGINE_FILE).is_file();
        let mut report = UpdateReport {
            lists: results,
            engine_rebuilt: false,
            engine_error: None,
        };
        if changed || engine_missing {
            let dir = self.dir.clone();
            let built = tokio::task::spawn_blocking(move || rebuild_engine_file(&dir)).await;
            match built {
                Ok(Ok(Some(_))) => report.engine_rebuilt = true,
                Ok(Ok(None)) => {}
                Ok(Err(e)) => report.engine_error = Some(e.to_string()),
                Err(e) => report.engine_error = Some(e.to_string()),
            }
        }
        report
    }

    /// Load the engine from the cache without touching the network (offline
    /// fallback). Fast path: `engine.bin`. If it is missing or corrupt, rebuild
    /// from the cached `*.txt` files and rewrite it. `None` when no list is cached.
    #[must_use]
    pub fn load_engine(&self) -> Option<PrivacyEngine> {
        if let Ok(bytes) = fs::read(self.dir.join(ENGINE_FILE))
            && let Ok(engine) = PrivacyEngine::deserialize(&bytes)
        {
            return Some(engine);
        }
        rebuild_engine_file(&self.dir).ok().flatten()
    }
}

enum Fetched {
    NotModified,
    Body {
        text: String,
        etag: Option<String>,
        last_modified: Option<String>,
    },
}

/// Texts of all `*.txt` files in `dir`, in file-name order. Unreadable files are skipped.
fn cached_texts(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.extension().is_some_and(|x| x == "txt")
                && !p
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        })
        .collect();
    paths.sort();
    paths
        .iter()
        .filter_map(|p| fs::read_to_string(p).ok())
        .collect()
}

/// Build the engine from the cached texts and rewrite `engine.bin`.
/// `Ok(None)` when no list is cached.
fn rebuild_engine_file(dir: &Path) -> Result<Option<PrivacyEngine>, FilterError> {
    let texts = cached_texts(dir);
    if texts.is_empty() {
        return Ok(None);
    }
    let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
    let engine = PrivacyEngine::from_lists(&refs);
    fs::create_dir_all(dir).map_err(|e| io_err(&e))?;
    write_atomic(&dir.join(ENGINE_FILE), &engine.serialize())?;
    Ok(Some(engine))
}

#[cfg(test)]
mod tests;
