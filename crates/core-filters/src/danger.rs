//! The dangerous-site list: known phishing / harmful hosts, used by the
//! browser to warn before a page is opened.
//!
//! The source is one open list, named in [`default_danger_sources`] (changing it
//! is a one-line change there). It is downloaded and cached with the same code
//! as the privacy filter lists (same client, `ETag`, 24 h cadence, atomic
//! writes, see the crate docs), into its own cache directory so the compiled
//! privacy engine is never affected.
//!
//! Match rule ([`DangerList::is_dangerous`]): only `http` / `https` URLs; the
//! URL's host must be listed exactly, or be listed once a leading `www.` is
//! removed. There is no parent-domain matching: a listed `a.github.io` does not
//! block `github.io`.
//!
//! Built-in test host: [`TEST_DANGEROUS_HOST`] is always dangerous, even with an
//! empty list. `.test` is a reserved top-level domain that never resolves, so
//! the warning page can be tried without visiting a real harmful site.

use std::path::PathBuf;

use reqwest::Client;
use url::Url;

use crate::{FilterCache, FilterList, ListOutcome, valid_id};

/// A host that is always reported dangerous (see the module docs).
pub const TEST_DANGEROUS_HOST: &str = "dangerous.tower.test";

/// A downloadable dangerous-site list (same shape as a filter list).
pub type DangerSource = FilterList;

/// The default source: the open Phishing.Database list of active phishing
/// domains (MIT license; plain text, one domain per line).
#[must_use]
pub fn default_danger_sources() -> Vec<DangerSource> {
    [(
        "phishing-domains",
        "https://raw.githubusercontent.com/Phishing-Database/Phishing.Database/master/phishing-domains-ACTIVE.txt",
    )]
    .into_iter()
    .filter_map(|(id, url)| Some(FilterList::new(id, Url::parse(url).ok()?)))
    .collect()
}

/// A set of dangerous host names, stored compactly: one sorted text blob of
/// `\n`-terminated hosts plus the start offset of each, so ~400 000 hosts take
/// about 10 MB and a lookup is a binary search without allocation.
#[derive(Clone, Debug, Default)]
pub struct DangerList {
    blob: String,
    starts: Vec<u32>,
}

/// Whether `host` looks like a DNS host name (letters, digits, `-`, `_`, dots,
/// no empty label, at most 253 bytes). Everything else in a list is skipped.
fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

impl DangerList {
    /// An empty list (only the built-in test host is dangerous).
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Parse list texts: one host per line, trimmed and lowercased; blank lines,
    /// lines starting with `#` and lines that are not valid host names are
    /// skipped. Duplicates are merged.
    #[must_use]
    pub fn parse(texts: &[&str]) -> Self {
        let mut hosts: Vec<String> = Vec::new();
        for line in texts.iter().flat_map(|t| t.lines()) {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let host = line.to_ascii_lowercase();
            if valid_host(&host) {
                hosts.push(host);
            }
        }
        hosts.sort_unstable();
        hosts.dedup();
        let mut blob = String::with_capacity(hosts.iter().map(|h| h.len() + 1).sum());
        let mut starts = Vec::with_capacity(hosts.len());
        for host in &hosts {
            // A list over 4 GiB cannot be cached (the download is capped far lower).
            let Ok(start) = u32::try_from(blob.len()) else {
                break;
            };
            starts.push(start);
            blob.push_str(host);
            blob.push('\n');
        }
        blob.shrink_to_fit();
        Self { blob, starts }
    }

    /// Number of listed hosts (not counting the built-in test host).
    #[must_use]
    pub fn len(&self) -> usize {
        self.starts.len()
    }

    /// Whether no host is listed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.starts.is_empty()
    }

    fn entry(&self, i: usize) -> &str {
        let start = self.starts[i] as usize;
        let end = self
            .starts
            .get(i + 1)
            .map_or(self.blob.len(), |&s| s as usize);
        // Each entry ends with the `\n` that separates it from the next.
        &self.blob[start..end - 1]
    }

    fn contains(&self, host: &str) -> bool {
        let (mut lo, mut hi) = (0, self.starts.len());
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            match self.entry(mid).cmp(host) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return true,
            }
        }
        false
    }

    /// Whether opening `url` must show the warning (see the module docs for the
    /// match rule).
    #[must_use]
    pub fn is_dangerous(&self, url: &Url) -> bool {
        if !matches!(url.scheme(), "http" | "https") {
            return false;
        }
        let Some(host) = url.host_str() else {
            return false;
        };
        let host = host.trim_end_matches('.');
        let bare = host.strip_prefix("www.").unwrap_or(host);
        host == TEST_DANGEROUS_HOST
            || bare == TEST_DANGEROUS_HOST
            || self.contains(host)
            || self.contains(bare)
    }
}

/// The on-disk cache of the dangerous-site list(s).
#[derive(Clone, Debug)]
pub struct DangerCache {
    cache: FilterCache,
    dir: PathBuf,
}

impl DangerCache {
    /// Use `dir` as the cache directory (created on first write). It must not be
    /// the privacy filter directory.
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self {
            cache: FilterCache::new(dir.clone()),
            dir,
        }
    }

    /// Download `sources` (24 h skip, conditional headers, atomic writes). The
    /// outcome per source is returned; failures keep the cached copy.
    pub async fn update(
        &self,
        client: &Client,
        sources: &[DangerSource],
        now_ms: i64,
        force: bool,
    ) -> Vec<(String, ListOutcome)> {
        self.cache.fetch_all(client, sources, now_ms, force).await.0
    }

    /// Load the cached lists without touching the network. Sources that are not
    /// cached (or have an invalid id) are skipped, so this is empty before the
    /// first download.
    #[must_use]
    pub fn load(&self, sources: &[DangerSource]) -> DangerList {
        let texts: Vec<String> = sources
            .iter()
            .filter(|s| valid_id(&s.id))
            .filter_map(|s| std::fs::read_to_string(self.dir.join(format!("{}.txt", s.id))).ok())
            .collect();
        let refs: Vec<&str> = texts.iter().map(String::as_str).collect();
        DangerList::parse(&refs)
    }
}
