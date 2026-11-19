//! Privacy engine: filter-list request blocking, per-site privacy modes,
//! tracking-parameter cleanup and local block counters.
//!
//! Requests are allowed, cancelled, or (for uBO `$redirect=` rules) answered
//! with a stand-in resource from the resource file ([`RequestDecision::Substitute`]).
//!
//! Nothing here touches the network or sends data anywhere. Filter lists come
//! in as text, counters live in memory on this device only.
//!
//! Cosmetic filtering (hiding the gaps blocked ads leave) is part of the
//! request policy: [`PrivacyEngine`] answers with CSS selectors from the same
//! lists, per page host, and for the class and id names a page reports. It
//! is as local as the rest: no network, nothing stored. Element-hiding
//! selectors are used, and scriptlets (`##+js(...)` rules, run from the
//! resource file given to [`PrivacyEngine::use_resources_json`]) fill
//! `injected_script`; there are no procedural filters. A site whose privacy
//! mode is `off` gets no hiding and no script, like no blocking. Selectors are checked before they leave ([`safe_selector`]) and
//! their number is capped ([`MAX_HIDE_SELECTORS`], [`MAX_GENERIC_SELECTORS`]).

use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};

use adblock::Engine;
use adblock::lists::{FilterSet, ParseOptions};
use adblock::request::Request;
use adblock::resources::{MimeType, PermissionMask, Resource, ResourceType as AdResourceType};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use engine_api::{
    CosmeticHiding, RequestDecision, RequestPolicy, ResourceRequest, ResourceType, Substitute,
    ViewId,
};
use thiserror::Error;
use url::Url;

/// Errors returned by the privacy engine.
#[derive(Debug, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum PrivacyError {
    /// The string is not a privacy mode (`strict`, `balanced`, `off`).
    #[error("invalid privacy mode: {0:?}")]
    InvalidMode(String),
    /// The serialized filter engine could not be loaded.
    #[error("cannot load serialized filter engine: {0}")]
    Deserialize(String),
    /// The scriptlet resource file is not valid.
    #[error("invalid scriptlet resources: {0}")]
    Resources(String),
}

/// How aggressively a site is protected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PrivacyMode {
    /// Filter lists plus blocking of third-party scripts, XHR and other requests.
    Strict,
    /// Filter lists only.
    #[default]
    Balanced,
    /// No blocking.
    Off,
}

impl PrivacyMode {
    /// The settings string for this mode.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Strict => "strict",
            Self::Balanced => "balanced",
            Self::Off => "off",
        }
    }
}

impl fmt::Display for PrivacyMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PrivacyMode {
    type Err = PrivacyError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "strict" => Ok(Self::Strict),
            "balanced" => Ok(Self::Balanced),
            "off" => Ok(Self::Off),
            other => Err(PrivacyError::InvalidMode(other.to_owned())),
        }
    }
}

/// Why a request was blocked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum BlockReason {
    /// A filter-list rule matched.
    FilterList,
    /// Strict mode: third-party script, XHR or other request.
    ThirdPartyStrict,
}

/// Result of checking one request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verdict {
    /// Allow, block, or answer locally with a stand-in resource.
    pub decision: RequestDecision,
    /// Set when `decision` is `Block` or `Substitute`.
    pub reason: Option<BlockReason>,
}

impl Verdict {
    const ALLOW: Self = Self {
        decision: RequestDecision::Allow,
        reason: None,
    };

    fn block(reason: BlockReason) -> Self {
        Self {
            decision: RequestDecision::Block,
            reason: Some(reason),
        }
    }

    fn substitute(substitute: Substitute) -> Self {
        Self {
            decision: RequestDecision::Substitute(substitute),
            reason: Some(BlockReason::FilterList),
        }
    }
}

/// Decodes a `data:<mime>[;base64],<payload>` URL (as the filter engine builds
/// for `$redirect=` rules) into a substitute answer. `None` if it is not
/// well formed.
fn decode_data_url(data_url: &str) -> Option<Substitute> {
    let rest = data_url.strip_prefix("data:")?;
    let (meta, payload) = rest.split_once(',')?;
    let (mime, is_base64) = match meta.strip_suffix(";base64") {
        Some(mime) => (mime, true),
        None => (meta, false),
    };
    let mime = mime.split(';').next().unwrap_or("").trim();
    if mime.is_empty() {
        return None;
    }
    let body = if is_base64 {
        BASE64.decode(payload).ok()?
    } else {
        percent_decode(payload)
    };
    Some(Substitute {
        mime: mime.to_owned(),
        body,
    })
}

#[derive(Default)]
struct Modes {
    default: PrivacyMode,
    sites: HashMap<String, PrivacyMode>,
}

/// Request blocker with per-site modes and local counters.
pub struct PrivacyEngine {
    engine: RwLock<Engine>,
    /// Parsed scriptlet resources; the engine does not serialize them, so they
    /// are kept here and reapplied when the engine is replaced.
    resources: RwLock<Vec<Resource>>,
    modes: RwLock<Modes>,
    total: AtomicU64,
    per_view: Mutex<HashMap<ViewId, u64>>,
    /// Per view: blocked requests per request host (at most [`MAX_HOSTS_PER_VIEW`]).
    per_host: Mutex<HashMap<ViewId, HashMap<String, u64>>>,
}

/// How many distinct request hosts are tracked per view. When a new host arrives
/// and the map is full, the host with the fewest blocks makes room, so heavy
/// hitters stay while the memory stays bounded.
pub const MAX_HOSTS_PER_VIEW: usize = 50;

/// Most host-specific selectors returned for one page.
pub const MAX_HIDE_SELECTORS: usize = 5000;

/// Most generic selectors returned for one report of class and id names.
pub const MAX_GENERIC_SELECTORS: usize = 2000;

/// Largest scriptlet script returned for one page, in bytes; a bigger one is
/// dropped (empty string).
pub const MAX_INJECTED_SCRIPT_BYTES: usize = 256 * 1024;

/// Permission bit a `trusted-*` scriptlet needs (and a trusted list grants).
const TRUSTED_PERMISSION: PermissionMask = PermissionMask::from_bits(1);

/// Longest selector accepted, in bytes.
const MAX_SELECTOR_LEN: usize = 1000;

