//! Page zoom: Chrome's zoom steps, and the zoom level kept per site (host).
//!
//! Setting `zoom.sites` holds `host=percent` pairs separated by `;`, sorted by
//! host; a site at 100 % is not stored. The engine only gets "this view at N
//! percent" (`EngineCommand::SetZoom`); which level a page has is decided here.

use std::collections::BTreeMap;

use engine_api::Url;

/// Settings key holding the per-site zoom levels.
pub(crate) const SITES_KEY: &str = "zoom.sites";

/// Zoom of a page nobody changed.
pub const DEFAULT_PERCENT: u16 = 100;

/// The zoom levels in percent, as in Chrome.
pub const STEPS: [u16; 17] = [
    25, 33, 50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200, 250, 300, 400, 500,
];

/// The next higher step; the highest step stays.
#[must_use]
pub fn step_up(percent: u16) -> u16 {
    STEPS
        .iter()
        .copied()
        .find(|s| *s > percent)
        .unwrap_or(STEPS[STEPS.len() - 1])
}

/// The next lower step; the lowest step stays.
#[must_use]
pub fn step_down(percent: u16) -> u16 {
    STEPS
        .iter()
        .rev()
        .copied()
        .find(|s| *s < percent)
        .unwrap_or(STEPS[0])
}

/// What the user asks for with the zoom shortcuts and the badge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoomAction {
    /// Next higher step (⌘+).
    In,
    /// Next lower step (⌘-).
    Out,
    /// Back to 100 % (⌘0, or a click on the badge).
    Reset,
    /// A given level, held to the range of the steps.
    Set(u16),
}

impl ZoomAction {
    /// The level this action leads to from `current`.
    #[must_use]
    pub fn apply(self, current: u16) -> u16 {
        match self {
            Self::In => step_up(current),
            Self::Out => step_down(current),
            Self::Reset => DEFAULT_PERCENT,
            Self::Set(p) => p.clamp(STEPS[0], STEPS[STEPS.len() - 1]),
        }
    }
}

/// The site a zoom level belongs to: the lowercase host of a web page; pages
/// without a host (`about:`, `data:`) have no zoom.
#[must_use]
pub fn host_of(url: &Url) -> Option<String> {
    url.host_str()
        .map(|h| h.trim_end_matches('.').to_ascii_lowercase())
        .filter(|h| !h.is_empty())
}

/// The zoom level of every site that is not at 100 %.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SiteZoom {
    levels: BTreeMap<String, u16>,
}

impl SiteZoom {
    /// The level of `host` (100 when none is stored).
    #[must_use]
    pub fn level(&self, host: &str) -> u16 {
        self.levels.get(host).copied().unwrap_or(DEFAULT_PERCENT)
    }

    /// Stores the level of `host`; 100 forgets it.
    pub fn set(&mut self, host: &str, percent: u16) {
        if percent == DEFAULT_PERCENT {
            self.levels.remove(host);
        } else {
            self.levels.insert(host.to_owned(), percent);
        }
    }

    /// Reads the stored value; entries that are not `host=percent` are skipped.
    #[must_use]
    pub fn parse(value: &str) -> Self {
        let mut zoom = Self::default();
        for entry in value.split(';') {
            let Some((host, percent)) = entry.split_once('=') else {
                continue;
            };
            let host = host.trim().to_ascii_lowercase();
            let Ok(percent) = percent.trim().parse::<u16>() else {
                continue;
            };
            if !host.is_empty() && STEPS.contains(&percent) {
                zoom.set(&host, percent);
            }
        }
        zoom
    }

    /// The value to store: `host=percent` pairs sorted by host (empty when
    /// every site is at 100 %).
    #[must_use]
    pub fn format(&self) -> String {
        self.levels
            .iter()
            .map(|(host, percent)| format!("{host}={percent}"))
            .collect::<Vec<_>>()
            .join(";")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_walk_through_chromes_table() {
        let mut p = 100;
        let mut up = Vec::new();
        for _ in 0..12 {
            p = step_up(p);
            up.push(p);
        }
        assert_eq!(
            up,
            [110, 125, 150, 175, 200, 250, 300, 400, 500, 500, 500, 500]
        );
        let mut p = 100;
        let mut down = Vec::new();
        for _ in 0..9 {
            p = step_down(p);
            down.push(p);
        }
        assert_eq!(down, [90, 80, 75, 67, 50, 33, 25, 25, 25]);
    }

    #[test]
    fn a_level_between_steps_moves_to_the_next_step() {
        assert_eq!(step_up(120), 125);
        assert_eq!(step_down(120), 110);
        assert_eq!(step_up(0), 25);
        assert_eq!(step_down(1000), 500);
    }

    #[test]
    fn actions_lead_to_a_level() {
        assert_eq!(ZoomAction::In.apply(100), 110);
        assert_eq!(ZoomAction::Out.apply(100), 90);
        assert_eq!(ZoomAction::Reset.apply(300), 100);
        assert_eq!(ZoomAction::Set(150).apply(100), 150);
        assert_eq!(ZoomAction::Set(5).apply(100), 25);
        assert_eq!(ZoomAction::Set(9000).apply(100), 500);
    }

    #[test]
    fn only_web_pages_have_a_site() {
        let host = |s: &str| host_of(&Url::parse(s).unwrap());
        assert_eq!(
            host("https://Wikipedia.org./a"),
            Some("wikipedia.org".into())
        );
        assert_eq!(host("about:blank"), None);
        assert_eq!(host("data:text/html,x"), None);
    }

    #[test]
    fn levels_are_per_site_and_100_is_not_stored() {
        let mut z = SiteZoom::default();
        assert_eq!(z.level("a.com"), 100);
        z.set("b.com", 150);
        z.set("a.com", 75);
        assert_eq!(z.level("a.com"), 75);
        assert_eq!(z.level("c.com"), 100);
        assert_eq!(z.format(), "a.com=75;b.com=150");
        z.set("a.com", 100);
        assert_eq!(z.format(), "b.com=150");
        z.set("b.com", 100);
        assert_eq!(z.format(), "");
    }

    #[test]
    fn stored_value_round_trips_and_bad_entries_are_skipped() {
        let z = SiteZoom::parse("b.com=150; A.com=75;broken;c.com=abc;d.com=133;=110;e.com=100");
        assert_eq!(z.format(), "a.com=75;b.com=150");
        assert_eq!(SiteZoom::parse(&z.format()), z);
        assert_eq!(SiteZoom::parse(""), SiteZoom::default());
    }
}
