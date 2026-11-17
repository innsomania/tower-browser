//! Automatic site groups of the island (Slint-free).
//!
//! Tabs are grouped by SITE: the registrable domain of the address
//! (`en.wikipedia.org` and `tr.wikipedia.org` are both `wikipedia.org`;
//! `news.bbc.co.uk` is `bbc.co.uk`). IP addresses and single-label hosts such
//! as `localhost` are their own site; tabs without a host (a blank new tab,
//! `about:blank`) share the empty site. Everything is local: the public
//! suffix list is compiled into the `psl` crate, nothing is fetched.
//!
//! This is a view over the tab list. Nothing here changes tabs.

use crate::view_model::{TabId, short_domain};

/// Width of a group tile in the island (24 px icon plus 5 px for the badge
/// that sticks out at its top-right); mirrored by `ui/shell.slint`.
pub const TILE_W: f32 = 29.0;
/// Gap between two entries of the island row.
pub const GAP: f32 = 10.0;
/// Width of the "+N" tile.
pub const PLUS_W: f32 = 30.0;
/// Margin between the active tile and its title slot.
pub const TITLE_MARGIN: f32 = 8.0;
/// Shortest and longest title text (`tokens.md` section 4).
pub const TITLE_MIN: f32 = 80.0;
pub const TITLE_MAX: f32 = 240.0;
/// Horizontal padding inside the island around the row (7 px + 10 px).
pub const ISLAND_PAD: f32 = 17.0;

/// Width of the navigation pill (back, forward, reload): three 15 px icons
/// with 14 px between them and 15 px at both ends (its 1 px border included);
/// mirrored by `ui/shell.slint`.
pub const NAV_W: f32 = 103.0;
/// Gap between the navigation pill and the round search pill, plus that
/// pill's width (`tokens.md` section 4: the search pill sits 44 px left of
/// the island).
pub const SEARCH_OFFSET: f32 = 44.0;
/// Gap between the left pill and the navigation pill.
pub const NAV_GAP: f32 = 6.0;
/// The island's longest width (`tokens.md` section 4).
pub const ISLAND_MAX: f32 = 460.0;
/// The island never gets narrower than this (about one tile and a title).
pub const ISLAND_MIN: f32 = 80.0;
/// The island grows by this much while its address field is open.
pub const EDIT_GROW: f32 = 20.0;

/// Left edge of the navigation pill given the right edge of the left pill.
#[must_use]
pub fn nav_x(left_pill_end: f32) -> f32 {
    left_pill_end + NAV_GAP
}

/// The island's longest width in a window `window_w` wide when the
/// navigation pill starts at `nav_x`: the island stays centred, so it must
/// leave the navigation pill's width, the search pill and the growth of the
/// open address field free on BOTH sides. Mirrored by `island-max` in
/// `ui/shell.slint`.
#[must_use]
pub fn island_max(window_w: f32, nav_x: f32) -> f32 {
    let each_side = nav_x + NAV_W + NAV_GAP + SEARCH_OFFSET + EDIT_GROW / 2.0;
    (window_w - 2.0 * each_side).clamp(ISLAND_MIN, ISLAND_MAX)
}

/// Left edge of the island: centred in the window, but never closer to the
/// navigation pill than its search pill needs (in a window too narrow for
/// both, the island moves right instead of overlapping). Mirrored by
/// `island-x` in `ui/shell.slint`.
#[must_use]
pub fn island_x(window_w: f32, island_w: f32, nav_x: f32) -> f32 {
    ((window_w - island_w) / 2.0).max(nav_x + NAV_W + NAV_GAP + SEARCH_OFFSET)
}

/// Start of the group key of a pinned tab (a pinned tab is a group of its
/// own); the control character cannot be part of a site.
pub const PIN_PREFIX: &str = "\u{1}pin:";

/// The group key of the pinned tab `id`.
#[must_use]
pub fn pin_key(id: TabId) -> String {
    format!("{PIN_PREFIX}{id}")
}

/// Whether `key` is the key of a pinned tab's group.
#[must_use]
pub fn is_pin_key(key: &str) -> bool {
    key.starts_with(PIN_PREFIX)
}

/// The site key of an address: the registrable domain, the host itself for IP
/// addresses and single-label hosts, `""` without a host.
#[must_use]
pub fn site_of(url: &str) -> String {
    let host = short_domain(url);
    if host.is_empty() {
        return host;
    }
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if bare.parse::<std::net::IpAddr>().is_ok() {
        return host;
    }
    psl::domain_str(&host).map_or(host.clone(), str::to_owned)
}

