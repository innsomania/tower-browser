//! The Launchpad panel (the new-tab button, ⌘T and ⌘K, [`PopMode::Launchpad`]): the rules behind
//! it without any window.
//!
//! The panel opens ON TOP of the current tab (the page below stays loaded and visible, dimmed)
//! as an opaque centered card: a search field and, while nothing is typed, up to four sections
//! of icon tiles in five columns, each with a "Daha fazla" link that grows it to three rows:
//!
//! * "Öneriler": the most visited sites (the core's `top_sites`);
//! * "Yer imleri": the newest bookmarks;
//! * "Açık sekmeler": the window's open tabs;
//! * "Sponsorlu": the sponsored tiles of `sponsored` (labelled, at most
//!   [`sponsored::MAX_TILES`], titles cut at [`sponsored::TITLE_MAX`], a site the user already
//!   has among the suggestions is dropped with [`sponsored::without_hosts`]).
//!
//! A section without items is not shown. Private and protected windows never show "Öneriler",
//! "Yer imleri" or "Sponsorlu" (nothing from the history or the bookmarks, no sponsors); they keep the field, the open tabs and the typed results.
//! "Sponsorlu" also needs the `newtab.show_sponsored` setting on. Typed text replaces the
//! sections with the search result list (`suggest::Panel`: open tabs, bookmarks, history, the
//! engine's suggestions and a first "go to / search the web" row).
//!
//! What a tile does ([`tile_action`]): an open tab is switched to; every other tile opens in a
//! NEW tab after the active one, so the page under the panel is never navigated. Opening the
//! panel writes nothing; its data is read on the panel worker ([`LaunchpadData`]).
//!
//! A blank tab (`about:blank`, an empty address) shows no page: the page area stays empty and
//! the Launchpad opens over it by itself, once each time a blank tab becomes the active one
//! ([`auto_open`]): at startup with a blank tab, after the last tab was closed (the core
//! opens a blank one), and when switching to an existing blank tab. Esc or a click outside
//! closes it and it stays closed until the next change. It never opens by itself in page
//! full screen, nor without a tab (a window without a tab only gets it from the button, ⌘T or ⌘K).

use app_core::{Bookmark, HistoryEntry};
use engine_api::Favicon;

use crate::panels::{PopMode, layout};
use crate::sponsored::{self, Sponsored};
use crate::suggest::SearchAction;
use crate::view_model::{TabId, TabView, color_of, short_domain, site_letter};

/// Tiles per row.
pub const COLS: usize = 5;
/// Rows a section grows to with "Daha fazla".
pub const MAX_ROWS: usize = 3;
/// Most tiles of a section.
pub const SECTION_MAX: usize = COLS * MAX_ROWS;
/// The field's placeholder.
pub const PLACEHOLDER: &str = "Ara ya da adres yaz";
/// The dim line shown while a search finds no row.
pub const HINT: &str = "Search tabs, bookmarks, history and the web";

/// Whether the field holds text to search for (else the sections show).
#[must_use]
pub fn is_typed(text: &str) -> bool {
    !text.trim().is_empty()
}
/// The small label under a sponsored tile.
pub const SPONSORED_LABEL: &str = "Sponsorlu";
/// The link that grows a section.
pub const MORE: &str = "Daha fazla";
/// The link that shrinks it again.
pub const LESS: &str = "Daha az";

/// The four sections, in the order they are shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SectionKind {
    /// The most visited sites.
    Suggestions,
    /// The newest bookmarks.
    Bookmarks,
    /// The window's open tabs.
    OpenTabs,
    /// The sponsored tiles.
    Sponsored,
}

impl SectionKind {
    /// The bold title.
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::Suggestions => "Öneriler",
            Self::Bookmarks => "Yer imleri",
            Self::OpenTabs => "Açık sekmeler",
            Self::Sponsored => "Sponsorlu",
        }
    }

    /// Position in an expanded-flags array ([`Expanded`]).
    #[must_use]
    pub fn index(self) -> usize {
        match self {
            Self::Suggestions => 0,
            Self::Bookmarks => 1,
            Self::OpenTabs => 2,
            Self::Sponsored => 3,
        }
    }
}

/// Which sections the user grew with "Daha fazla" (by [`SectionKind::index`]).
pub type Expanded = [bool; 4];

/// What a tile opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// An address: opens in a new tab.
    Url(String),
    /// An open tab: switched to.
    Tab(TabId),
}