/// Whether a selector from a list is safe to put in front of `{` in a style
/// rule of a page: no `{`, `}`, `;`, `<`, comment markers or control
/// characters (so no backslash-newline either), and no open string, bracket
/// or trailing backslash that could swallow the rest of the rule or the
/// next one. Procedural and scriptlet syntax never reaches here (the lists
/// keep those apart).
#[must_use]
pub fn safe_selector(selector: &str) -> bool {
    if selector.trim().is_empty()
        || selector.len() > MAX_SELECTOR_LEN
        || selector.contains("/*")
        || selector.contains("*/")
        || selector
            .chars()
            .any(|c| c.is_control() || matches!(c, '{' | '}' | '<' | ';'))
    {
        return false;
    }
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut depth: i32 = 0;
    for c in selector.chars() {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if let Some(q) = quote {
            if c == q {
                quote = None;
            }
        } else {
            match c {
                '"' | '\'' => quote = Some(c),
                '(' | '[' => depth += 1,
                ')' | ']' => depth -= 1,
                _ => {}
            }
            if depth < 0 {
                return false;
            }
        }
    }
    !escaped && quote.is_none() && depth == 0
}

/// Keeps the safe selectors, sorted, at most `cap`.
fn clean_selectors(selectors: impl IntoIterator<Item = String>, cap: usize) -> Vec<String> {
    let mut out: Vec<String> = selectors.into_iter().filter(|s| safe_selector(s)).collect();
    out.sort_unstable();
    out.truncate(cap);
    out
}

fn normalize_host(host: &str) -> String {
    host.trim().trim_end_matches('.').to_ascii_lowercase()
}

fn json_strings(value: Option<&serde_json::Value>) -> Vec<String> {
    value
        .and_then(serde_json::Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Parses a scriptlet resource file into engine resources. Redirects of an
/// unknown content type are skipped.
fn parse_resources(json: &str) -> Result<Vec<Resource>, PrivacyError> {
    let bad = |e: String| PrivacyError::Resources(e);
    let root: serde_json::Value = serde_json::from_str(json).map_err(|e| bad(e.to_string()))?;
    let root = root
        .as_object()
        .ok_or_else(|| bad("top level is not an object".to_owned()))?;
    let mut out = Vec::new();
    for (key, is_scriptlet) in [("scriptlets", true), ("redirects", false)] {
        let Some(list) = root.get(key) else { continue };
        let list = list
            .as_array()
            .ok_or_else(|| bad(format!("`{key}` is not an array")))?;
        for entry in list {
            let name = entry
                .get("name")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| bad(format!("an entry of `{key}` has no name")))?;
            let body = entry
                .get("body")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| bad(format!("`{name}` has no body")))?;
            let aliases = json_strings(entry.get("aliases"));
            let (kind, dependencies, permission) = if is_scriptlet {
                let kind = if name.ends_with(".fn") {
                    MimeType::FnJavascript
                } else {
                    MimeType::ApplicationJavascript
                };
                let trusted = std::iter::once(name)
                    .chain(aliases.iter().map(String::as_str))
                    .any(|n| n.starts_with("trusted-"));
                let permission = if trusted {
                    TRUSTED_PERMISSION
                } else {
                    PermissionMask::default()
                };
                (kind, json_strings(entry.get("dependencies")), permission)
            } else {
                let mime = entry
                    .get("contentType")
                    .and_then(serde_json::Value::as_str)
                    .map_or(MimeType::Unknown, MimeType::from);
                if mime == MimeType::Unknown {
                    continue;
                }
                (mime, Vec::new(), PermissionMask::default())
            };
            out.push(Resource {
                name: name.to_owned(),
                aliases,
                kind: AdResourceType::Mime(kind),
                content: BASE64.encode(body),
                dependencies,
                permission,
            });
        }
    }
    Ok(out)
}

fn adblock_type(t: ResourceType) -> &'static str {
    match t {
        ResourceType::Document => "document",
        ResourceType::Script => "script",
        ResourceType::Stylesheet => "stylesheet",
        ResourceType::Image => "image",
        ResourceType::Font => "font",
        ResourceType::Media => "media",
        ResourceType::Xhr => "xmlhttprequest",
        _ => "other",
    }
}

impl PrivacyEngine {
    fn with_engine(engine: Engine) -> Self {
        Self {
            engine: RwLock::new(engine),
            resources: RwLock::new(Vec::new()),
            modes: RwLock::new(Modes::default()),
            total: AtomicU64::new(0),
            per_view: Mutex::new(HashMap::new()),
            per_host: Mutex::new(HashMap::new()),
        }
    }

    /// Build an engine from the text of Adblock-Plus-syntax filter lists.
    #[must_use]
    pub fn from_lists(lists: &[&str]) -> Self {
        let mut set = FilterSet::new(false);
        for list in lists {
            set.add_filter_list((*list).to_owned(), ParseOptions::default());
        }
        Self::with_engine(Engine::new_with_filter_set(set))
    }

    /// Like [`PrivacyEngine::from_lists`], but each list carries a trust flag:
    /// a trusted list (`true`) may use `trusted-*` scriptlets, an untrusted one
    /// (`false`) may not.
    #[must_use]
    pub fn from_lists_with_trust(lists: &[(&str, bool)]) -> Self {
        let mut set = FilterSet::new(false);
        for (list, trusted) in lists {
            let permissions = if *trusted {
                TRUSTED_PERMISSION
            } else {
                PermissionMask::default()
            };
            set.add_filter_list(
                (*list).to_owned(),
                ParseOptions {
                    permissions,
                    ..ParseOptions::default()
                },
            );
        }
        Self::with_engine(Engine::new_with_filter_set(set))
    }

    /// Parse a scriptlet resource file (uBlock Origin / Ghostery JSON) and use
    /// it for `##+js(...)` rules, replacing earlier resources. Returns how many
    /// resources were loaded. The text comes from the caller; nothing is
    /// fetched or stored here.
    ///
    /// # Errors
    /// Returns [`PrivacyError::Resources`] when the JSON is malformed.
    pub fn use_resources_json(&self, json: &str) -> Result<usize, PrivacyError> {
        let parsed = parse_resources(json)?;
        let count = parsed.len();
        self.engine
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .use_resources(parsed.clone());
        *self.resources.write().unwrap_or_else(|e| e.into_inner()) = parsed;
        Ok(count)
    }

