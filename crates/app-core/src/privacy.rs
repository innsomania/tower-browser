//! Privacy wiring helpers: stored site modes and filter updates.
//!
//! Settings: `privacy.default` holds `strict|balanced|off` (balanced when missing or
//! invalid); `privacy.sites` holds `host=mode` pairs separated by `;`, sorted by host.
//!
//! The dangerous-site list ([`DangerGuard`]) is loaded from its cache at start
//! without network and refreshed with the filter lists (same 24 h cadence, same
//! update lock); the engine asks it about every main-frame navigation.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use core_filters::{
    DangerCache, DangerList, DangerSource, FilterCache, FilterList, ListOutcome, UpdateReport,
};
use core_privacy::{PrivacyEngine, PrivacyMode};
use engine_api::{NavigationGuard, Url};

use crate::AppError;

/// Settings key holding the default privacy mode.
pub(crate) const DEFAULT_KEY: &str = "privacy.default";

/// Settings key holding the per-site overrides.
pub(crate) const SITES_KEY: &str = "privacy.sites";

/// Normalize a host the way the privacy engine does (trim, drop trailing dots, lowercase)
/// and reject values that cannot be stored.
pub(crate) fn normalize_host(host: &str) -> Result<String, AppError> {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty()
        || host
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == ';' || c == '=')
    {
        return Err(AppError::InvalidPrivacy(format!("invalid host {host:?}")));
    }
    Ok(host)
}

/// Parse the stored `privacy.sites` value; invalid entries are skipped.
pub(crate) fn parse_sites(value: &str) -> BTreeMap<String, PrivacyMode> {
    value
        .split(';')
        .filter_map(|entry| {
            let (host, mode) = entry.split_once('=')?;
            let host = normalize_host(host).ok()?;
            Some((host, mode.trim().parse().ok()?))
        })
        .collect()
}

/// Serialize overrides as `host=mode` pairs sorted by host.
pub(crate) fn format_sites(sites: &BTreeMap<String, PrivacyMode>) -> String {
    sites
        .iter()
        .map(|(host, mode)| format!("{host}={mode}"))
        .collect::<Vec<_>>()
        .join(";")
}

/// Run one filter update (lists and the scriptlet resource file) and, when the
/// engine was rebuilt or the resources changed, swap a freshly loaded engine
/// (resources applied) into `privacy`.
pub(crate) async fn run_update(
    cache: FilterCache,
    lists: Vec<FilterList>,
    resources: FilterList,
    privacy: Arc<PrivacyEngine>,
    now_ms: i64,
    force: bool,
) -> Result<UpdateReport, AppError> {
    let client = core_filters::http_client().map_err(|e| AppError::Filters(e.to_string()))?;
    let report = cache.update(&client, &lists, now_ms, force).await;
    let res = cache
        .update_resources(&client, &resources, now_ms, force)
        .await;
    if report.engine_rebuilt || res.changed {
        let loaded = tokio::task::spawn_blocking(move || cache.load_engine())
            .await
            .map_err(|e| AppError::Filters(e.to_string()))?;
        if let Some(engine) = loaded {
            privacy.replace_filters(engine);
        }
    }
    Ok(report)
}

/// The app's [`NavigationGuard`]: the current dangerous-site list, swapped as a
/// whole when a new one is loaded (a lookup only takes a read lock).
pub(crate) struct DangerGuard {
    list: RwLock<Arc<DangerList>>,
}

impl DangerGuard {
    pub(crate) fn new(list: DangerList) -> Self {
        Self {
            list: RwLock::new(Arc::new(list)),
        }
    }

    fn current(&self) -> Arc<DangerList> {
        Arc::clone(
            &self
                .list
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    fn replace(&self, list: DangerList) {
        *self
            .list
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::new(list);
    }
}

impl NavigationGuard for DangerGuard {
    fn is_dangerous(&self, url: &Url) -> bool {
        self.current().is_dangerous(url)
    }
}

/// Refresh the dangerous-site list: download (24 h cadence), then swap the new
/// list into `guard` without blocking the caller's thread. With no list cached and
/// a failed download one line goes to stderr; only the built-in test host is
/// blocked then.
pub(crate) async fn run_danger_update(
    cache: DangerCache,
    sources: Vec<DangerSource>,
    guard: Arc<DangerGuard>,
    now_ms: i64,
    force: bool,
) {
    if sources.is_empty() {
        return;
    }
    let unavailable = |why: &str| {
        if guard.current().is_empty() {
            eprintln!(
                "oxira: dangerous-site list unavailable ({why}); only the built-in test site is blocked"
            );
        }
    };
    let client = match core_filters::http_client() {
        Ok(client) => client,
        Err(err) => return unavailable(&err.to_string()),
    };
    let outcomes = cache.update(&client, &sources, now_ms, force).await;
    if outcomes.iter().any(|(_, o)| *o == ListOutcome::Updated) {
        let loaded = tokio::task::spawn_blocking(move || cache.load(&sources)).await;
        match loaded {
            Ok(list) => guard.replace(list),
            Err(err) => unavailable(&err.to_string()),
        }
    } else if let Some((_, ListOutcome::Failed(why))) = outcomes
        .iter()
        .find(|(_, o)| matches!(o, ListOutcome::Failed(_)))
    {
        unavailable(why);
    }
}
