//! The "restart to update" notice and the rule for when to look for an update: pure logic, no
//! network, no file writes, no timers.
//!
//! * [`should_check`] decides whether a background check is due: the setting `update.auto_check`
//!   is on, the run is not `--smoke`, and the last check is missing or at least a day old (a last
//!   check in the future, after a clock jump, counts as "check now").
//! * [`UpdateNotice`] is the notice state of one window: hidden, or showing that a version is
//!   ready. Dismissing hides it until a *different* version is ready; the same version stays
//!   hidden. A version text is accepted only when it is `x.y.z` (see `core_update::Version`).
//!
//! The "Restart" button only produces [`NoticeAction::Restart`] (and dismisses the notice); the
//! check, the cache and the install-and-relaunch are in `updater`. Nothing here starts a check.

use std::time::{Duration, SystemTime};

use core_update::Version;

/// Time between two automatic checks.
pub const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// Label of the confirming button.
pub const RESTART_LABEL: &str = "Restart";
/// Label of the dismissing button.
pub const LATER_LABEL: &str = "Later";

/// Whether an automatic update check is due now.
///
/// True only when `auto_check` is on, the run is not a smoke run, and `last_check` is missing or
/// at least [`CHECK_INTERVAL`] before `now`. A `last_check` after `now` (clock jump) is "due".
pub fn should_check(
    auto_check: bool,
    last_check: Option<SystemTime>,
    now: SystemTime,
    smoke: bool,
) -> bool {
    if !auto_check || smoke {
        return false;
    }
    match last_check {
        None => true,
        Some(last) => match now.duration_since(last) {
            Ok(age) => age >= CHECK_INTERVAL,
            Err(_) => true,
        },
    }
}

/// What a press on a notice button asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeAction {
    /// Restart now to install (the caller installs the prepared update, see `updater`).
    Restart,
    /// Hide the notice until a newer version is ready.
    Later,
}

/// The notice state of one window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UpdateNotice {
    /// The version being offered, when the notice shows.
    ready: Option<String>,
    /// The version the user last dismissed.
    dismissed: Option<Version>,
}

impl UpdateNotice {
    /// A hidden notice.
    pub fn new() -> Self {
        Self::default()
    }

    /// A version is ready to install. Ignored when the text is not `x.y.z`, or when it is the
    /// version already dismissed or an older one.
    pub fn on_update_ready(&mut self, version: &str) {
        let Ok(parsed) = Version::parse(version) else {
            return;
        };
        if self.dismissed.is_some_and(|d| parsed <= d) {
            return;
        }
        self.ready = Some(parsed.to_string());
    }

    /// Hides the notice until a newer version than the shown one is ready.
    pub fn dismiss(&mut self) {
        if let Some(shown) = self.ready.take()
            && let Ok(v) = Version::parse(&shown)
        {
            self.dismissed = Some(v);
        }
    }

    /// Whether the notice shows.
    pub fn is_visible(&self) -> bool {
        self.ready.is_some()
    }

    /// The offered version while the notice shows.
    pub fn version(&self) -> Option<&str> {
        self.ready.as_deref()
    }

    /// The notice text while it shows.
    pub fn text(&self) -> Option<String> {
        self.ready.as_deref().map(notice_text)
    }

    /// A button was pressed: `Later` dismisses; `Restart` dismisses too (a failed install keeps
    /// the notice hidden) and is reported to the caller, which does the install.
    pub fn press(&mut self, action: NoticeAction) -> NoticeAction {
        self.dismiss();
        action
    }
}

/// "Version {v} is ready. Restart to update."
pub fn notice_text(version: &str) -> String {
    format!("Version {version} is ready. Restart to update.")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
    }

    const DAY: u64 = 24 * 60 * 60;

    #[test]
    fn check_is_off_when_the_setting_is_off() {
        assert!(!should_check(false, None, at(10 * DAY), false));
        assert!(!should_check(false, Some(at(0)), at(10 * DAY), false));
    }

    #[test]
    fn check_is_off_in_smoke_runs() {
        assert!(!should_check(true, None, at(10 * DAY), true));
    }

    #[test]
    fn check_is_due_when_never_checked() {
        assert!(should_check(true, None, at(10 * DAY), false));
    }

    #[test]
    fn check_waits_a_day() {
        let last = at(5 * DAY);
        assert!(!should_check(true, Some(last), at(5 * DAY), false));
        assert!(!should_check(true, Some(last), at(6 * DAY - 1), false));
        assert!(should_check(true, Some(last), at(6 * DAY), false));
        assert!(should_check(true, Some(last), at(9 * DAY), false));
    }

    #[test]
    fn a_last_check_in_the_future_means_check_now() {
        assert!(should_check(true, Some(at(20 * DAY)), at(10 * DAY), false));
        assert!(!should_check(
            false,
            Some(at(20 * DAY)),
            at(10 * DAY),
            false
        ));
        assert!(!should_check(true, Some(at(20 * DAY)), at(10 * DAY), true));
    }

    #[test]
    fn the_notice_is_hidden_by_default() {
        let n = UpdateNotice::new();
        assert!(!n.is_visible());
        assert_eq!(n.version(), None);
        assert_eq!(n.text(), None);
    }

    #[test]
    fn a_ready_version_shows_with_its_text() {
        let mut n = UpdateNotice::new();
        n.on_update_ready("1.2.3");
        assert!(n.is_visible());
        assert_eq!(n.version(), Some("1.2.3"));
        assert_eq!(
            n.text().as_deref(),
            Some("Version 1.2.3 is ready. Restart to update.")
        );
    }

    #[test]
    fn dismiss_hides_and_the_same_version_stays_hidden() {
        let mut n = UpdateNotice::new();
        n.on_update_ready("1.2.3");
        n.dismiss();
        assert!(!n.is_visible());
        n.on_update_ready("1.2.3");
        assert!(!n.is_visible());
        n.on_update_ready("1.2.2");
        assert!(!n.is_visible());
    }

    #[test]
    fn a_newer_version_shows_again_after_dismiss() {
        let mut n = UpdateNotice::new();
        n.on_update_ready("1.2.3");
        n.dismiss();
        n.on_update_ready("1.2.4");
        assert!(n.is_visible());
        assert_eq!(n.version(), Some("1.2.4"));
        n.on_update_ready("1.10.0");
        assert_eq!(n.version(), Some("1.10.0"));
    }

    #[test]
    fn bad_version_text_is_ignored() {
        let mut n = UpdateNotice::new();
        for bad in [
            "", "1", "1.2", "1.2.3.4", "v1.2.3", "1.2.x", "01.2.3", "1.2.3 ", "<b>1.2.3",
        ] {
            n.on_update_ready(bad);
            assert!(!n.is_visible(), "{bad:?}");
        }
        n.on_update_ready("2.0.0");
        n.on_update_ready("junk");
        assert_eq!(n.version(), Some("2.0.0"));
    }

    #[test]
    fn dismiss_without_a_notice_does_nothing() {
        let mut n = UpdateNotice::new();
        n.dismiss();
        n.on_update_ready("0.0.1");
        assert!(n.is_visible());
    }

    #[test]
    fn buttons_both_hide_and_report_the_action() {
        let mut n = UpdateNotice::new();
        n.on_update_ready("1.0.0");
        assert_eq!(n.press(NoticeAction::Restart), NoticeAction::Restart);
        assert!(!n.is_visible());
        n.on_update_ready("1.0.1");
        assert_eq!(n.press(NoticeAction::Later), NoticeAction::Later);
        assert!(!n.is_visible());
    }
}