    /// An engine without any filter rules (only Strict third-party blocking applies).
    #[must_use]
    pub fn empty() -> Self {
        Self::from_lists(&[])
    }

    /// Serialize the compiled filter engine (modes and counters are not included).
    #[must_use]
    pub fn serialize(&self) -> Vec<u8> {
        self.engine_read().serialize()
    }

    /// Swap in the compiled filters of `other`, keeping this engine's site
    /// modes and counters (those of `other` are dropped). When `other` has
    /// scriptlet resources they are adopted (and replace this engine's);
    /// otherwise this engine's resources are applied to the new filters.
    pub fn replace_filters(&self, other: PrivacyEngine) {
        let other_resources =
            std::mem::take(&mut *other.resources.write().unwrap_or_else(|e| e.into_inner()));
        let mut new = other.engine.into_inner().unwrap_or_else(|e| e.into_inner());
        let mut resources = self.resources.write().unwrap_or_else(|e| e.into_inner());
        if !other_resources.is_empty() {
            *resources = other_resources;
        }
        new.use_resources(resources.clone());
        drop(resources);
        *self.engine.write().unwrap_or_else(|e| e.into_inner()) = new;
    }

    fn engine_read(&self) -> std::sync::RwLockReadGuard<'_, Engine> {
        self.engine.read().unwrap_or_else(|e| e.into_inner())
    }

    /// Load an engine produced by [`PrivacyEngine::serialize`].
    ///
    /// # Errors
    /// Returns [`PrivacyError::Deserialize`] for corrupt or incompatible data.
    pub fn deserialize(bytes: &[u8]) -> Result<Self, PrivacyError> {
        let mut engine = Engine::default();
        engine
            .deserialize(bytes)
            .map_err(|e| PrivacyError::Deserialize(e.to_string()))?;
        Ok(Self::with_engine(engine))
    }

    /// Set the mode used for sites without an override.
    pub fn set_default_mode(&self, mode: PrivacyMode) {
        self.modes_write().default = mode;
    }

    /// Override the mode for `host` and its subdomains.
    pub fn set_site_mode(&self, host: &str, mode: PrivacyMode) {
        self.modes_write().sites.insert(normalize_host(host), mode);
    }

    /// Remove the override for exactly `host`.
    pub fn clear_site_mode(&self, host: &str) {
        self.modes_write().sites.remove(&normalize_host(host));
    }

    /// Effective mode for `host`: the override with the longest matching
    /// suffix (on dot boundaries), else the default.
    #[must_use]
    pub fn site_mode(&self, host: &str) -> PrivacyMode {
        let host = normalize_host(host);
        let modes = self.modes.read().unwrap_or_else(|e| e.into_inner());
        let mut candidate = host.as_str();
        loop {
            if let Some(mode) = modes.sites.get(candidate) {
                return *mode;
            }
            match candidate.split_once('.') {
                Some((_, rest)) if !rest.is_empty() => candidate = rest,
                _ => return modes.default,
            }
        }
    }

    fn modes_write(&self) -> std::sync::RwLockWriteGuard<'_, Modes> {
        self.modes.write().unwrap_or_else(|e| e.into_inner())
    }

    /// Decide about one request without touching the counters.
    #[must_use]
    pub fn check(&self, request: &ResourceRequest) -> Verdict {
        let site_url = request.first_party.as_ref().unwrap_or(&request.url);
        let site = site_url.host_str().unwrap_or("");
        let mode = self.site_mode(site);
        if mode == PrivacyMode::Off {
            return Verdict::ALLOW;
        }
        let Ok(req) = Request::new(
            request.url.as_str(),
            site_url.as_str(),
            adblock_type(request.resource_type),
            "GET",
        ) else {
            return Verdict::ALLOW;
        };
        let result = self.engine_read().check_network_request(&req);
        if result.should_block() {
            // A `$redirect=` rule: answer with the stand-in resource if it
            // decodes, else cancel.
            return result
                .redirect
                .as_deref()
                .and_then(decode_data_url)
                .map_or_else(
                    || Verdict::block(BlockReason::FilterList),
                    Verdict::substitute,
                );
        }
        // Third-party means a different registrable domain (public suffix list).
        if mode == PrivacyMode::Strict
            && req.is_third_party
            && matches!(
                request.resource_type,
                ResourceType::Script | ResourceType::Xhr | ResourceType::Other
            )
        {
            return Verdict::block(BlockReason::ThirdPartyStrict);
        }
        Verdict::ALLOW
    }

    /// Total requests blocked since start.
    #[must_use]
    pub fn blocked_total(&self) -> u64 {
        self.total.load(Ordering::Relaxed)
    }

    /// Requests blocked for `view` since start or its last reset.
    #[must_use]
    pub fn blocked_for(&self, view: ViewId) -> u64 {
        let map = self.per_view.lock().unwrap_or_else(|e| e.into_inner());
        map.get(&view).copied().unwrap_or(0)
    }

    /// The `n` request hosts blocked most often for `view` since start or its
    /// last reset, as `(host, count)` sorted by count descending, then host
    /// ascending. At most [`MAX_HOSTS_PER_VIEW`] hosts are tracked per view.
    #[must_use]
    pub fn top_blocked_for(&self, view: ViewId, n: usize) -> Vec<(String, u64)> {
        let map = self.per_host.lock().unwrap_or_else(|e| e.into_inner());
        let mut rows: Vec<(String, u64)> = map
            .get(&view)
            .map(|hosts| hosts.iter().map(|(h, c)| (h.clone(), *c)).collect())
            .unwrap_or_default();
        rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        rows.truncate(n);
        rows
    }

    /// Reset the counters of `view`, including its per-host counts (the total
    /// is kept).
    pub fn reset_view(&self, view: ViewId) {
        let mut map = self.per_view.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(&view);
        drop(map);
        let mut hosts = self.per_host.lock().unwrap_or_else(|e| e.into_inner());
        hosts.remove(&view);
    }

    fn count_host(&self, view: ViewId, host: &str) {
        let mut map = self.per_host.lock().unwrap_or_else(|e| e.into_inner());
        let hosts = map.entry(view).or_default();
        let host = normalize_host(host);
        if let Some(count) = hosts.get_mut(&host) {
            *count += 1;
            return;
        }
        if hosts.len() >= MAX_HOSTS_PER_VIEW {
            // Evict the least-blocked host (ties: the greatest name) for the new one.
            let victim = hosts
                .iter()
                .min_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)))
                .map(|(h, _)| h.clone());
            if let Some(victim) = victim {
                hosts.remove(&victim);
            }
        }
        hosts.insert(host, 1);
    }
}