/// One icon tile.
#[derive(Clone, Debug, PartialEq)]
pub struct Tile {
    /// The name under the icon.
    pub label: String,
    /// The small line under the name (only [`SPONSORED_LABEL`]; empty otherwise).
    pub sub: &'static str,
    /// The letter of the fallback tile.
    pub letter: String,
    /// The fallback tile's color.
    pub color: [u8; 3],
    /// The site's own icon, when an open tab has reported one.
    pub favicon: Option<Favicon>,
    /// What a click does.
    pub target: Target,
}

/// One section with all its tiles (at most [`SECTION_MAX`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    /// Which section.
    pub kind: SectionKind,
    /// Its tiles.
    pub tiles: Vec<Tile>,
}

impl Section {
    /// The tiles shown now: one row, or [`MAX_ROWS`] rows when `expanded`.
    #[must_use]
    pub fn shown(&self, expanded: bool) -> &[Tile] {
        let n = if expanded { SECTION_MAX } else { COLS };
        &self.tiles[..self.tiles.len().min(n)]
    }

    /// Whether "Daha fazla" is offered (more tiles than one row).
    #[must_use]
    pub fn can_expand(&self) -> bool {
        self.tiles.len() > COLS
    }
}

/// What kind of window the panel is in; it decides which sections show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowKind {
    /// An ordinary window: every section.
    Normal,
    /// A private window: no suggestions, bookmarks or sponsors.
    Private,
    /// A protected window (it saves nothing): like a private one.
    Protected,
}

impl WindowKind {
    /// The kind of a window from its flags (protected wins).
    #[must_use]
    pub fn of(private: bool, protected: bool) -> Self {
        if protected {
            Self::Protected
        } else if private {
            Self::Private
        } else {
            Self::Normal
        }
    }

    /// Whether the worker should read the most visited sites and the bookmarks.
    #[must_use]
    pub fn full(self) -> bool {
        self == Self::Normal
    }
}

/// One frequently visited site (what the worker reads).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SiteData {
    /// The site's home page; a click opens it.
    pub url: String,
    /// The site name shown under the tile (host without `www.`).
    pub host: String,
}

/// One bookmark.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadingData {
    /// The bookmark's title (the host when it has none).
    pub title: String,
    /// The address a click opens.
    pub url: String,
    /// The host shown after the title.
    pub host: String,
}

/// Whether the page area is blank: the active tab has an empty address and its page is not in
/// full screen. Without a tab there is nothing blank to show.
#[must_use]
pub fn blank_shown(active: Option<&TabView>, fullscreen: bool) -> bool {
    !fullscreen && active.is_some_and(|t| t.url.trim().is_empty())
}

/// What the shell knew at one update, to decide about opening the panel by itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    /// The page area was blank ([`blank_shown`]).
    pub blank: bool,
    /// The active tab.
    pub tab: Option<TabId>,
}

/// Whether the panel opens by itself: the page area is blank now and it was not before
/// (a blank tab appeared, or leaving full screen) or another tab is the active one. It does not
/// open again for the same blank tab, never in full screen or on a non-blank tab, and never
/// without a tab.
#[must_use]
pub fn auto_open(before: Seen, now: Seen) -> bool {
    now.blank && (!before.blank || before.tab != now.tab)
}

/// Whether the panel that opened by itself over a blank tab closes by itself: the same tab
/// that was blank got a page (a window opened with a URL navigates its first blank tab after
/// it was created). A switch to another tab, or a tab that was never blank, does not count.
#[must_use]
pub fn auto_close(before: Seen, now: Seen) -> bool {
    before.blank && !now.blank && now.tab.is_some() && before.tab == now.tab
}

/// A `newtab.show_sponsored` value as on or off (anything but `off` is on).
#[must_use]
pub fn sponsored_on(value: &str) -> bool {
    !value.trim().eq_ignore_ascii_case("off")
}

/// What the panel worker reads when the panel opens (reads only; nothing is stored).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaunchpadData {
    /// The most visited sites, most visited first (at most [`SECTION_MAX`]).
    pub sites: Vec<SiteData>,
    /// The newest bookmarks, newest first (at most [`SECTION_MAX`]).
    pub bookmarks: Vec<ReadingData>,
}