/// Keeps `order` (the fixed group order) in step with the sites currently
/// present: sites without tabs leave, new sites are appended in the order the
/// tab list first shows them. Existing groups never move.
pub fn sync_order(order: &mut Vec<String>, sites_in_tab_order: &[String]) {
    order.retain(|s| sites_in_tab_order.contains(s));
    for s in sites_in_tab_order {
        if !order.contains(s) {
            order.push(s.clone());
        }
    }
}

/// The tab after `active` in `tabs`, wrapping around; `active` itself when
/// it is the only one (or not in the list, then the first tab).
#[must_use]
pub fn next_in_group(tabs: &[TabId], active: TabId) -> Option<TabId> {
    let pos = tabs.iter().position(|t| *t == active);
    match pos {
        Some(i) => tabs.get((i + 1) % tabs.len()).copied(),
        None => tabs.first().copied(),
    }
}

/// Which groups the island shows and how wide the active title may be.
#[derive(Debug, Clone, PartialEq)]
pub struct Fit {
    /// Indexes of the visible groups, in group order.
    pub visible: Vec<usize>,
    /// Number of groups collapsed into the "+N" tile (0: no such tile).
    pub hidden: usize,
    /// Width of the active title text, 80 to 240 px.
    pub title_max: f32,
}

/// Width of `shown` tiles with the title slot at its minimum, plus the "+N"
/// tile when something is hidden.
fn needed(shown: usize, hidden: bool, with_title: bool) -> f32 {
    let entries = shown + usize::from(hidden);
    let mut w = shown as f32 * TILE_W + entries.saturating_sub(1) as f32 * GAP;
    if hidden {
        w += PLUS_W;
    }
    if with_title {
        w += TITLE_MARGIN + TITLE_MIN;
    }
    w
}

