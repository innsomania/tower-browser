//! Widevine CDM download (no VMP signing, so DRM sites that demand it still refuse).
//!
//! The Widevine CDM is a Chromium component. A CEF app has to ask the
//! component updater for it, otherwise the profile's `WidevineCdm` folder
//! stays empty and EME players (Vimeo, ...) report a rights error. Chromium
//! registers its components some time after the context is initialized, so
//! the component is looked up again every few seconds (bounded) and the
//! download is retried with a growing delay when it fails. Only Chromium's
//! own updater makes network calls.

use cef::*;
use tracing::{info, warn};

/// The Widevine component id in Chromium's component updater.
const WIDEVINE_ID: &str = "oimompecagnajdejgnnjijobebaeigek";

/// Time between two looks for the not yet registered component.
const LOOKUP_INTERVAL_MS: i64 = 2_000;
/// Looks before giving up (about two minutes).
const MAX_LOOKUPS: u32 = 60;
/// Delay before the first retry of a failed download; doubles every time.
const FIRST_RETRY_MS: i64 = 5_000;
/// Failed downloads before giving up.
const MAX_FAILURES: u32 = 6;

/// A component with no version, or the placeholder version `0.0.0.0` that
/// Chromium reports for a registered but never installed component, has
/// never been installed.
fn needs_install(version: &str) -> bool {
    let version = version.trim();
    version.is_empty() || version == "0.0.0.0"
}

/// The delay before look number `lookups + 1`, or `None` when the bound is hit.
fn next_lookup_delay(lookups: u32) -> Option<i64> {
    (lookups < MAX_LOOKUPS).then_some(LOOKUP_INTERVAL_MS)
}

/// The delay before retry number `failures` after that many failed
/// downloads (5 s, 10 s, 20 s, ...), or `None` when the bound is hit.
fn next_retry_delay(failures: u32) -> Option<i64> {
    (failures > 0 && failures < MAX_FAILURES).then(|| FIRST_RETRY_MS << (failures - 1))
}

wrap_task! {
    struct WidevineTask {
        lookups: u32,
        failures: u32,
    }

    impl Task {
        fn execute(&self) {
            run(self.lookups, self.failures);
        }
    }
}

wrap_component_update_callback! {
    struct WidevineUpdateCallback {
        failures: u32,
    }

    impl ComponentUpdateCallback {
        fn on_complete(&self, component_id: Option<&CefString>, error: ComponentUpdateError) {
            let id = component_id.map(ToString::to_string).unwrap_or_default();
            if error == ComponentUpdateError::NONE {
                info!("component update finished: {id}");
                return;
            }
            let failures = self.failures + 1;
            warn!("component update failed: {id} result {error:?} (failure {failures})");
            if let Some(delay) = next_retry_delay(failures) {
                schedule(0, failures, delay);
            }
        }
    }
}

/// Run `run(lookups, failures)` on the UI thread after `delay_ms`.
fn schedule(lookups: u32, failures: u32, delay_ms: i64) {
    let mut task = WidevineTask::new(lookups, failures);
    post_delayed_task(ThreadId::UI, Some(&mut task), delay_ms);
}

/// Look for the Widevine component and ask for it when it is not installed.
/// `lookups` looks already happened; `failures` downloads already failed.
fn run(lookups: u32, failures: u32) {
    let Some(updater) = component_updater_get() else {
        warn!("component updater unavailable");
        return;
    };
    let id = CefString::from(WIDEVINE_ID);
    let Some(component) = updater.component_by_id(Some(&id)) else {
        match next_lookup_delay(lookups) {
            Some(delay) => schedule(lookups + 1, failures, delay),
            None => warn!("Widevine component was never registered"),
        }
        return;
    };
    let version = CefString::from(&component.version()).to_string();
    if !needs_install(&version) {
        info!("Widevine CDM {version} already installed");
        return;
    }
    info!("requesting Widevine CDM download");
    let mut callback = WidevineUpdateCallback::new(failures);
    updater.update(
        Some(&id),
        ComponentUpdatePriority::FOREGROUND,
        Some(&mut callback),
    );
}

/// Start looking for the Widevine component. Call on the UI thread after the
/// context is initialized.
pub(crate) fn request_widevine() {
    run(0, 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_version_needs_install() {
        assert!(needs_install(""));
        assert!(needs_install("  "));
        assert!(needs_install("0.0.0.0"));
        assert!(!needs_install("4.10.2891.0"));
    }

    #[test]
    fn lookups_are_bounded() {
        assert_eq!(next_lookup_delay(0), Some(LOOKUP_INTERVAL_MS));
        assert_eq!(next_lookup_delay(MAX_LOOKUPS - 1), Some(LOOKUP_INTERVAL_MS));
        assert_eq!(next_lookup_delay(MAX_LOOKUPS), None);
    }

    #[test]
    fn retry_delay_grows_and_is_bounded() {
        assert_eq!(next_retry_delay(0), None);
        assert_eq!(next_retry_delay(1), Some(5_000));
        assert_eq!(next_retry_delay(2), Some(10_000));
        assert_eq!(next_retry_delay(3), Some(20_000));
        assert_eq!(next_retry_delay(MAX_FAILURES), None);
    }
}