impl LaunchpadData {
    /// Builds the data from what the core returned; bookmarks without an address are skipped.
    #[must_use]
    pub fn from_core(top: &[HistoryEntry], bookmarks: &[Bookmark]) -> Self {
        let sites = top
            .iter()
            .take(SECTION_MAX)
            .map(|e| SiteData {
                url: e.url.to_string(),
                host: short_domain(e.url.as_str()),
            })
            .collect();
        let bookmarks = bookmarks
            .iter()
            .filter_map(|b| {
                let url = b.url.as_ref()?;
                let host = short_domain(url.as_str());
                let title = if b.title.trim().is_empty() {
                    host.clone()
                } else {
                    b.title.trim().to_owned()
                };
                Some(ReadingData {
                    title,
                    url: url.to_string(),
                    host,
                })
            })
            .take(SECTION_MAX)
            .collect();
        Self { sites, bookmarks }
    }
}

/// Whether the worker should read the sites and bookmarks (a normal window only).
#[must_use]
pub fn wants_data(kind: WindowKind) -> bool {
    kind.full()
}

/// The favicon of any open tab on the site `host`.
fn favicon_of(host: &str, tabs: &[TabView]) -> Option<Favicon> {
    if host.is_empty() {
        return None;
    }
    tabs.iter()
        .filter(|t| t.favicon.is_some() && short_domain(&t.url) == host)
        .find_map(|t| t.favicon.clone())
}

fn tile(label: &str, host: &str, favicon: Option<Favicon>, target: Target) -> Tile {
    let source = if host.is_empty() { label } else { host };
    Tile {
        label: label.to_owned(),
        sub: "",
        letter: site_letter(source),
        color: color_of(host),
        favicon,
        target,
    }
}

/// The sections to show, in order, empty ones left out.
///
/// `kind` decides the privacy rules (see the module docs); `sponsored_on` is the
/// `newtab.show_sponsored` setting and `sponsored_list` the list of sponsors
/// ([`sponsored::shipped`], empty today).
#[must_use]
pub fn sections(
    kind: WindowKind,
    data: &LaunchpadData,
    tabs: &[TabView],
    sponsored_on: bool,
    sponsored_list: &[Sponsored],
) -> Vec<Section> {
    let mut out = Vec::new();
    let normal = kind == WindowKind::Normal;
    let mut push = |kind: SectionKind, tiles: Vec<Tile>| {
        if !tiles.is_empty() {
            out.push(Section { kind, tiles });
        }
    };
    if normal {
        push(
            SectionKind::Suggestions,
            data.sites
                .iter()
                .take(SECTION_MAX)
                .map(|s| {
                    tile(
                        &s.host,
                        &s.host,
                        favicon_of(&s.host, tabs),
                        Target::Url(s.url.clone()),
                    )
                })
                .collect(),
        );
        push(
            SectionKind::Bookmarks,
            data.bookmarks
                .iter()
                .take(SECTION_MAX)
                .map(|b| {
                    tile(
                        &b.title,
                        &b.host,
                        favicon_of(&b.host, tabs),
                        Target::Url(b.url.clone()),
                    )
                })
                .collect(),
        );
    }
    push(
        SectionKind::OpenTabs,
        tabs.iter()
            .filter_map(|t| {
                // A blank tab (no address) has nothing to switch to.
                if t.url.trim().is_empty() {
                    return None;
                }
                let host = short_domain(&t.url);
                let label = if !t.title.trim().is_empty() {
                    t.title.trim().to_owned()
                } else if !host.is_empty() {
                    host.clone()
                } else {
                    return None;
                };
                Some(tile(&label, &host, t.favicon.clone(), Target::Tab(t.id)))
            })
            .take(SECTION_MAX)
            .collect(),
    );
    if normal && sponsored_on {
        let own: Vec<&str> = data.sites.iter().map(|s| s.host.as_str()).collect();
        push(
            SectionKind::Sponsored,
            sponsored::without_hosts(sponsored_list, &own)
                .into_iter()
                .take(sponsored::MAX_TILES)
                .map(|s| {
                    let title: String = s.title.chars().take(sponsored::TITLE_MAX).collect();
                    let mut t = tile(
                        &title,
                        &s.host,
                        favicon_of(&s.host, tabs),
                        Target::Url(s.url),
                    );
                    t.sub = SPONSORED_LABEL;
                    t
                })
                .collect(),
        );
    }
    out
}

/// What a click on a tile does: an open tab is switched to, everything else opens in a new
/// tab after the active one ([`crate::suggest::search_action`] for typed results is the same).
#[must_use]
pub fn tile_action(tile: &Tile) -> SearchAction {
    match &tile.target {
        Target::Tab(id) => SearchAction::Switch(*id),
        Target::Url(url) if url.trim().is_empty() => SearchAction::Nothing,
        Target::Url(url) => SearchAction::NewTab(url.trim().to_owned()),
    }
}