impl PrivacyEngine {
    fn decide_counted(&self, request: &ResourceRequest) -> RequestDecision {
        let verdict = self.check(request);
        if verdict.decision != RequestDecision::Allow {
            self.total.fetch_add(1, Ordering::Relaxed);
            let mut map = self.per_view.lock().unwrap_or_else(|e| e.into_inner());
            *map.entry(request.view).or_insert(0) += 1;
            drop(map);
            if let Some(host) = request.url.host_str().filter(|h| !h.is_empty()) {
                self.count_host(request.view, host);
            }
        }
        verdict.decision
    }
}

impl PrivacyEngine {
    /// Whether the page at `page` gets cosmetic filtering: an `http` or
    /// `https` URL with a host whose mode is not `off`.
    fn cosmetic_allowed(&self, page: &url::Url) -> bool {
        matches!(page.scheme(), "http" | "https")
            && page
                .host_str()
                .is_some_and(|h| self.site_mode(h) != PrivacyMode::Off)
    }
}

impl RequestPolicy for PrivacyEngine {
    fn decide(&self, request: &ResourceRequest) -> RequestDecision {
        self.decide_counted(request)
    }

    fn cosmetic_hiding(&self, page: &url::Url) -> Option<CosmeticHiding> {
        if !self.cosmetic_allowed(page) {
            return None;
        }
        let res = self.engine_read().url_cosmetic_resources(page.as_str());
        let mut exceptions: Vec<String> = res.exceptions.into_iter().collect();
        exceptions.sort_unstable();
        let injected_script = if res.injected_script.len() > MAX_INJECTED_SCRIPT_BYTES {
            String::new()
        } else {
            res.injected_script
        };
        Some(CosmeticHiding {
            hide_selectors: clean_selectors(res.hide_selectors, MAX_HIDE_SELECTORS),
            exceptions,
            generichide: res.generichide,
            injected_script,
        })
    }

    fn generic_hiding(&self, page: &url::Url, classes: &[String], ids: &[String]) -> Vec<String> {
        if !self.cosmetic_allowed(page) {
            return Vec::new();
        }
        let engine = self.engine_read();
        let res = engine.url_cosmetic_resources(page.as_str());
        if res.generichide {
            return Vec::new();
        }
        clean_selectors(
            engine.hidden_class_id_selectors(classes, ids, &res.exceptions),
            MAX_GENERIC_SELECTORS,
        )
    }
}

const TRACKING_PARAMS: &[&str] = &[
    "fbclid",
    "gclid",
    "dclid",
    "gbraid",
    "wbraid",
    "msclkid",
    "mc_cid",
    "mc_eid",
    "yclid",
    "igshid",
    "twclid",
    "ttclid",
    "li_fat_id",
    "_hsenc",
    "_hsmi",
    "oly_enc_id",
    "oly_anon_id",
    "vero_id",
    "s_cid",
];

fn is_tracking_param(raw_name: &str) -> bool {
    let name = String::from_utf8_lossy(&percent_decode(raw_name)).to_ascii_lowercase();
    name.starts_with("utm_") || TRACKING_PARAMS.contains(&name.as_str())
}

