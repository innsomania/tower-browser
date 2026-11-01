//! Privacy wiring helpers: stored site modes and filter updates.
//!
//! Settings: `privacy.default` holds `strict|balanced|off` (balanced when missing or
//! invalid); `privacy.sites` holds `host=mode` pairs separated by `;`, sorted by host.

use std::collections::BTreeMap;
use std::sync::Arc;

use core_filters::{FilterCache, FilterList, UpdateReport};
use core_privacy::{PrivacyEngine, PrivacyMode};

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

/// Run one filter update and, when the engine was rebuilt, swap it into `privacy`.
pub(crate) async fn run_update(
    cache: FilterCache,
    lists: Vec<FilterList>,
    privacy: Arc<PrivacyEngine>,
    now_ms: i64,
    force: bool,
) -> Result<UpdateReport, AppError> {
    let client = core_filters::http_client().map_err(|e| AppError::Filters(e.to_string()))?;
    let report = cache.update(&client, &lists, now_ms, force).await;
    if report.engine_rebuilt {
        let loaded = tokio::task::spawn_blocking(move || cache.load_engine())
            .await
            .map_err(|e| AppError::Filters(e.to_string()))?;
        if let Some(engine) = loaded {
            privacy.replace_filters(engine);
        }
    }
    Ok(report)
}