/// Rows of tiles for `n` tiles.
#[must_use]
pub fn tile_rows(n: usize) -> usize {
    n.div_ceil(COLS)
}

/// The height in px of the sections' block (what the card's body holds), given which
/// sections are grown. `layout::LAUNCHPAD_*` mirrors `ui/shell.slint`.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn sections_height(sections: &[Section], expanded: &Expanded) -> f64 {
    sections
        .iter()
        .map(|s| {
            let rows = tile_rows(s.shown(expanded[s.kind.index()]).len());
            layout::LAUNCHPAD_SECTION_TITLE
                + rows as f64 * layout::LAUNCHPAD_TILE_ROW
                + layout::LAUNCHPAD_SECTION_GAP
        })
        .sum()
}

/// The height in px of the typed-result list: `rows` result rows, or the hint line for none.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn results_height(rows: usize) -> f64 {
    if rows == 0 {
        layout::LAUNCHPAD_HINT_ROW
    } else {
        rows.min(crate::suggest::MAX_ROWS) as f64 * layout::LAUNCHPAD_RESULT_ROW
    }
}

/// What a press of the new-tab button or ⌘T does, given the open panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaunchpadToggle {
    /// The Launchpad is open: close it.
    Close,
    /// Open it (any other open panel is replaced: one panel at a time). Works without a tab.
    Open,
}