fn percent_decode(s: &str) -> Vec<u8> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (
                char::from(bytes[i + 1]).to_digit(16),
                char::from(bytes[i + 2]).to_digit(16),
            )
        {
            out.push(u8::try_from(h * 16 + l).unwrap_or(b'?'));
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

/// Remove tracking query parameters from an http(s) URL.
///
/// Removes every `utm_*` parameter and a fixed list of click-id parameters
/// (names compared case-insensitively). Other parameters keep their order and
/// raw encoding, empty `&&` segments are dropped, the fragment is kept, and an
/// empty query is dropped.
/// Non-http(s) URLs are returned unchanged.
#[must_use]
pub fn clean_url(url: &Url) -> Url {
    if !matches!(url.scheme(), "http" | "https") {
        return url.clone();
    }
    let Some(query) = url.query() else {
        return url.clone();
    };
    let kept: Vec<&str> = query
        .split('&')
        .filter(|part| {
            if part.is_empty() {
                return false;
            }
            let name = part.split_once('=').map_or(*part, |(n, _)| n);
            !is_tracking_param(name)
        })
        .collect();
    let mut out = url.clone();
    if kept.is_empty() {
        out.set_query(None);
    } else {
        out.set_query(Some(&kept.join("&")));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    fn req(view: u64, url: &str, t: ResourceType, page: &str) -> ResourceRequest {
        ResourceRequest {
            view: ViewId(view),
            url: u(url),
            resource_type: t,
            first_party: Some(u(page)),
        }
    }

    fn decide(e: &PrivacyEngine, url: &str, t: ResourceType, page: &str) -> RequestDecision {
        e.check(&req(1, url, t, page)).decision
    }

    const PAGE: &str = "https://news.test/";

    #[test]
    fn filter_list_blocks_and_allows() {
        let e = PrivacyEngine::from_lists(&["||ads.example^"]);
        let v = e.check(&req(
            1,
            "https://ads.example/x.js",
            ResourceType::Script,
            PAGE,
        ));
        assert_eq!(v.decision, RequestDecision::Block);
        assert_eq!(v.reason, Some(BlockReason::FilterList));
        let v = e.check(&req(
            1,
            "https://news.test/app.js",
            ResourceType::Script,
            PAGE,
        ));
        assert_eq!(v, Verdict::ALLOW);
    }

    #[test]
    fn exception_rule_allows() {
        let e = PrivacyEngine::from_lists(&["||ads.example^\n@@||ads.example/allowed.js"]);
        assert_eq!(
            decide(
                &e,
                "https://ads.example/allowed.js",
                ResourceType::Script,
                PAGE
            ),
            RequestDecision::Allow
        );
        assert_eq!(
            decide(
                &e,
                "https://ads.example/other.js",
                ResourceType::Script,
                PAGE
            ),
            RequestDecision::Block
        );
    }

    #[test]
    fn resource_type_option() {
        let e = PrivacyEngine::from_lists(&["||pix.example^$image"]);
        assert_eq!(
            decide(&e, "https://pix.example/a.png", ResourceType::Image, PAGE),
            RequestDecision::Block
        );
        assert_eq!(
            decide(&e, "https://pix.example/a.js", ResourceType::Script, PAGE),
            RequestDecision::Allow
        );
    }

    #[test]
    fn multiple_lists_combine() {
        let e = PrivacyEngine::from_lists(&["||a.example^", "||b.example^"]);
        assert_eq!(
            decide(&e, "https://b.example/x", ResourceType::Image, PAGE),
            RequestDecision::Block
        );
    }

    #[test]
    fn off_site_and_subdomains() {
        let e = PrivacyEngine::from_lists(&["||ads.example^"]);
        e.set_site_mode("News.Test", PrivacyMode::Off);
        assert_eq!(
            decide(&e, "https://ads.example/x.js", ResourceType::Script, PAGE),
            RequestDecision::Allow
        );
        assert_eq!(
            decide(
                &e,
                "https://ads.example/x.js",
                ResourceType::Script,
                "https://www.news.test/"
            ),
            RequestDecision::Allow
        );
        // A different site is still protected.
        assert_eq!(
            decide(
                &e,
                "https://ads.example/x.js",
                ResourceType::Script,
                "https://other.test/"
            ),
            RequestDecision::Block
        );
        e.clear_site_mode("news.test");
        assert_eq!(
            decide(&e, "https://ads.example/x.js", ResourceType::Script, PAGE),
            RequestDecision::Block
        );
    }

    #[test]
    fn suffix_match_is_on_dot_boundaries_and_longest_wins() {
        let e = PrivacyEngine::empty();
        e.set_site_mode("example.com", PrivacyMode::Off);
        e.set_site_mode("shop.example.com", PrivacyMode::Strict);
        assert_eq!(e.site_mode("www.example.com"), PrivacyMode::Off);
        assert_eq!(e.site_mode("a.shop.example.com"), PrivacyMode::Strict);
        assert_eq!(e.site_mode("shop.example.com"), PrivacyMode::Strict);
        assert_eq!(e.site_mode("notexample.com"), PrivacyMode::Balanced);
        e.set_default_mode(PrivacyMode::Strict);
        assert_eq!(e.site_mode("other.org"), PrivacyMode::Strict);
    }

    #[test]
    fn strict_blocks_third_party_only() {
        let e = PrivacyEngine::empty();
        e.set_default_mode(PrivacyMode::Strict);
        let v = e.check(&req(
            1,
            "https://cdn.other.test/a.js",
            ResourceType::Script,
            PAGE,
        ));
        assert_eq!(v.decision, RequestDecision::Block);
        assert_eq!(v.reason, Some(BlockReason::ThirdPartyStrict));
        assert_eq!(
            decide(&e, "https://cdn.other.test/d", ResourceType::Xhr, PAGE),
            RequestDecision::Block
        );
        assert_eq!(
            decide(
                &e,
                "https://static.news.test/a.js",
                ResourceType::Script,
                PAGE
            ),
            RequestDecision::Allow
        );
        assert_eq!(
            decide(&e, "https://cdn.other.test/", ResourceType::Document, PAGE),
            RequestDecision::Allow
        );
        assert_eq!(
            decide(
                &e,
                "https://cdn.other.test/i.png",
                ResourceType::Image,
                PAGE
            ),
            RequestDecision::Allow
        );
    }

    #[test]
    fn balanced_does_not_block_third_party() {
        let e = PrivacyEngine::empty();
        assert_eq!(
            decide(
                &e,
                "https://cdn.other.test/a.js",
                ResourceType::Script,
                PAGE
            ),
            RequestDecision::Allow
        );
    }

    #[test]
    fn counters_only_count_blocks() {
        let e = PrivacyEngine::from_lists(&["||ads.example^"]);
        let block = req(1, "https://ads.example/x.js", ResourceType::Script, PAGE);
        let pass = req(1, "https://news.test/a.js", ResourceType::Script, PAGE);
        let other = req(2, "https://ads.example/y.js", ResourceType::Script, PAGE);
        assert_eq!(e.decide(&pass), RequestDecision::Allow);
        assert_eq!(e.blocked_total(), 0);
        assert_eq!(e.check(&block).decision, RequestDecision::Block);
        assert_eq!(e.blocked_total(), 0, "check does not count");
        e.decide(&block);
        e.decide(&block);
        e.decide(&other);
        assert_eq!(e.blocked_total(), 3);
        assert_eq!(e.blocked_for(ViewId(1)), 2);
        assert_eq!(e.blocked_for(ViewId(2)), 1);
        assert_eq!(e.blocked_for(ViewId(9)), 0);
        e.reset_view(ViewId(1));
        assert_eq!(e.blocked_for(ViewId(1)), 0);
        assert_eq!(e.blocked_total(), 3);
    }

    #[test]
    fn top_blocked_hosts_sorted_bounded_and_reset() {
        let e = PrivacyEngine::from_lists(&["||b.example^", "||a.example^", "||c.example^"]);
        let hit = |view: u64, host: &str| {
            let r = req(
                view,
                &format!("https://{host}/x.js"),
                ResourceType::Script,
                PAGE,
            );
            e.decide(&r);
        };
        for _ in 0..3 {
            hit(1, "c.example");
        }
        hit(1, "b.example");
        hit(1, "a.example");
        hit(2, "a.example");
        // Count first, then host name.
        assert_eq!(
            e.top_blocked_for(ViewId(1), 5),
            [
                ("c.example".to_owned(), 3),
                ("a.example".to_owned(), 1),
                ("b.example".to_owned(), 1)
            ]
        );
        assert_eq!(e.top_blocked_for(ViewId(1), 1).len(), 1);
        assert_eq!(e.top_blocked_for(ViewId(2), 5).len(), 1);
        assert!(e.top_blocked_for(ViewId(9), 5).is_empty());
        e.reset_view(ViewId(1));
        assert!(e.top_blocked_for(ViewId(1), 5).is_empty());
        assert_eq!(e.top_blocked_for(ViewId(2), 5).len(), 1);
        assert_eq!(e.blocked_total(), 6, "total is kept");
    }

    #[test]
    fn per_host_map_is_bounded_and_keeps_heavy_hosts() {
        let e = PrivacyEngine::from_lists(&["||example^"]);
        let hit = |host: &str| {
            let r = req(
                1,
                &format!("https://{host}/x.js"),
                ResourceType::Script,
                PAGE,
            );
            e.decide(&r);
        };
        for _ in 0..5 {
            hit("heavy.example");
        }
        for i in 0..(MAX_HOSTS_PER_VIEW * 2) {
            hit(&format!("h{i}.example"));
        }
        let all = e.top_blocked_for(ViewId(1), usize::MAX);
        assert_eq!(all.len(), MAX_HOSTS_PER_VIEW);
        assert_eq!(all[0], ("heavy.example".to_owned(), 5));
        assert_eq!(
            e.blocked_for(ViewId(1)),
            5 + (MAX_HOSTS_PER_VIEW as u64) * 2
        );
    }

    #[test]
    fn counters_exact_across_threads() {
        let e = Arc::new(PrivacyEngine::from_lists(&["||ads.example^"]));
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let e = Arc::clone(&e);
                std::thread::spawn(move || {
                    let r = req(1, "https://ads.example/x.js", ResourceType::Script, PAGE);
                    for _ in 0..500 {
                        e.decide(&r);
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(e.blocked_total(), 4000);
        assert_eq!(e.blocked_for(ViewId(1)), 4000);
    }

    const COSMETIC: &str = "example.com##.ad-slot\n##.banner-ad\n###top-ad\n\
example.com#@#.banner-ad\nexample.com##div[data-ad]\n";

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn host_rules_apply_to_their_host_only() {
        let e = PrivacyEngine::from_lists(&[COSMETIC]);
        let hit = e.cosmetic_hiding(&u("https://example.com/page")).unwrap();
        assert!(hit.hide_selectors.contains(&".ad-slot".to_owned()));
        assert!(hit.hide_selectors.contains(&"div[data-ad]".to_owned()));
        assert!(hit.exceptions.contains(&".banner-ad".to_owned()));
        assert!(!hit.generichide);
        let other = e.cosmetic_hiding(&u("https://other.test/")).unwrap();
        assert!(!other.hide_selectors.contains(&".ad-slot".to_owned()));
    }

    #[test]
    fn generic_selectors_follow_reported_names_and_exceptions() {
        let e = PrivacyEngine::from_lists(&[COSMETIC]);
        let other = u("https://other.test/");
        assert_eq!(
            e.generic_hiding(&other, &names(&["banner-ad", "x"]), &names(&["top-ad"])),
            vec!["#top-ad".to_owned(), ".banner-ad".to_owned()]
        );
        assert!(
            e.generic_hiding(&other, &names(&["unknown"]), &[])
                .is_empty()
        );
        // `example.com#@#.banner-ad` excepts the generic rule there.
        let ex = u("https://example.com/");
        assert_eq!(
            e.generic_hiding(&ex, &names(&["banner-ad"]), &names(&["top-ad"])),
            vec!["#top-ad".to_owned()]
        );
    }

    #[test]
    fn generichide_stops_generic_selectors() {
        let e = PrivacyEngine::from_lists(&["##.banner-ad\n@@||quiet.test^$generichide\n"]);
        let quiet = u("https://quiet.test/");
        assert!(e.cosmetic_hiding(&quiet).unwrap().generichide);
        assert!(
            e.generic_hiding(&quiet, &names(&["banner-ad"]), &[])
                .is_empty()
        );
        assert_eq!(
            e.generic_hiding(&u("https://loud.test/"), &names(&["banner-ad"]), &[]),
            vec![".banner-ad".to_owned()]
        );
    }

    #[test]
    fn mode_off_hides_nothing() {
        let e = PrivacyEngine::from_lists(&[COSMETIC]);
        e.set_site_mode("example.com", PrivacyMode::Off);
        let page = u("https://example.com/");
        assert!(e.cosmetic_hiding(&page).is_none());
        assert!(
            e.generic_hiding(&page, &names(&["banner-ad"]), &[])
                .is_empty()
        );
        e.clear_site_mode("example.com");
        e.set_default_mode(PrivacyMode::Off);
        let other = u("https://other.test/");
        assert!(e.cosmetic_hiding(&other).is_none());
        assert!(
            e.generic_hiding(&other, &names(&["banner-ad"]), &[])
                .is_empty()
        );
        // A site override beats the default.
        e.set_site_mode("other.test", PrivacyMode::Balanced);
        assert!(e.cosmetic_hiding(&other).is_some());
    }

    #[test]
    fn non_web_pages_get_nothing() {
        let e = PrivacyEngine::from_lists(&[COSMETIC]);
        assert!(e.cosmetic_hiding(&u("file:///tmp/a.html")).is_none());
        assert!(e.cosmetic_hiding(&u("data:text/html,hi")).is_none());
    }

    #[test]
    fn unsafe_selectors_are_dropped() {
        for bad in [
            "a{color:red}",
            "a}b",
            "</style><script>",
            "a/*x",
            "a\\\nb",
            "a\\",
            "a[href=\"x]",
            "a)",
            "a[b",
            "a;b",
            "",
            "   ",
        ] {
            assert!(!safe_selector(bad), "{bad:?}");
        }
        for good in [
            ".ad-slot",
            "div[data-ad=\"x y\"]",
            "a[href*=\"/ads/\"]",
            ".w-1\\/2",
            "#a > .b:not(.c)",
        ] {
            assert!(safe_selector(good), "{good:?}");
        }
        let e = PrivacyEngine::from_lists(&["example.com##.ok\nexample.com##a[href=\"x\"]\n"]);
        let hit = e.cosmetic_hiding(&u("https://example.com/")).unwrap();
        assert!(hit.hide_selectors.iter().all(|s| safe_selector(s)));
        assert!(hit.hide_selectors.contains(&".ok".to_owned()));
    }

    #[test]
    fn selector_counts_are_capped() {
        let mut list = String::new();
        for i in 0..(MAX_HIDE_SELECTORS + 50) {
            list.push_str(&format!("example.com##.s{i}\n"));
        }
        let e = PrivacyEngine::from_lists(&[&list]);
        let hit = e.cosmetic_hiding(&u("https://example.com/")).unwrap();
        assert_eq!(hit.hide_selectors.len(), MAX_HIDE_SELECTORS);
        let mut generic = String::new();
        let mut classes = Vec::new();
        for i in 0..(MAX_GENERIC_SELECTORS + 50) {
            generic.push_str(&format!("##.g{i}\n"));
            classes.push(format!("g{i}"));
        }
        let e = PrivacyEngine::from_lists(&[&generic]);
        let out = e.generic_hiding(&u("https://example.com/"), &classes, &[]);
        assert_eq!(out.len(), MAX_GENERIC_SELECTORS);
    }

    #[test]
    fn works_as_dyn_policy() {
        let e: Arc<dyn RequestPolicy> = Arc::new(PrivacyEngine::from_lists(&["||ads.example^"]));
        let r = req(1, "https://ads.example/x.js", ResourceType::Script, PAGE);
        assert_eq!(e.decide(&r), RequestDecision::Block);
    }

    #[test]
    fn serialize_roundtrip_and_garbage() {
        let e = PrivacyEngine::from_lists(&["||ads.example^\n@@||ads.example/allowed.js"]);
        let bytes = e.serialize();
        let d = PrivacyEngine::deserialize(&bytes).unwrap();
        for (url, t) in [
            ("https://ads.example/x.js", ResourceType::Script),
            ("https://ads.example/allowed.js", ResourceType::Script),
            ("https://news.test/app.js", ResourceType::Script),
        ] {
            assert_eq!(decide(&e, url, t, PAGE), decide(&d, url, t, PAGE));
        }
        assert!(PrivacyEngine::deserialize(b"garbage bytes").is_err());
        assert!(PrivacyEngine::deserialize(&[]).is_err());
        let mut truncated = bytes.clone();
        truncated.truncate(bytes.len() / 2);
        assert!(PrivacyEngine::deserialize(&truncated).is_err());
    }

    fn clean(s: &str) -> String {
        clean_url(&u(s)).to_string()
    }

    #[test]
    fn clean_url_cases() {
        assert_eq!(
            clean("https://a.test/p?utm_source=x&id=7&utm_medium=y&q=a%20b#frag"),
            "https://a.test/p?id=7&q=a%20b#frag"
        );
        assert_eq!(
            clean("https://a.test/p?b=1&a=2&c=3"),
            "https://a.test/p?b=1&a=2&c=3"
        );
        assert_eq!(
            clean("https://a.test/p?utm_source=x&fbclid=y#f"),
            "https://a.test/p#f"
        );
        assert_eq!(
            clean("https://a.test/p?UTM_Source=x&GCLID=1&k=v"),
            "https://a.test/p?k=v"
        );
        assert_eq!(
            clean("https://a.test/p?_hsenc=1&li_fat_id=2&s_cid=3&utm=keep"),
            "https://a.test/p?utm=keep"
        );
        assert_eq!(clean("https://a.test/p"), "https://a.test/p");
        assert_eq!(clean("https://a.test/p?utm_source=x&"), "https://a.test/p");
        assert_eq!(
            clean("https://a.test/p?&a=1&&b=2"),
            "https://a.test/p?a=1&b=2"
        );
        assert_eq!(
            clean("mailto:a@b.test?utm_source=x"),
            "mailto:a@b.test?utm_source=x"
        );
        assert_eq!(
            clean("file:///tmp/a?utm_source=x"),
            "file:///tmp/a?utm_source=x"
        );
    }

    #[test]
    fn replace_filters_keeps_modes_and_counters() {
        let e = PrivacyEngine::empty();
        e.set_site_mode("quiet.test", PrivacyMode::Off);
        let r = req(1, "https://ads.example/x.js", ResourceType::Script, PAGE);
        assert_eq!(e.decide(&r), RequestDecision::Allow);
        e.replace_filters(PrivacyEngine::from_lists(&["||ads.example^"]));
        assert_eq!(e.decide(&r), RequestDecision::Block);
        assert_eq!(e.blocked_total(), 1);
        assert_eq!(e.blocked_for(ViewId(1)), 1);
        assert_eq!(e.site_mode("quiet.test"), PrivacyMode::Off);
        // Replacing again keeps the counters of `self`, not those of `other`.
        e.replace_filters(PrivacyEngine::empty());
        assert_eq!(e.decide(&r), RequestDecision::Allow);
        assert_eq!(e.blocked_total(), 1);
    }

    #[test]
    fn mode_strings_roundtrip() {
        for m in [PrivacyMode::Strict, PrivacyMode::Balanced, PrivacyMode::Off] {
            assert_eq!(m.to_string().parse::<PrivacyMode>().unwrap(), m);
        }
        assert_eq!(PrivacyMode::default(), PrivacyMode::Balanced);
        assert!("Strict".parse::<PrivacyMode>().is_err());
        assert!("".parse::<PrivacyMode>().is_err());
    }

    const RES_JSON: &str = r#"{"scriptlets":[
        {"name":"set-constant.js","aliases":["set.js"],"body":"function setConstant(){ /*SC*/ }","dependencies":["safe-self.fn"]},
        {"name":"safe-self.fn","aliases":[],"body":"function safeSelf(){}","dependencies":[]},
        {"name":"trusted-xyz.js","aliases":[],"body":"function trustedXyz(){ /*TX*/ }","dependencies":[]}
    ],"redirects":[
        {"name":"noop.txt","aliases":[],"body":"","contentType":"text/plain"},
        {"name":"weird","aliases":[],"body":"x","contentType":"application/x-weird"}
    ]}"#;

    fn page(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn parses_scriptlet_resources() {
        let res = parse_resources(RES_JSON).unwrap();
        assert_eq!(res.len(), 4);
        let sc = &res[0];
        assert_eq!(sc.name, "set-constant.js");
        assert_eq!(sc.aliases, vec!["set.js".to_owned()]);
        assert_eq!(sc.dependencies, vec!["safe-self.fn".to_owned()]);
        assert_eq!(
            sc.kind,
            AdResourceType::Mime(MimeType::ApplicationJavascript)
        );
        assert_eq!(sc.permission.to_bits(), 0);
        assert_eq!(
            BASE64.decode(&sc.content).unwrap(),
            b"function setConstant(){ /*SC*/ }"
        );
        assert_eq!(res[1].kind, AdResourceType::Mime(MimeType::FnJavascript));
        assert_eq!(res[2].permission.to_bits(), 1);
        assert_eq!(res[3].kind, AdResourceType::Mime(MimeType::TextPlain));
    }

    #[test]
    fn scriptlet_rule_fills_injected_script() {
        let e = PrivacyEngine::from_lists(&["example.com##+js(set, foo, 1)"]);
        assert_eq!(e.use_resources_json(RES_JSON).unwrap(), 4);
        let hit = e.cosmetic_hiding(&page("https://example.com/")).unwrap();
        assert!(hit.injected_script.contains("setConstant"));
        let miss = e.cosmetic_hiding(&page("https://other.org/")).unwrap();
        assert!(miss.injected_script.is_empty());
    }

    #[test]
    fn trusted_scriptlets_need_trusted_list() {
        let list = "example.com##+js(trusted-xyz, a)";
        let e = PrivacyEngine::from_lists(&[list]);
        e.use_resources_json(RES_JSON).unwrap();
        let r = e.cosmetic_hiding(&page("https://example.com/")).unwrap();
        assert!(r.injected_script.is_empty());
        let t = PrivacyEngine::from_lists_with_trust(&[(list, true)]);
        t.use_resources_json(RES_JSON).unwrap();
        let r = t.cosmetic_hiding(&page("https://example.com/")).unwrap();
        assert!(r.injected_script.contains("trustedXyz"));
    }

    #[test]
    fn resources_survive_replace_and_deserialize() {
        let list = "example.com##+js(set, foo, 1)";
        let e = PrivacyEngine::from_lists(&[]);
        e.use_resources_json(RES_JSON).unwrap();
        e.replace_filters(PrivacyEngine::from_lists(&[list]));
        let r = e.cosmetic_hiding(&page("https://example.com/")).unwrap();
        assert!(r.injected_script.contains("setConstant"));

        let bytes = PrivacyEngine::from_lists(&[list]).serialize();
        let d = PrivacyEngine::deserialize(&bytes).unwrap();
        d.use_resources_json(RES_JSON).unwrap();
        let r = d.cosmetic_hiding(&page("https://example.com/")).unwrap();
        assert!(r.injected_script.contains("setConstant"));
    }

    #[test]
    fn replace_filters_adopts_resources_of_other() {
        let list = "example.com##+js(set, foo, 1)";
        let e = PrivacyEngine::from_lists(&[list]);
        // No resources anywhere: no script.
        let r = e.cosmetic_hiding(&page("https://example.com/")).unwrap();
        assert!(r.injected_script.is_empty());
        let other = PrivacyEngine::from_lists(&[list]);
        other.use_resources_json(RES_JSON).unwrap();
        e.replace_filters(other);
        let r = e.cosmetic_hiding(&page("https://example.com/")).unwrap();
        assert!(r.injected_script.contains("setConstant"));
        // A later replace without resources keeps the adopted ones.
        e.replace_filters(PrivacyEngine::from_lists(&[list]));
        let r = e.cosmetic_hiding(&page("https://example.com/")).unwrap();
        assert!(r.injected_script.contains("setConstant"));
    }

    #[test]
    fn mode_off_gives_no_script_and_bad_json_errors() {
        let e = PrivacyEngine::from_lists(&["example.com##+js(set, foo, 1)"]);
        e.use_resources_json(RES_JSON).unwrap();
        e.set_site_mode("example.com", PrivacyMode::Off);
        assert!(e.cosmetic_hiding(&page("https://example.com/")).is_none());
        assert!(matches!(
            e.use_resources_json("{not json"),
            Err(PrivacyError::Resources(_))
        ));
    }

    const REDIRECT_RES: &str = r#"{"redirects":[
        {"name":"noop.js","aliases":[],"body":"/*noop*/","contentType":"application/javascript"}
    ]}"#;

    #[test]
    fn redirect_rule_substitutes_the_resource() {
        let e = PrivacyEngine::from_lists(&["||example.com/ads.js$script,redirect=noop.js"]);
        e.use_resources_json(REDIRECT_RES).unwrap();
        let r = req(7, "https://example.com/ads.js", ResourceType::Script, PAGE);
        let v = e.check(&r);
        assert_eq!(
            v.decision,
            RequestDecision::Substitute(Substitute {
                mime: "application/javascript".to_owned(),
                body: b"/*noop*/".to_vec(),
            })
        );
        assert_eq!(v.reason, Some(BlockReason::FilterList));
        // A substitute counts as a block.
        assert!(matches!(e.decide(&r), RequestDecision::Substitute(_)));
        assert_eq!(e.blocked_total(), 1);
        assert_eq!(e.blocked_for(ViewId(7)), 1);
        assert_eq!(
            e.top_blocked_for(ViewId(7), 5),
            vec![("example.com".to_owned(), 1)]
        );
    }

    #[test]
    fn redirect_rule_without_resource_blocks() {
        let e = PrivacyEngine::from_lists(&["||example.com/ads.js$script,redirect=noop.js"]);
        assert_eq!(
            decide(&e, "https://example.com/ads.js", ResourceType::Script, PAGE),
            RequestDecision::Block
        );
    }

    #[test]
    fn plain_rule_still_blocks_and_off_allows_redirects() {
        let e = PrivacyEngine::from_lists(&[
            "||example.com/x.js",
            "||example.com/ads.js$script,redirect=noop.js",
        ]);
        e.use_resources_json(REDIRECT_RES).unwrap();
        assert_eq!(
            decide(&e, "https://example.com/x.js", ResourceType::Script, PAGE),
            RequestDecision::Block
        );
        e.set_default_mode(PrivacyMode::Off);
        assert_eq!(
            decide(&e, "https://example.com/ads.js", ResourceType::Script, PAGE),
            RequestDecision::Allow
        );
    }

    #[test]
    fn decodes_data_urls() {
        let b64 = decode_data_url("data:image/gif;base64,R0lGODlh").unwrap();
        assert_eq!(b64.mime, "image/gif");
        let text = decode_data_url("data:text/plain;charset=utf-8,a%20b%zz%4").unwrap();
        assert_eq!(text.mime, "text/plain");
        assert_eq!(text.body, b"a b%zz%4");
        assert!(decode_data_url("data:;base64,AAAA").is_none());
        assert!(decode_data_url("data:text/plain;base64,!!!").is_none());
        assert!(decode_data_url("https://a.test/").is_none());
        assert!(decode_data_url("data:text/plain").is_none());
    }
}