/// Decides which of `count` groups fit in `available` px (the island's
/// maximum width minus its padding). The groups that do not fit collapse
/// into one "+N" tile at the end; the active group is always visible, in its
/// own place. The title keeps at least 80 px.
#[must_use]
pub fn fit_groups(count: usize, active: Option<usize>, available: f32) -> Fit {
    let active = active.filter(|a| *a < count);
    let with_title = active.is_some();
    let mut shown = count;
    while shown > 1 && needed(shown, shown < count, with_title) > available {
        shown -= 1;
    }
    let mut visible: Vec<usize> = (0..shown.min(count)).collect();
    if let Some(a) = active
        && !visible.contains(&a)
    {
        visible.pop();
        visible.push(a);
    }
    let hidden = count - visible.len();
    let fixed = needed(visible.len(), hidden > 0, false);
    let title_max = if with_title {
        (available - fixed - TITLE_MARGIN).clamp(TITLE_MIN, TITLE_MAX)
    } else {
        TITLE_MIN
    };
    Fit {
        visible,
        hidden,
        title_max,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_is_the_registrable_domain() {
        assert_eq!(site_of("https://en.wikipedia.org/wiki/A"), "wikipedia.org");
        assert_eq!(site_of("https://tr.wikipedia.org/"), "wikipedia.org");
        assert_eq!(site_of("https://www.youtube.com/watch?v=1"), "youtube.com");
        assert_eq!(site_of("https://news.bbc.co.uk/x"), "bbc.co.uk");
        assert_eq!(site_of("https://bbc.co.uk/"), "bbc.co.uk");
        assert_eq!(site_of("https://a.b.rust-lang.org:8080/"), "rust-lang.org");
        assert_eq!(site_of("https://user.github.io/"), "user.github.io");
    }

    #[test]
    fn ip_localhost_and_no_host_are_their_own_site() {
        assert_eq!(site_of("http://127.0.0.1:3000/x"), "127.0.0.1");
        assert_eq!(site_of("http://192.168.1.5/"), "192.168.1.5");
        assert_eq!(site_of("http://[::1]:80/"), "[::1]");
        assert_eq!(site_of("http://localhost:8000/"), "localhost");
        assert_eq!(site_of(""), "");
        assert_eq!(site_of("about:blank"), "");
        assert_eq!(site_of("data:text/html,hi"), "");
    }

    #[test]
    fn order_keeps_existing_groups_in_place() {
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        let mut order = Vec::new();
        sync_order(&mut order, &s(&["a.com", "b.com", "a.com", "c.com"]));
        assert_eq!(order, s(&["a.com", "b.com", "c.com"]));
        // A tab list that now starts with c.com does not reorder the groups.
        sync_order(&mut order, &s(&["c.com", "a.com", "b.com"]));
        assert_eq!(order, s(&["a.com", "b.com", "c.com"]));
        // A new site goes to the end; an emptied group leaves.
        sync_order(&mut order, &s(&["c.com", "d.com", "b.com"]));
        assert_eq!(order, s(&["b.com", "c.com", "d.com"]));
    }

    #[test]
    fn next_in_group_wraps() {
        assert_eq!(next_in_group(&[1, 2, 3], 1), Some(2));
        assert_eq!(next_in_group(&[1, 2, 3], 3), Some(1));
        assert_eq!(next_in_group(&[4], 4), Some(4));
        assert_eq!(next_in_group(&[1, 2], 9), Some(1));
        assert_eq!(next_in_group(&[], 1), None);
    }

    #[test]
    fn island_leaves_room_for_the_navigation_pill_when_centred() {
        // Left pill ends at 88, so the navigation pill starts at 94.
        let nav = nav_x(88.0);
        assert!((nav - 94.0).abs() < f32::EPSILON);
        for w in [700.0_f32, 900.0, 1100.0, 1600.0] {
            let max = island_max(w, nav);
            assert!((ISLAND_MIN..=ISLAND_MAX).contains(&max), "{w}: {max}");
            // Even with the address field open the island stays centred ...
            let edit_w = max + EDIT_GROW;
            let x = island_x(w, edit_w, nav);
            if max > ISLAND_MIN {
                assert!((x - (w - edit_w) / 2.0).abs() < 0.01, "{w}: centred");
            }
            // ... and its search pill does not touch the navigation pill.
            assert!(x - SEARCH_OFFSET >= nav + NAV_W + NAV_GAP - 0.01, "{w}");
        }
        // Wide windows keep the full 460 px.
        assert!((island_max(1600.0, nav) - ISLAND_MAX).abs() < f32::EPSILON);
    }

    #[test]
    fn island_shrinks_then_moves_in_a_narrow_window() {
        let nav = 94.0;
        // Narrower window, narrower island (never below the minimum).
        assert!(island_max(800.0, nav) < island_max(1000.0, nav));
        assert!((island_max(480.0, nav) - ISLAND_MIN).abs() < f32::EPSILON);
        // At the minimum width the island no longer fits centred beside both
        // pills: it moves right, away from the navigation pill.
        let w = island_max(480.0, nav);
        let x = island_x(480.0, w, nav);
        assert!(x > (480.0 - w) / 2.0);
        assert!(x - SEARCH_OFFSET >= nav + NAV_W + NAV_GAP - 0.01);
    }

    #[test]
    fn everything_fits_without_a_plus_tile() {
        // 3 tiles + title: 3*29 + 2*10 + 88 = 195.
        let f = fit_groups(3, Some(0), 443.0);
        assert_eq!(f.visible, [0, 1, 2]);
        assert_eq!(f.hidden, 0);
        assert!((f.title_max - 240.0).abs() < f32::EPSILON);
        let tight = fit_groups(3, Some(1), 195.0);
        assert_eq!(tight.hidden, 0);
        assert!((tight.title_max - 80.0).abs() < f32::EPSILON);
    }

    #[test]
    fn groups_that_do_not_fit_collapse_into_plus() {
        let f = fit_groups(12, Some(0), 443.0);
        assert!(f.hidden > 0 && f.visible.len() + f.hidden == 12);
        assert_eq!(f.visible, (0..f.visible.len()).collect::<Vec<_>>());
        let w = needed(f.visible.len(), true, true);
        assert!(w <= 443.0, "{w}");
        assert!(needed(f.visible.len() + 1, true, true) > 443.0);
    }

    #[test]
    fn the_active_group_is_always_visible() {
        let f = fit_groups(12, Some(10), 443.0);
        assert!(f.visible.contains(&10));
        assert_eq!(f.visible.last(), Some(&10));
        assert_eq!(f.visible.len() + f.hidden, 12);
        // Even a tiny width keeps the active group.
        let tiny = fit_groups(5, Some(4), 10.0);
        assert_eq!(tiny.visible, [4]);
        assert_eq!(tiny.hidden, 4);
        assert!((tiny.title_max - 80.0).abs() < f32::EPSILON);
        // No groups, no tiles.
        assert_eq!(fit_groups(0, None, 400.0).visible, Vec::<usize>::new());
    }

    #[test]
    fn title_gets_the_room_that_is_left_within_80_to_240() {
        let f = fit_groups(2, Some(0), 213.0);
        // 2*29 + 10 = 68 fixed, minus the margin: 213 - 68 - 8 = 137.
        assert!((f.title_max - 137.0).abs() < 0.01);
    }
}