/// The rule for the button and ⌘T.
#[must_use]
pub fn launchpad_toggle(open: Option<PopMode>) -> LaunchpadToggle {
    if open == Some(PopMode::Launchpad) {
        LaunchpadToggle::Close
    } else {
        LaunchpadToggle::Open
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(host: &str) -> SiteData {
        SiteData {
            url: format!("https://{host}/"),
            host: host.to_owned(),
        }
    }

    fn mark(title: &str, host: &str) -> ReadingData {
        ReadingData {
            title: title.to_owned(),
            url: format!("https://{host}/page"),
            host: host.to_owned(),
        }
    }

    fn tab(id: TabId, title: &str, url: &str) -> TabView {
        let mut t = TabView::blank(id);
        t.title = title.to_owned();
        t.url = url.to_owned();
        t
    }

    fn data() -> LaunchpadData {
        LaunchpadData {
            sites: vec![site("youtube.com"), site("example.org")],
            bookmarks: vec![mark("Rust", "rust-lang.org")],
        }
    }

    fn kinds(list: &[Section]) -> Vec<SectionKind> {
        list.iter().map(|s| s.kind).collect()
    }

    fn sponsors() -> Vec<Sponsored> {
        sponsored::parse(
            r#"[{"title":"Acme","url":"https://acme.example/"},
                {"title":"Beta","url":"https://beta.example/"},
                {"title":"Mine","url":"https://youtube.com/"}]"#,
        )
    }

    #[test]
    fn a_normal_window_shows_every_section_that_has_items() {
        let tabs = vec![tab(1, "YouTube", "https://www.youtube.com/watch?v=1")];
        let list = sections(WindowKind::Normal, &data(), &tabs, true, &sponsors());
        assert_eq!(
            kinds(&list),
            vec![
                SectionKind::Suggestions,
                SectionKind::Bookmarks,
                SectionKind::OpenTabs,
                SectionKind::Sponsored
            ]
        );
    }

    #[test]
    fn empty_sections_are_hidden() {
        let none = LaunchpadData::default();
        let list = sections(WindowKind::Normal, &none, &[], true, &[]);
        assert!(list.is_empty());
        let tabs = vec![tab(1, "A", "https://a.example/")];
        let list = sections(WindowKind::Normal, &none, &tabs, true, &[]);
        assert_eq!(kinds(&list), vec![SectionKind::OpenTabs]);
        // A blank tab has nothing to show.
        let blank = vec![TabView::blank(7)];
        assert!(sections(WindowKind::Normal, &none, &blank, true, &[]).is_empty());
    }

    #[test]
    fn private_and_protected_windows_keep_only_the_open_tabs() {
        let tabs = vec![tab(1, "A", "https://a.example/")];
        for kind in [WindowKind::Private, WindowKind::Protected] {
            let list = sections(kind, &data(), &tabs, true, &sponsors());
            assert_eq!(kinds(&list), vec![SectionKind::OpenTabs], "{kind:?}");
        }
        assert!(!wants_data(WindowKind::Private) && !wants_data(WindowKind::Protected));
        assert!(wants_data(WindowKind::Normal));
    }

    #[test]
    fn sponsored_needs_the_setting_and_a_non_empty_list() {
        let off = sections(WindowKind::Normal, &data(), &[], false, &sponsors());
        assert!(!kinds(&off).contains(&SectionKind::Sponsored));
        let empty = sections(WindowKind::Normal, &data(), &[], true, &[]);
        assert!(!kinds(&empty).contains(&SectionKind::Sponsored));
        // What ships today is an empty list.
        let shipped = sections(WindowKind::Normal, &data(), &[], true, sponsored::shipped());
        assert!(!kinds(&shipped).contains(&SectionKind::Sponsored));
    }

    #[test]
    fn sponsored_tiles_are_labelled_capped_and_skip_the_users_own_sites() {
        let list = sections(WindowKind::Normal, &data(), &[], true, &sponsors());
        let sp = list
            .iter()
            .find(|s| s.kind == SectionKind::Sponsored)
            .unwrap();
        // "Mine" is youtube.com, which is among the suggestions.
        let labels: Vec<&str> = sp.tiles.iter().map(|t| t.label.as_str()).collect();
        assert_eq!(labels, vec!["Acme", "Beta"]);
        assert!(sp.tiles.iter().all(|t| t.sub == SPONSORED_LABEL));
        assert!(sp.tiles.len() <= sponsored::MAX_TILES);
        assert_eq!(
            tile_action(&sp.tiles[0]),
            SearchAction::NewTab("https://acme.example/".to_owned())
        );
    }

    #[test]
    fn a_section_grows_from_one_row_to_three() {
        let many = LaunchpadData {
            sites: (0..20).map(|i| site(&format!("s{i}.example"))).collect(),
            bookmarks: Vec::new(),
        };
        let list = sections(WindowKind::Normal, &many, &[], false, &[]);
        let s = &list[0];
        assert_eq!(s.tiles.len(), SECTION_MAX);
        assert!(s.can_expand());
        assert_eq!(s.shown(false).len(), COLS);
        assert_eq!(s.shown(true).len(), SECTION_MAX);
        let few = sections(WindowKind::Normal, &data(), &[], false, &[]);
        assert!(!few[0].can_expand());
        let mut open = [false; 4];
        let small = sections_height(&list, &open);
        open[SectionKind::Suggestions.index()] = true;
        assert!(sections_height(&list, &open) > small);
    }

    #[test]
    fn tiles_switch_to_open_tabs_and_open_the_rest_in_a_new_tab() {
        let tabs = vec![tab(9, "Docs", "https://docs.example/")];
        let list = sections(WindowKind::Normal, &data(), &tabs, false, &[]);
        let by = |k: SectionKind| list.iter().find(|s| s.kind == k).unwrap();
        assert_eq!(
            tile_action(&by(SectionKind::OpenTabs).tiles[0]),
            SearchAction::Switch(9)
        );
        assert_eq!(
            tile_action(&by(SectionKind::Suggestions).tiles[0]),
            SearchAction::NewTab("https://youtube.com/".to_owned())
        );
        assert_eq!(
            tile_action(&by(SectionKind::Bookmarks).tiles[0]),
            SearchAction::NewTab("https://rust-lang.org/page".to_owned())
        );
        let blank = Tile {
            target: Target::Url("  ".to_owned()),
            ..by(SectionKind::Suggestions).tiles[0].clone()
        };
        assert_eq!(tile_action(&blank), SearchAction::Nothing);
    }

    #[test]
    fn the_button_cmd_t_and_cmd_k_open_close_and_replace() {
        assert_eq!(launchpad_toggle(None), LaunchpadToggle::Open);
        assert_eq!(
            launchpad_toggle(Some(PopMode::Launchpad)),
            LaunchpadToggle::Close
        );
        for other in [
            PopMode::Shield,
            PopMode::Menu,
            PopMode::History,
            PopMode::Groups,
        ] {
            assert_eq!(launchpad_toggle(Some(other)), LaunchpadToggle::Open);
        }
        // No tab is needed: the rule takes no tab argument at all.
    }

    #[test]
    fn typed_text_switches_to_the_results() {
        assert!(!is_typed("") && !is_typed("   "));
        assert!(is_typed("rust"));
        assert!(!HINT.is_empty());
    }

    #[test]
    fn card_is_centered_capped_and_fits_a_small_window() {
        let (w, h) = (1100.0, 700.0);
        let card = layout::launchpad_card(w, h, 400.0);
        assert_eq!(card.width, layout::LAUNCHPAD_WIDTH);
        assert!((card.left - (w - layout::LAUNCHPAD_WIDTH) / 2.0).abs() < 1e-9);
        assert!((card.top - h * layout::LAUNCHPAD_TOP_FRACTION).abs() < 1e-9);
        assert!(
            (card.height - (layout::LAUNCHPAD_HEADER + 400.0 + layout::LAUNCHPAD_PAD_BOTTOM)).abs()
                < 1e-9
        );
        // 480 x 360 window: the page area is 302 px high.
        let page_h = 360.0 - crate::CHROME_HEIGHT;
        let small = layout::launchpad_card(480.0, page_h, 900.0);
        assert!(small.width <= 480.0 - 2.0 * layout::MARGIN);
        assert!(small.left >= layout::MARGIN - 1e-9);
        assert!(small.top >= layout::LAUNCHPAD_TOP_MIN);
        assert!(small.top + small.height <= page_h - layout::MARGIN + 1e-9);
        let tiny = layout::launchpad_card(30.0, page_h, 100.0);
        assert!(tiny.width >= 0.0 && tiny.left >= 0.0);
    }

    #[test]
    fn the_frame_is_the_page_area() {
        let f = layout::frame(PopMode::Launchpad, 0, 1100.0, 760.0);
        assert_eq!(f.left, 0.0);
        assert_eq!(f.top, crate::CHROME_HEIGHT);
        assert_eq!(f.width, 1100.0);
        assert_eq!(f.height, 760.0 - crate::CHROME_HEIGHT);
    }

    #[test]
    fn result_height_follows_the_search_rows() {
        assert_eq!(results_height(0), layout::LAUNCHPAD_HINT_ROW);
        assert_eq!(results_height(3), 3.0 * layout::LAUNCHPAD_RESULT_ROW);
        assert_eq!(
            results_height(500),
            results_height(crate::suggest::MAX_ROWS)
        );
    }

    fn seen(blank: bool, tab: u64) -> Seen {
        Seen {
            blank,
            tab: Some(tab),
        }
    }

    #[test]
    fn blank_page_area_rules() {
        let blank = tab(1, "", "");
        let page = tab(2, "A", "https://a.example/");
        assert!(blank_shown(Some(&blank), false));
        assert!(!blank_shown(Some(&blank), true), "never in full screen");
        assert!(!blank_shown(Some(&page), false));
        assert!(!blank_shown(None, false), "no tab, nothing blank");
    }

    #[test]
    fn auto_close_when_the_blank_tab_gets_a_page() {
        assert!(auto_close(seen(true, 1), seen(false, 1)));
        assert!(!auto_close(seen(true, 1), seen(false, 2)));
        assert!(!auto_close(seen(false, 1), seen(false, 1)));
        assert!(!auto_close(seen(true, 1), seen(true, 1)));
        assert!(!auto_close(seen(true, 1), Seen::default()));
    }

    #[test]
    fn auto_open_once_per_blank_tab() {
        // A blank tab becomes active (startup, last tab closed): opens.
        assert!(auto_open(Seen::default(), seen(true, 1)));
        assert!(auto_open(seen(false, 1), seen(true, 2)));
        // The same blank tab on the next update (Esc closed the panel): not again.
        assert!(!auto_open(seen(true, 1), seen(true, 1)));
        // Another blank tab becomes active: opens again.
        assert!(auto_open(seen(true, 1), seen(true, 2)));
        // A page, no tab, or full screen: never.
        assert!(!auto_open(seen(true, 1), seen(false, 2)));
        assert!(!auto_open(Seen::default(), Seen::default()));
        assert!(!auto_open(seen(false, 1), seen(false, 1)));
        let fullscreen = Seen {
            blank: blank_shown(Some(&tab(3, "", "")), true),
            tab: Some(3),
        };
        assert!(!auto_open(seen(false, 2), fullscreen));
    }

    #[test]
    fn sponsored_setting_values() {
        assert!(sponsored_on("on"));
        assert!(sponsored_on(""));
        assert!(!sponsored_on("off"));
        assert!(!sponsored_on(" OFF "));
    }

    #[test]
    fn window_kind_from_flags() {
        assert_eq!(WindowKind::of(false, false), WindowKind::Normal);
        assert_eq!(WindowKind::of(true, false), WindowKind::Private);
        assert_eq!(WindowKind::of(true, true), WindowKind::Protected);
        assert_eq!(WindowKind::of(false, true), WindowKind::Protected);
    }
}
