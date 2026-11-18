//! The new tab page: the logic behind it, without any window.
//!
//! A blank tab (`about:blank`, shown with an empty address) shows a Slint page in the
//! window's page area instead of the native page view (`ui/newtab.slint`; the shell hides
//! that window's page view while the ACTIVE tab is blank, see [`page_shown`]). This module
//! holds what can be tested without a window:
//!
//! * when the page shows ([`page_shown`]) and when its data is read again ([`needs_refresh`]);
//! * the clock, the date line and the greeting by local hour ([`clock_text`], [`date_text`],
//!   [`greeting`]);
//! * what the cards show for a normal, a private and a protected window ([`view`]): a normal
//!   window shows shortcuts, the blocked count, the reading list (the newest bookmarks) and
//!   the recently closed tabs; private and protected windows only the clock, the greeting,
//!   the search bar and the shortcuts (no sponsored tiles there). A column without rows is hidden;
//! * the data the panel worker reads ([`NewTabData`], [`Request::NewTab`] /
//!   [`Reply::NewTab`] in `panels`): the most visited sites, the four newest bookmarks, the
//!   closed tabs of this window and the blocked count. Showing the page writes nothing;
//! * what the Customize sheet changes ([`Prefs`], read from the `newtab.*` settings and
//!   `appearance.mode`): the wallpaper ([`Wallpaper`]: `auto`, a preset or a copied image; a missing
//!   file reads as `auto`), the glass level ([`glass_alpha`], [`sheet_alpha`]) and five card
//!   switches, plus `newtab.show_sponsored` (see [`sponsored`]). A card switched off is removed from the view and the layout reflows as when its data
//!   is empty; private and protected windows keep their rules whatever the switches say;
//! * the arrangement of the page for a given size ([`layout`]): the clock shrinks, shortcut
//!   tiles wrap or drop, the shelf stacks its columns or goes away, so nothing overflows or
//!   overlaps down to the browser's smallest size (480 x 360 window).
//!
//! [`Request::NewTab`]: crate::panels::Request::NewTab
//! [`Reply::NewTab`]: crate::panels::Reply::NewTab

use std::path::{Path, PathBuf};

use app_core::{Bookmark, ClosedTabInfo, HistoryEntry};
use engine_api::Favicon;

use crate::panels::{civil_from_days, local_day};
use crate::sponsored::{self, Sponsored};
use crate::theme::ModeChoice;
use crate::view_model::{TabId, TabView, color_of, short_domain, site_letter};

/// Most shortcut tiles.
pub const SITE_LIMIT: usize = 8;
/// Most rows of the reading list.
pub const READING_LIMIT: usize = 4;
/// Most rows of the recently closed list.
pub const CLOSED_LIMIT: usize = 4;

const HOUR_MS: i64 = 3_600_000;
const MINUTE_MS: i64 = 60_000;
const DAY_MS: i64 = 24 * HOUR_MS;

/// The newest image size the sheet accepts, in bytes (20 MB).
pub const WALLPAPER_MAX_BYTES: u64 = 20 * 1024 * 1024;

/// The new tab wallpaper (`newtab.wallpaper`).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Wallpaper {
    /// Dark dunes in the dark look, light dunes in the light look.
    #[default]
    Auto,
    /// The dark dunes.
    Dusk,
    /// The light dunes.
    Daylight,
    /// A dark blue gradient.
    DeepSea,
    /// A violet to rose gradient.
    Sunset,
    /// A light grey-blue gradient.
    Mist,
    /// An image file (a copy in the profile folder).
    Image(PathBuf),
}

impl Wallpaper {
    /// Reads a stored value: `auto`, a preset id or an image path. An unusable value, and a path
    /// for which `exists` says no (the file is gone), mean [`Wallpaper::Auto`].
    #[must_use]
    pub fn parse(value: &str, exists: &dyn Fn(&Path) -> bool) -> Self {
        let v = value.trim();
        match v.to_ascii_lowercase().as_str() {
            "dusk" => Self::Dusk,
            "daylight" => Self::Daylight,
            "deep-sea" => Self::DeepSea,
            "sunset" => Self::Sunset,
            "mist" => Self::Mist,
            _ => {
                let path = Path::new(v);
                if path.is_absolute() && exists(path) {
                    Self::Image(path.to_path_buf())
                } else {
                    Self::Auto
                }
            }
        }
    }

    /// The swatch this wallpaper selects in the sheet: `dusk`, `daylight`, `deep-sea`, `sunset`,
    /// `mist` or `image`; `auto` selects the dunes of the current look.
    #[must_use]
    pub fn swatch(&self, app_dark: bool) -> &'static str {
        match self {
            Self::Auto if app_dark => "dusk",
            Self::Auto | Self::Daylight => "daylight",
            Self::Dusk => "dusk",
            Self::DeepSea => "deep-sea",
            Self::Sunset => "sunset",
            Self::Mist => "mist",
            Self::Image(_) => "image",
        }
    }

    /// Whether the page uses its dark tones (light text) over this wallpaper: the dark ones do,
    /// the light ones do not, `auto` and an image follow the app's look.
    #[must_use]
    pub fn dark_tone(&self, app_dark: bool) -> bool {
        match self {
            Self::Auto | Self::Image(_) => app_dark,
            Self::Dusk | Self::DeepSea | Self::Sunset => true,
            Self::Daylight | Self::Mist => false,
        }
    }

    /// The two colors of a gradient preset, from top to bottom; `None` for dunes and images.
    #[must_use]
    pub fn gradient(&self) -> Option<([u8; 3], [u8; 3])> {
        match self {
            Self::DeepSea => Some(([0x0f, 0x20, 0x27], [0x2c, 0x53, 0x64])),
            Self::Sunset => Some(([0x3a, 0x1c, 0x4a], [0xc8, 0x6b, 0x5a])),
            Self::Mist => Some(([0xe9, 0xee, 0xf2], [0xb7, 0xc4, 0xcc])),
            _ => None,
        }
    }

    /// Whether the dark dunes show (`auto` follows the app's look).
    #[must_use]
    pub fn dark_dunes(&self, app_dark: bool) -> bool {
        match self {
            Self::Auto => app_dark,
            Self::Dusk => true,
            _ => false,
        }
    }
}

/// The preset id a swatch click stores, and the stored value of the wallpaper.
impl Wallpaper {
    /// The storage form (`newtab.wallpaper`).
    #[must_use]
    pub fn setting(&self) -> String {
        match self {
            Self::Auto => "auto".to_owned(),
            Self::Dusk => "dusk".to_owned(),
            Self::Daylight => "daylight".to_owned(),
            Self::DeepSea => "deep-sea".to_owned(),
            Self::Sunset => "sunset".to_owned(),
            Self::Mist => "mist".to_owned(),
            Self::Image(p) => p.display().to_string(),
        }
    }
}

/// Opacity of the glass fills at the clearest setting (level 0).
pub const GLASS_CLEAR: f32 = 0.12;
/// Opacity of the glass fills at the most frosted setting (level 100).
pub const GLASS_FROSTED: f32 = 0.88;
/// The level that keeps the look of the page before it was customizable.
pub const GLASS_DEFAULT: u8 = 50;

/// The opacity of the page's glass fills (cards, search bar, shelf, chip, Customize button)
/// for a glass `level` 0..=100: [`GLASS_CLEAR`] at 0, the page's own fill at
/// [`GLASS_DEFAULT`] (0.36 over dark tones, 0.46 over light ones) and [`GLASS_FROSTED`] at 100,
/// straight lines between. Edges do not change.
#[must_use]
pub fn glass_alpha(level: u8, dark_tone: bool) -> f32 {
    let level = f32::from(level.min(100));
    let mid = if dark_tone { 0.36 } else { 0.46 };
    let half = f32::from(GLASS_DEFAULT);
    if level <= half {
        GLASS_CLEAR + (mid - GLASS_CLEAR) * level / half
    } else {
        mid + (GLASS_FROSTED - mid) * (level - half) / (100.0 - half)
    }
}

/// The opacity of the Customize sheet's fill: it follows the glass level but never gets so clear
/// that its text cannot be read (0.55 at level 0 up to 0.95 at 100).
#[must_use]
pub fn sheet_alpha(level: u8) -> f32 {
    0.55 + 0.4 * f32::from(level.min(100)) / 100.0
}

/// What the Customize sheet holds: the `newtab.*` settings and `appearance.mode`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prefs {
    /// `appearance.mode` (the same setting the Settings window changes).
    pub mode: ModeChoice,
    /// `newtab.wallpaper`.
    pub wallpaper: Wallpaper,
    /// `newtab.glass`, 0..=100.
    pub glass: u8,
    /// `newtab.show_clock`: the date, the clock and the greeting.
    pub clock: bool,
    /// `newtab.show_shortcuts`.
    pub shortcuts: bool,
    /// `newtab.show_reading`.
    pub reading: bool,
    /// `newtab.show_closed`.
    pub closed: bool,
    /// `newtab.show_blocked`.
    pub blocked: bool,
    /// `newtab.show_sponsored`: the labelled sponsored tiles at the end of the shortcuts row.
    pub sponsored: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            mode: ModeChoice::Auto,
            wallpaper: Wallpaper::Auto,
            glass: GLASS_DEFAULT,
            clock: true,
            shortcuts: true,
            reading: true,
            closed: true,
            blocked: true,
            sponsored: true,
        }
    }
}

impl Prefs {
    /// From the effective setting values (`get` gives a key's value, empty when unknown). An
    /// unusable value means its default; a wallpaper file that no longer exists means `auto`.
    #[must_use]
    pub fn from_values(get: &dyn Fn(&str) -> String) -> Self {
        let on = |key: &str| !get(key).trim().eq_ignore_ascii_case("off");
        Self {
            mode: ModeChoice::parse(&get(app_core::MODE_KEY)).unwrap_or_default(),
            wallpaper: Wallpaper::parse(&get(app_core::NEWTAB_WALLPAPER_KEY), &|p| p.is_file()),
            glass: get(app_core::NEWTAB_GLASS_KEY)
                .trim()
                .parse::<u8>()
                .ok()
                .filter(|n| *n <= 100)
                .unwrap_or(GLASS_DEFAULT),
            clock: on(app_core::NEWTAB_CLOCK_KEY),
            shortcuts: on(app_core::NEWTAB_SHORTCUTS_KEY),
            reading: on(app_core::NEWTAB_READING_KEY),
            closed: on(app_core::NEWTAB_CLOSED_KEY),
            blocked: on(app_core::NEWTAB_BLOCKED_KEY),
            sponsored: on(app_core::NEWTAB_SPONSORED_KEY),
        }
    }

    /// The `appearance.mode` value of the segmented control.
    #[must_use]
    pub fn mode_id(&self) -> &'static str {
        match self.mode {
            ModeChoice::Auto => "auto",
            ModeChoice::Light => "light",
            ModeChoice::Dark => "dark",
        }
    }
}

/// Whether a chosen image may be used as the wallpaper: a file of at most
/// [`WALLPAPER_MAX_BYTES`].
#[must_use]
pub fn wallpaper_size_ok(bytes: u64) -> bool {
    bytes > 0 && bytes <= WALLPAPER_MAX_BYTES
}

/// The file name the copied wallpaper gets in the profile folder: `newtab-wallpaper.<ext>` with
/// the chosen file's extension in lowercase; a HEIC image is converted to a JPEG. `None` for a
/// type that is not allowed (png, jpg, jpeg, heic, webp).
#[must_use]
pub fn wallpaper_file_name(source: &Path) -> Option<String> {
    let ext = source.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "webp" => Some(format!("newtab-wallpaper.{ext}")),
        "heic" => Some("newtab-wallpaper.jpg".to_owned()),
        _ => None,
    }
}

/// What the layout needs to know besides the window's size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Show {
    /// The date, clock and greeting show.
    pub clock: bool,
    /// The blocked chip shows (it takes the top right).
    pub chip: bool,
    /// Width kept free at the right (the Customize sheet); 0 for none.
    pub reserve_right: f32,
    /// A sponsored tile shows: the tile rows are [`SPONSORED_LABEL_H`] taller for its label.
    pub sponsored: bool,
}

impl Default for Show {
    fn default() -> Self {
        Self {
            clock: true,
            chip: false,
            reserve_right: 0.0,
            sponsored: false,
        }
    }
}

/// Width the page keeps free at the right while the sheet is open as a side panel (the sheet's
/// 330 px, its 16 px margin and a gap), and the window width from which the sheet is a side panel
/// (below it, a bottom sheet).
pub const SHEET_RESERVE: f32 = 380.0;
/// See [`SHEET_RESERVE`].
pub const SHEET_SIDE_MIN_W: f32 = 760.0;

/// What kind of window the page is in; it decides which cards show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowKind {
    /// An ordinary window: every card.
    Normal,
    /// A private window: no reading list, no closed tabs, no blocked count.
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

    /// Whether the worker should read the bookmarks, the closed tabs and the blocked count.
    #[must_use]
    pub fn full(self) -> bool {
        self == Self::Normal
    }
}

/// Whether the new tab page shows: the active tab is blank (empty address) and its page is
/// not in full screen. Without a tab there is nothing to show.
#[must_use]
pub fn page_shown(active: Option<&TabView>, fullscreen: bool) -> bool {
    !fullscreen && active.is_some_and(|t| t.url.trim().is_empty())
}

/// What the shell knew at one update, to decide about reading the data again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    /// The page was showing.
    pub shown: bool,
    /// The active tab.
    pub tab: Option<TabId>,
    /// How many tabs the window had.
    pub tabs: usize,
}

/// Whether the data is read again: when the page appears, when another blank tab becomes
/// active while it shows, and when a tab is closed while it shows (the recently closed list
/// changed).
#[must_use]
pub fn needs_refresh(before: Seen, now: Seen) -> bool {
    now.shown && (!before.shown || before.tab != now.tab || now.tabs < before.tabs)
}

/// The local hour (0-23) of a Unix-millisecond time.
#[must_use]
pub fn hour_of(ms: i64, utc_offset_ms: i64) -> u32 {
    let hours = ms.saturating_add(utc_offset_ms).rem_euclid(DAY_MS) / HOUR_MS;
    u32::try_from(hours).unwrap_or(0)
}

/// The greeting for a local hour: 05-11 "Good morning.", 12-17 "Good afternoon.",
/// 18-22 "Good evening.", otherwise "Good night.".
#[must_use]
pub fn greeting(hour: u32) -> &'static str {
    match hour {
        5..=11 => "Good morning.",
        12..=17 => "Good afternoon.",
        18..=22 => "Good evening.",
        _ => "Good night.",
    }
}

/// The big clock: local time, 24 hours, "09:05".
#[must_use]
pub fn clock_text(ms: i64, utc_offset_ms: i64) -> String {
    let minutes = ms.saturating_add(utc_offset_ms).rem_euclid(DAY_MS) / MINUTE_MS;
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// The date line: "Wednesday, 18 November".
#[must_use]
pub fn date_text(ms: i64, utc_offset_ms: i64) -> String {
    const WEEKDAYS: [&str; 7] = [
        "Sunday",
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
    ];
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    let day = local_day(ms, utc_offset_ms);
    let (_, month, of_month) = civil_from_days(day);
    // 1970-01-01 was a Thursday.
    let weekday = WEEKDAYS[usize::try_from((day + 4).rem_euclid(7)).unwrap_or(0)];
    let month_name = MONTHS[usize::try_from(month - 1).unwrap_or(0).min(11)];
    format!("{weekday}, {of_month} {month_name}")
}

/// How long ago a tab was closed: "Just now", "2 min ago", "1 hr ago", "3 d ago".
#[must_use]
pub fn ago_text(closed_ms: i64, now_ms: i64) -> String {
    let minutes = now_ms.saturating_sub(closed_ms).max(0) / MINUTE_MS;
    if minutes < 1 {
        "Just now".to_owned()
    } else if minutes < 60 {
        format!("{minutes} min ago")
    } else if minutes < 24 * 60 {
        format!("{} hr ago", minutes / 60)
    } else {
        format!("{} d ago", minutes / (24 * 60))
    }
}

/// A number with thousands separators ("1,284").
#[must_use]
pub fn count_text(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The blocked-requests chip: what `blocked_counts` really is (every request the filters
/// blocked since the app started, not a weekly figure). `compact` is the short form for a
/// narrow window. Empty when nothing was blocked (the chip hides).
#[must_use]
pub fn blocked_text(total: u64, compact: bool) -> String {
    if total == 0 {
        String::new()
    } else if compact {
        format!("{} blocked", count_text(total))
    } else {
        format!("{} requests blocked since launch", count_text(total))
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

/// One bookmark of the reading list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadingData {
    /// The bookmark's title (the host when it has none).
    pub title: String,
    /// The address a click opens.
    pub url: String,
    /// The host shown after the title.
    pub host: String,
}

/// One closed tab of this window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClosedData {
    /// The core's entry id (`BrowserHandle::reopen_closed_entry`).
    pub id: u64,
    /// The page title (the host when it had none).
    pub title: String,
    /// The tab's host.
    pub host: String,
    /// When it was closed, Unix milliseconds.
    pub closed_ms: i64,
}

/// What the panel worker read for the page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewTabData {
    /// The most visited sites, most visited first (at most [`SITE_LIMIT`]).
    pub sites: Vec<SiteData>,
    /// The newest bookmarks, newest first (at most [`READING_LIMIT`]).
    pub reading: Vec<ReadingData>,
    /// The closed tabs of this window, most recent first (at most [`CLOSED_LIMIT`]).
    pub closed: Vec<ClosedData>,
    /// Requests blocked since the app started.
    pub blocked: u64,
}

impl NewTabData {
    /// Builds the data from what the core returned. Bookmarks come newest first; those
    /// without an address are skipped.
    #[must_use]
    pub fn from_core(
        top: &[HistoryEntry],
        bookmarks: &[Bookmark],
        closed: &[ClosedTabInfo],
        blocked: u64,
    ) -> Self {
        let sites = top
            .iter()
            .take(SITE_LIMIT)
            .map(|e| SiteData {
                url: e.url.to_string(),
                host: short_domain(e.url.as_str()),
            })
            .collect();
        let reading = bookmarks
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
            .take(READING_LIMIT)
            .collect();
        let closed = closed
            .iter()
            .take(CLOSED_LIMIT)
            .map(|c| {
                let host = short_domain(c.url.as_str());
                let title = if c.title.trim().is_empty() {
                    if host.is_empty() {
                        c.url.to_string()
                    } else {
                        host.clone()
                    }
                } else {
                    c.title.trim().to_owned()
                };
                ClosedData {
                    id: c.id,
                    title,
                    host,
                    closed_ms: c.closed_at_ms,
                }
            })
            .collect();
        Self {
            sites,
            reading,
            closed,
            blocked,
        }
    }
}

/// A shortcut tile as drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SiteTile {
    /// What a click opens.
    pub url: String,
    /// The label under the tile.
    pub label: String,
    /// The letter of the fallback tile.
    pub letter: String,
    /// The fallback tile's color.
    pub color: [u8; 3],
    /// The site's own icon, when an open tab on the same site has reported one.
    pub favicon: Option<Favicon>,
    /// A sponsored tile: it is labelled "Sponsored" under the name.
    pub sponsored: bool,
}

/// A row of the shelf as drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkRow {
    /// The core's entry id for a closed tab, 0 for a bookmark.
    pub id: u64,
    /// What a click opens (empty for a closed tab: it is reopened by `id`).
    pub url: String,
    /// The row's title.
    pub title: String,
    /// The text at the right end: the host of a bookmark, "2 min ago" for a closed tab.
    pub meta: String,
    /// The letter of the fallback icon.
    pub letter: String,
    /// The fallback icon's color.
    pub color: [u8; 3],
    /// The site's own icon, when known.
    pub favicon: Option<Favicon>,
}

/// Everything the page shows for one window, before it is fitted to the window's size.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    /// The big clock.
    pub clock: String,
    /// The date line.
    pub date: String,
    /// The greeting.
    pub greeting: &'static str,
    /// Requests blocked since launch (0 hides the chip; always 0 in private windows).
    pub blocked: u64,
    /// The shortcut tiles.
    pub sites: Vec<SiteTile>,
    /// The reading list rows (empty: no column).
    pub reading: Vec<LinkRow>,
    /// The recently closed rows (empty: no column).
    pub closed: Vec<LinkRow>,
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

/// The page's content for a window of `kind` at time `now_ms` (`utc_offset_ms` is the local
/// zone's offset). Private and protected windows get no reading list, no closed tabs, no
/// blocked count and no sponsored tiles, whatever `data` and the switches in `prefs` say; in a
/// normal window a card switched off in `prefs` is left out entirely. The sponsored tiles are
/// the compiled-in list ([`sponsored::shipped`], empty today).
#[must_use]
pub fn view(
    kind: WindowKind,
    data: &NewTabData,
    tabs: &[TabView],
    now_ms: i64,
    utc_offset_ms: i64,
    prefs: &Prefs,
) -> View {
    view_with(
        kind,
        data,
        tabs,
        now_ms,
        utc_offset_ms,
        prefs,
        sponsored::shipped(),
    )
}

/// [`view`] with an explicit sponsored list. The sponsored tiles sit at the end of the shortcuts
/// row, only in a normal window, only with `newtab.show_shortcuts` and `newtab.show_sponsored`
/// on, never for a site the user already has as a shortcut, and only in the places left by the
/// user's own shortcuts (the row holds at most [`SITE_LIMIT`] tiles), so they are dropped before
/// any shortcut of the user.
#[must_use]
pub fn view_with(
    kind: WindowKind,
    data: &NewTabData,
    tabs: &[TabView],
    now_ms: i64,
    utc_offset_ms: i64,
    prefs: &Prefs,
    sponsored_list: &[Sponsored],
) -> View {
    let letter_of = |host: &str, title: &str| {
        let source = if host.is_empty() { title } else { host };
        (site_letter(source), color_of(host))
    };
    let mut sites: Vec<SiteTile> = data
        .sites
        .iter()
        .filter(|_| prefs.shortcuts)
        .map(|s| {
            let (letter, color) = letter_of(&s.host, &s.host);
            SiteTile {
                url: s.url.clone(),
                label: s.host.clone(),
                letter,
                color,
                favicon: favicon_of(&s.host, tabs),
                sponsored: false,
            }
        })
        .collect();
    if kind == WindowKind::Normal && prefs.shortcuts && prefs.sponsored {
        let own: Vec<&str> = data.sites.iter().map(|s| s.host.as_str()).collect();
        let room = SITE_LIMIT.saturating_sub(sites.len());
        for s in sponsored::without_hosts(sponsored_list, &own)
            .into_iter()
            .take(room)
        {
            let (letter, color) = letter_of(&s.host, &s.title);
            sites.push(SiteTile {
                url: s.url,
                label: s.title,
                letter,
                color,
                favicon: favicon_of(&s.host, tabs),
                sponsored: true,
            });
        }
    }
    let (reading, closed, blocked) = if kind == WindowKind::Normal {
        let reading = data
            .reading
            .iter()
            .filter(|_| prefs.reading)
            .map(|r| {
                let (letter, color) = letter_of(&r.host, &r.title);
                LinkRow {
                    id: 0,
                    url: r.url.clone(),
                    title: r.title.clone(),
                    meta: r.host.clone(),
                    letter,
                    color,
                    favicon: favicon_of(&r.host, tabs),
                }
            })
            .collect();
        let closed = data
            .closed
            .iter()
            .filter(|_| prefs.closed)
            .map(|c| {
                let (letter, color) = letter_of(&c.host, &c.title);
                LinkRow {
                    id: c.id,
                    url: String::new(),
                    title: c.title.clone(),
                    meta: ago_text(c.closed_ms, now_ms),
                    letter,
                    color,
                    favicon: favicon_of(&c.host, tabs),
                }
            })
            .collect();
        (
            reading,
            closed,
            if prefs.blocked { data.blocked } else { 0 },
        )
    } else {
        (Vec::new(), Vec::new(), 0)
    };
    View {
        clock: clock_text(now_ms, utc_offset_ms),
        date: date_text(now_ms, utc_offset_ms),
        greeting: greeting(hour_of(now_ms, utc_offset_ms)),
        blocked,
        sites,
        reading,
        closed,
    }
}

/// How the shelf is arranged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shelf {
    /// No shelf (nothing to show, or no room).
    Hidden,
    /// Reading list and recently closed side by side.
    Columns,
    /// Both stacked in one column (narrow window).
    Stacked,
    /// Only the reading list.
    ReadingOnly,
    /// Only the recently closed tabs.
    ClosedOnly,
}

/// Where everything of the page goes for one page area size, in logical pixels. Every
/// vertical position is from the top of the page area; the layout never lets content run
/// past the bottom or two blocks overlap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    /// Left margin.
    pub pad_x: f32,
    /// Right margin (wider while the Customize sheet is a side panel).
    pub pad_r: f32,
    /// Width between the margins.
    pub content_w: f32,
    /// Whether the date, clock and greeting show.
    pub show_clock: bool,
    /// The window is narrow: the chip uses its short text.
    pub compact: bool,
    /// Top of the date line and of the chip.
    pub top_y: f32,
    /// Whether the date line shows.
    pub show_date: bool,
    /// Font size of the clock.
    pub clock_size: f32,
    /// Top of the clock.
    pub clock_y: f32,
    /// Top of the greeting.
    pub greeting_y: f32,
    /// Top and height of the search bar and its width.
    pub search_y: f32,
    /// Height of the search bar.
    pub search_h: f32,
    /// Width of the search bar.
    pub search_w: f32,
    /// Top of the first tile row.
    pub tiles_y: f32,
    /// Tiles per row.
    pub tile_cols: usize,
    /// How many tiles show (the first ones); 0 hides the row.
    pub tiles: usize,
    /// How the shelf is arranged.
    pub shelf: Shelf,
    /// Top and height of the shelf.
    pub shelf_y: f32,
    /// Height of the shelf.
    pub shelf_h: f32,
    /// How many reading list rows show.
    pub reading_rows: usize,
    /// How many recently closed rows show.
    pub closed_rows: usize,
    /// Top of the Customize button row (its right edge is the content's right edge).
    pub foot_y: f32,
}

/// Height of the Customize button.
pub const FOOT_H: f32 = 28.0;
/// Room the button row takes at the bottom: the button and the gap above it.
const FOOT_ROOM: f32 = FOOT_H + 12.0;

/// Width of a tile cell and the gap between two.
pub const TILE_W: f32 = 64.0;
/// Gap between two tiles of a row.
pub const TILE_GAP: f32 = 18.0;
/// Height of a tile with its label, and the gap between two tile rows.
pub const TILE_H: f32 = 74.0;
/// Room under a tile for the small "Sponsored" label (it hangs into the gap between two rows).
pub const SPONSORED_LABEL_H: f32 = 12.0;
/// Gap between two tile rows.
pub const TILE_ROW_GAP: f32 = 16.0;
/// Height of one shelf row.
pub const SHELF_ROW: f32 = 34.0;
/// The shelf's own padding (top and bottom) plus one column header (title line and gap).
const SHELF_FIXED: f32 = 36.0 + 30.0;
/// A second header when the columns are stacked, and the gap between them.
const SHELF_STACK_EXTRA: f32 = 30.0 + 8.0;
/// Most rows of a shelf column.
const SHELF_MAX_ROWS: usize = 4;

/// The arrangement for a page area of `w` x `h` logical pixels with `sites` shortcut
/// tiles, `reading` reading list rows and `closed` recently closed rows available.
#[must_use]
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
pub fn layout(w: f32, h: f32, sites: usize, reading: usize, closed: usize) -> Layout {
    layout_with(w, h, sites, reading, closed, Show::default())
}

/// [`layout`] with the clock switched off, the chip's room and a free strip at the right
/// ([`Show`]). Without the clock the search bar moves up to where the date was (below the chip
/// when it shows).
#[must_use]
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
pub fn layout_with(
    w: f32,
    h: f32,
    sites: usize,
    reading: usize,
    closed: usize,
    show: Show,
) -> Layout {
    let pad_x: f32 = if w >= 760.0 {
        64.0
    } else if w >= 560.0 {
        40.0
    } else {
        24.0
    };
    let pad_r = pad_x.max(show.reserve_right.max(0.0));
    let content_w = (w - pad_x - pad_r).max(0.0);
    let tier = if h >= 560.0 {
        0
    } else if h >= 440.0 {
        1
    } else if h >= 340.0 {
        2
    } else {
        3
    };
    let pad_top = [56.0, 36.0, 24.0, 16.0][tier];
    let pad_bottom = [28.0, 22.0, 16.0, 12.0][tier];
    let show_date = h >= 400.0 && show.clock;
    let clock_size = [132.0_f32, 104.0, 76.0, 52.0][tier]
        .min(content_w / 2.8)
        .max(32.0);
    let search_gap = [34.0, 26.0, 18.0, 14.0][tier];
    let search_h = [54.0, 50.0, 46.0, 42.0][tier];
    let tiles_gap = [26.0, 22.0, 16.0, 12.0][tier];
    let shelf_gap = [24.0, 20.0, 14.0, 10.0][tier];

    let mut y = pad_top;
    let top_y = y;
    let (clock_y, greeting_y, search_y);
    if show.clock {
        if show_date {
            y += 22.0;
        }
        clock_y = y;
        y += clock_size * 0.95;
        greeting_y = y + 6.0;
        y = greeting_y + 24.0;
        search_y = y + search_gap;
    } else {
        // Nothing above the search bar but the chip, when it shows.
        clock_y = y;
        greeting_y = y;
        if show.chip {
            y += 38.0;
        }
        search_y = y + search_gap;
    }
    y = search_y + search_h;
    let limit = h - pad_bottom - FOOT_ROOM;

    // The shortcut tiles: one or two rows, as many as fit.
    let tile_cols = (((content_w + TILE_GAP) / (TILE_W + TILE_GAP)).floor() as usize).max(1);
    let rows_wanted = sites.div_ceil(tile_cols).min(2);
    let room = limit - y - tiles_gap;
    let label_h = if show.sponsored {
        SPONSORED_LABEL_H
    } else {
        0.0
    };
    let rows_fit = if sites == 0 || room < TILE_H + label_h {
        0
    } else {
        1 + ((room - TILE_H - label_h) / (TILE_H + TILE_ROW_GAP)).floor() as usize
    };
    let rows = rows_wanted.min(rows_fit);
    let tiles = sites.min(rows * tile_cols);
    let tiles_y = y + tiles_gap;
    if rows > 0 {
        y = tiles_y + rows as f32 * TILE_H + (rows - 1) as f32 * TILE_ROW_GAP + label_h;
    }

    // The shelf takes what is left at the bottom.
    let room = limit - y - shelf_gap;
    let reading = reading.min(SHELF_MAX_ROWS);
    let closed = closed.min(SHELF_MAX_ROWS);
    let rows_in = |room: f32, extra: f32| {
        let left = room - SHELF_FIXED - extra;
        if left < SHELF_ROW {
            0
        } else {
            (left / SHELF_ROW).floor() as usize
        }
    };
    let single = |len: usize, only: Shelf| {
        let rows = len.min(rows_in(room, 0.0));
        if rows == 0 {
            None
        } else {
            Some((only, rows, 0, SHELF_FIXED + rows as f32 * SHELF_ROW))
        }
    };
    // (arrangement, reading rows, closed rows, height)
    let chosen: Option<(Shelf, usize, usize, f32)> = if reading > 0 && closed > 0 {
        let columns = if content_w >= 560.0 {
            let rows = reading.max(closed).min(rows_in(room, 0.0));
            (rows > 0).then(|| {
                (
                    Shelf::Columns,
                    reading.min(rows),
                    closed.min(rows),
                    SHELF_FIXED + rows as f32 * SHELF_ROW,
                )
            })
        } else {
            None
        };
        columns
            .or_else(|| {
                let (mut r, mut c) = (reading, closed);
                let height = |r: usize, c: usize| {
                    SHELF_FIXED + SHELF_STACK_EXTRA + (r + c) as f32 * SHELF_ROW
                };
                while height(r, c) > room && (r > 1 || c > 1) {
                    if r >= c && r > 1 {
                        r -= 1;
                    } else {
                        c -= 1;
                    }
                }
                (height(r, c) <= room).then(|| (Shelf::Stacked, r, c, height(r, c)))
            })
            .or_else(|| single(reading, Shelf::ReadingOnly).map(|(s, r, _, h)| (s, r, 0, h)))
    } else if reading > 0 {
        single(reading, Shelf::ReadingOnly)
    } else if closed > 0 {
        single(closed, Shelf::ClosedOnly).map(|(s, c, _, h)| (s, 0, c, h))
    } else {
        None
    };
    let (shelf, reading_rows, closed_rows, shelf_h) = chosen.unwrap_or((Shelf::Hidden, 0, 0, 0.0));
    Layout {
        pad_x,
        pad_r,
        content_w,
        show_clock: show.clock,
        compact: w < 620.0,
        top_y,
        show_date,
        clock_size,
        clock_y,
        greeting_y,
        search_y,
        search_h,
        search_w: content_w.min(640.0),
        tiles_y,
        tile_cols,
        tiles,
        shelf,
        shelf_y: limit - shelf_h,
        shelf_h,
        reading_rows,
        closed_rows,
        foot_y: h - pad_bottom - FOOT_H,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(url: &str) -> TabView {
        TabView {
            id: 1,
            title: String::new(),
            url: url.to_owned(),
            loading: false,
            can_go_back: false,
            can_go_forward: false,
            favicon: None,
            zoom: 100,
            find: None,
            pinned: false,
            muted: false,
            fullscreen: false,
            bookmarked: false,
            protected: false,
            logins_available: false,
            login_offer: None,
            permission_prompt: None,
        }
    }

    fn data() -> NewTabData {
        NewTabData {
            sites: vec![
                SiteData {
                    url: "https://github.com/".into(),
                    host: "github.com".into(),
                },
                SiteData {
                    url: "https://example.org/".into(),
                    host: "example.org".into(),
                },
            ],
            reading: vec![ReadingData {
                title: "A read".into(),
                url: "https://blog.example/a".into(),
                host: "blog.example".into(),
            }],
            closed: vec![ClosedData {
                id: 7,
                title: "Closed one".into(),
                host: "news.example".into(),
                closed_ms: 1_000_000,
            }],
            blocked: 1284,
        }
    }

    #[test]
    fn the_page_shows_only_for_a_blank_active_tab_outside_full_screen() {
        assert!(page_shown(Some(&tab("")), false));
        assert!(page_shown(Some(&tab("  ")), false));
        assert!(!page_shown(Some(&tab("https://a.test/")), false));
        assert!(!page_shown(None, false));
        // A blank tab never shows the page while a page is in full screen.
        assert!(!page_shown(Some(&tab("")), true));
    }

    #[test]
    fn the_data_is_read_when_the_page_appears_changes_tab_or_a_tab_closes() {
        let hidden = Seen {
            shown: false,
            tab: Some(1),
            tabs: 2,
        };
        let shown = Seen {
            shown: true,
            tab: Some(2),
            tabs: 2,
        };
        assert!(needs_refresh(hidden, shown));
        assert!(!needs_refresh(shown, shown));
        // Another blank tab becomes active.
        assert!(needs_refresh(
            shown,
            Seen {
                tab: Some(3),
                ..shown
            }
        ));
        // A tab was closed while the page shows.
        assert!(needs_refresh(shown, Seen { tabs: 1, ..shown }));
        // A tab opened elsewhere changes nothing; a hidden page reads nothing.
        assert!(!needs_refresh(shown, Seen { tabs: 3, ..shown }));
        assert!(!needs_refresh(shown, hidden));
    }

    #[test]
    fn the_greeting_follows_the_local_hour() {
        let at = |h| greeting(h);
        assert_eq!(at(4), "Good night.");
        assert_eq!(at(5), "Good morning.");
        assert_eq!(at(11), "Good morning.");
        assert_eq!(at(12), "Good afternoon.");
        assert_eq!(at(17), "Good afternoon.");
        assert_eq!(at(18), "Good evening.");
        assert_eq!(at(22), "Good evening.");
        assert_eq!(at(23), "Good night.");
        assert_eq!(at(0), "Good night.");
    }

    #[test]
    fn the_clock_date_and_hour_use_the_local_zone() {
        // 2026-11-18 11:32 UTC is a Wednesday.
        let ms = 1_795_001_520_000;
        assert_eq!(clock_text(ms, 0), "11:32");
        assert_eq!(hour_of(ms, 0), 11);
        assert_eq!(date_text(ms, 0), "Wednesday, 18 November");
        // UTC+3: 14:32, still the 18th; UTC-12: 23:32 on the 17th.
        assert_eq!(clock_text(ms, 3 * HOUR_MS), "14:32");
        assert_eq!(hour_of(ms, 3 * HOUR_MS), 14);
        assert_eq!(clock_text(ms, -12 * HOUR_MS), "23:32");
        assert_eq!(date_text(ms, -12 * HOUR_MS), "Tuesday, 17 November");
        assert_eq!(greeting(hour_of(ms, -12 * HOUR_MS)), "Good night.");
        // Midnight.
        assert_eq!(clock_text(0, 0), "00:00");
        assert_eq!(date_text(0, 0), "Thursday, 1 January");
    }

    #[test]
    fn ago_and_counts_read_naturally() {
        let now = 10 * DAY_MS;
        assert_eq!(ago_text(now - 20_000, now), "Just now");
        assert_eq!(ago_text(now - 2 * MINUTE_MS, now), "2 min ago");
        assert_eq!(ago_text(now - 61 * MINUTE_MS, now), "1 hr ago");
        assert_eq!(ago_text(now - 3 * DAY_MS, now), "3 d ago");
        assert_eq!(ago_text(now + 5, now), "Just now");
        assert_eq!(count_text(7), "7");
        assert_eq!(count_text(1284), "1,284");
        assert_eq!(count_text(1_234_567), "1,234,567");
    }

    #[test]
    fn the_blocked_chip_says_what_it_counts_and_hides_at_zero() {
        assert_eq!(blocked_text(0, false), "");
        assert_eq!(blocked_text(0, true), "");
        assert_eq!(
            blocked_text(1284, false),
            "1,284 requests blocked since launch"
        );
        assert_eq!(blocked_text(1284, true), "1,284 blocked");
        assert!(!blocked_text(1284, false).contains("week"));
    }

    #[test]
    fn a_normal_window_shows_every_card() {
        let v = view(
            WindowKind::Normal,
            &data(),
            &[],
            1_100_000,
            0,
            &Prefs::default(),
        );
        assert_eq!(v.sites.len(), 2);
        assert_eq!(v.sites[0].label, "github.com");
        assert_eq!(v.sites[0].letter, "G");
        assert!(v.sites[0].favicon.is_none());
        assert_eq!(v.reading.len(), 1);
        assert_eq!(v.reading[0].meta, "blog.example");
        assert_eq!(v.reading[0].id, 0);
        assert_eq!(v.closed.len(), 1);
        assert_eq!(v.closed[0].id, 7);
        assert_eq!(v.closed[0].meta, "1 min ago");
        assert_eq!(v.blocked, 1284);
    }

    #[test]
    fn private_and_protected_windows_only_show_clock_greeting_search_and_shortcuts() {
        for kind in [WindowKind::Private, WindowKind::Protected] {
            let v = view(kind, &data(), &[], 1_100_000, 0, &Prefs::default());
            assert_eq!(v.sites.len(), 2, "{kind:?}");
            assert!(v.reading.is_empty(), "{kind:?}");
            assert!(v.closed.is_empty(), "{kind:?}");
            assert_eq!(v.blocked, 0, "{kind:?}");
            assert!(!v.clock.is_empty() && !v.greeting.is_empty());
            // So no shelf and no chip, however big the window.
            let l = layout(
                1400.0,
                900.0,
                v.sites.len(),
                v.reading.len(),
                v.closed.len(),
            );
            assert_eq!(l.shelf, Shelf::Hidden, "{kind:?}");
            assert!(!kind.full());
        }
        assert!(WindowKind::Normal.full());
        assert_eq!(WindowKind::of(true, true), WindowKind::Protected);
        assert_eq!(WindowKind::of(true, false), WindowKind::Private);
        assert_eq!(WindowKind::of(false, false), WindowKind::Normal);
    }

    #[test]
    fn empty_columns_are_hidden_and_the_other_takes_the_shelf() {
        let mut d = data();
        let l = |d: &NewTabData| {
            let v = view(WindowKind::Normal, d, &[], 0, 0, &Prefs::default());
            layout(
                1200.0,
                800.0,
                v.sites.len(),
                v.reading.len(),
                v.closed.len(),
            )
        };
        assert_eq!(l(&d).shelf, Shelf::Columns);
        d.closed.clear();
        let only = l(&d);
        assert_eq!(only.shelf, Shelf::ReadingOnly);
        assert!(only.reading_rows > 0 && only.closed_rows == 0);
        d.closed = data().closed;
        d.reading.clear();
        let only = l(&d);
        assert_eq!(only.shelf, Shelf::ClosedOnly);
        assert!(only.closed_rows > 0 && only.reading_rows == 0);
        d.closed.clear();
        assert_eq!(l(&d).shelf, Shelf::Hidden);
        // No shortcuts: no tile row.
        d.sites.clear();
        assert_eq!(l(&d).tiles, 0);
    }

    #[test]
    fn data_from_the_core_keeps_the_newest_bookmarks_and_the_asked_limits() {
        use app_core::{BookmarkId, BookmarkKind, Url};
        let url = |s: &str| Url::parse(s).unwrap();
        let top: Vec<HistoryEntry> = (0..10)
            .map(|i| HistoryEntry {
                url: url(&format!("https://www.site{i}.example/")),
                title: String::new(),
                visit_count: 10 - i,
                last_visit: 0,
            })
            .collect();
        let mark = |i: i64, title: &str, u: Option<&str>| Bookmark {
            id: BookmarkId(i),
            parent: None,
            kind: BookmarkKind::Bookmark,
            title: title.to_owned(),
            url: u.map(url),
            position: 0,
            created_at: 100 - i,
        };
        let bookmarks = vec![
            mark(1, "One", Some("https://one.example/p")),
            mark(2, "", Some("https://www.two.example/")),
            mark(3, "No address", None),
            mark(4, "Four", Some("https://four.example/")),
            mark(5, "Five", Some("https://five.example/")),
            mark(6, "Six", Some("https://six.example/")),
            mark(7, "Seven", Some("https://seven.example/")),
        ];
        let closed: Vec<ClosedTabInfo> = (0..6)
            .map(|i| ClosedTabInfo {
                id: i,
                url: url("https://c.example/x"),
                title: if i == 0 {
                    String::new()
                } else {
                    format!("T{i}")
                },
                closed_at_ms: 5,
            })
            .collect();
        let d = NewTabData::from_core(&top, &bookmarks, &closed, 3);
        assert_eq!(d.sites.len(), SITE_LIMIT);
        assert_eq!(d.sites[0].host, "site0.example");
        assert_eq!(d.sites[0].url, "https://www.site0.example/");
        let titles: Vec<&str> = d.reading.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, ["One", "two.example", "Four", "Five"]);
        assert_eq!(d.closed.len(), CLOSED_LIMIT);
        assert_eq!(d.closed[0].title, "c.example");
        assert_eq!(d.closed[1].title, "T1");
        assert_eq!(d.blocked, 3);
    }

    #[test]
    fn a_known_site_icon_comes_from_an_open_tab_on_the_same_host() {
        let icon = Favicon {
            width: 1,
            height: 1,
            rgba: vec![1, 2, 3, 4].into(),
        };
        let mut open = tab("https://www.github.com/rust");
        open.favicon = Some(icon.clone());
        let tabs = [tab(""), open];
        let v = view(WindowKind::Normal, &data(), &tabs, 0, 0, &Prefs::default());
        assert_eq!(v.sites[0].favicon, Some(icon));
        assert_eq!(v.sites[1].favicon, None);
    }

    /// Whether the page's blocks stay inside the page area and apart, for one size.
    fn assert_fits(w: f32, h: f32, sites: usize, reading: usize, closed: usize) {
        let l = layout(w, h, sites, reading, closed);
        let at = format!("{w}x{h} with {sites}/{reading}/{closed}");
        assert!(
            l.content_w >= 0.0 && l.pad_x * 2.0 + l.content_w <= w + 0.01,
            "{at}"
        );
        let greeting_bottom = l.greeting_y + 24.0;
        assert!(
            l.clock_y + l.clock_size * 0.95 <= l.greeting_y,
            "{at}: clock"
        );
        assert!(greeting_bottom <= l.search_y, "{at}: greeting");
        // The clock is about 2.7 em wide and stays inside the margins.
        assert!(
            l.clock_size * 2.8 <= l.content_w.max(32.0 * 2.8) + 0.01,
            "{at}: clock w"
        );
        let mut bottom = l.search_y + l.search_h;
        assert!(bottom <= h, "{at}: search");
        assert!(l.search_w <= l.content_w + 0.01, "{at}: search w");
        if l.tiles > 0 {
            assert!(l.tiles_y >= bottom, "{at}: tiles overlap the search bar");
            let rows = l.tiles.div_ceil(l.tile_cols);
            assert!(
                l.tile_cols as f32 * TILE_W + (l.tile_cols - 1) as f32 * TILE_GAP
                    <= l.content_w + 0.01,
                "{at}: tile row too wide"
            );
            bottom = l.tiles_y + rows as f32 * TILE_H + (rows - 1) as f32 * TILE_ROW_GAP;
            assert!(bottom <= h, "{at}: tiles");
        }
        if l.shelf != Shelf::Hidden {
            assert!(l.shelf_y >= bottom, "{at}: shelf overlaps");
            assert!(l.shelf_y + l.shelf_h <= h, "{at}: shelf runs out");
            assert!(l.reading_rows + l.closed_rows >= 1, "{at}");
            assert!(l.reading_rows <= reading.min(SHELF_MAX_ROWS), "{at}");
            assert!(l.closed_rows <= closed.min(SHELF_MAX_ROWS), "{at}");
        } else {
            assert_eq!(l.shelf_h, 0.0);
        }
        let last = if l.shelf == Shelf::Hidden {
            bottom
        } else {
            l.shelf_y + l.shelf_h
        };
        assert!(last + 12.0 <= l.foot_y + 0.01, "{at}: Customize button");
        assert!(l.foot_y + FOOT_H <= h, "{at}: Customize button inside");
    }

    #[test]
    fn nothing_overflows_or_overlaps_at_any_size_down_to_the_smallest_window() {
        // The smallest browser window is 480 x 360; the page area is 58 px shorter.
        let mut w = 480.0;
        while w <= 1800.0 {
            let mut h = 302.0;
            while h <= 1100.0 {
                for (s, r, c) in [
                    (8, 4, 4),
                    (8, 0, 0),
                    (0, 4, 0),
                    (3, 0, 4),
                    (1, 1, 1),
                    (0, 0, 0),
                ] {
                    assert_fits(w, h, s, r, c);
                }
                h += 17.0;
            }
            w += 23.0;
        }
        assert_fits(480.0, 302.0, 8, 4, 4);
        assert_fits(1100.0, 642.0, 8, 4, 4);
    }

    #[test]
    fn the_smallest_window_drops_the_shelf_and_shrinks_the_clock() {
        let small = layout(480.0, 302.0, 8, 4, 4);
        assert_eq!(small.shelf, Shelf::Hidden);
        assert!(small.compact);
        assert!(!small.show_date);
        assert!(small.clock_size <= 52.0);
        // Tiles wrap: five per row at this width, and only as many rows as fit.
        assert_eq!(small.tile_cols, 5);
        assert!(small.tiles >= 5 && small.tiles <= 8);
        let big = layout(1400.0, 900.0, 8, 4, 4);
        assert_eq!(big.shelf, Shelf::Columns);
        assert_eq!(big.clock_size, 132.0);
        assert!(big.show_date && !big.compact);
        assert_eq!(big.tiles, 8);
    }

    #[test]
    fn a_narrow_but_tall_window_stacks_the_shelf_columns() {
        let l = layout(520.0, 900.0, 4, 4, 4);
        assert_eq!(l.shelf, Shelf::Stacked);
        assert!(l.reading_rows >= 1 && l.closed_rows >= 1);
    }

    fn off(f: impl FnOnce(&mut Prefs)) -> Prefs {
        let mut p = Prefs::default();
        f(&mut p);
        p
    }

    #[test]
    fn a_card_switched_off_is_absent_from_a_normal_window() {
        let d = data();
        let at = |p: &Prefs| view(WindowKind::Normal, &d, &[], 1_100_000, 0, p);
        assert!(at(&off(|p| p.shortcuts = false)).sites.is_empty());
        assert!(at(&off(|p| p.reading = false)).reading.is_empty());
        assert!(!at(&off(|p| p.reading = false)).closed.is_empty());
        assert!(at(&off(|p| p.closed = false)).closed.is_empty());
        assert!(!at(&off(|p| p.closed = false)).reading.is_empty());
        assert_eq!(at(&off(|p| p.blocked = false)).blocked, 0);
        // The others stay.
        let v = at(&off(|p| p.shortcuts = false));
        assert_eq!((v.reading.len(), v.closed.len(), v.blocked), (1, 1, 1284));
        // All off: only the clock is left.
        let v = at(&off(|p| {
            p.shortcuts = false;
            p.reading = false;
            p.closed = false;
            p.blocked = false;
        }));
        assert!(v.sites.is_empty() && v.reading.is_empty() && v.closed.is_empty());
        assert_eq!(v.blocked, 0);
    }

    #[test]
    fn private_and_protected_rules_win_over_the_switches() {
        let d = data();
        let on = Prefs::default();
        for kind in [WindowKind::Private, WindowKind::Protected] {
            let v = view(kind, &d, &[], 1_100_000, 0, &on);
            assert!(v.reading.is_empty() && v.closed.is_empty() && v.blocked == 0);
            assert_eq!(v.sites.len(), 2);
            // A switch that is off removes the shortcuts there too.
            let v = view(kind, &d, &[], 1_100_000, 0, &off(|p| p.shortcuts = false));
            assert!(v.sites.is_empty());
        }
    }

    #[test]
    fn the_layout_reflows_without_the_cards_that_are_off() {
        let all = layout(1200.0, 800.0, 8, 4, 4);
        let no_tiles = layout(1200.0, 800.0, 0, 4, 4);
        assert_eq!(no_tiles.tiles, 0);
        assert!(
            no_tiles.shelf_h > 0.0 && no_tiles.shelf_y >= no_tiles.search_y + no_tiles.search_h
        );
        let no_shelf = layout(1200.0, 800.0, 8, 0, 0);
        assert_eq!(no_shelf.shelf, Shelf::Hidden);
        assert_eq!(no_shelf.tiles, all.tiles);
        let no_clock = layout_with(
            1200.0,
            800.0,
            8,
            4,
            4,
            Show {
                clock: false,
                ..Show::default()
            },
        );
        assert!(!no_clock.show_clock && !no_clock.show_date);
        assert!(no_clock.search_y < all.search_y);
        let chip = layout_with(
            1200.0,
            800.0,
            0,
            0,
            0,
            Show {
                clock: false,
                chip: true,
                reserve_right: 0.0,
                sponsored: false,
            },
        );
        assert!(chip.search_y >= chip.top_y + 38.0, "search clears the chip");
    }

    #[test]
    fn the_sheet_keeps_a_strip_free_and_nothing_overflows() {
        for (w, h) in [(760.0, 302.0), (900.0, 500.0), (1400.0, 900.0)] {
            let l = layout_with(
                w,
                h,
                8,
                4,
                4,
                Show {
                    reserve_right: SHEET_RESERVE,
                    ..Show::default()
                },
            );
            assert!(l.pad_x + l.content_w + l.pad_r <= w + 0.01, "{w}x{h}");
            assert!(l.pad_r >= SHEET_RESERVE, "{w}x{h}");
            assert!(l.search_y + l.search_h <= h, "{w}x{h}");
            assert!(l.search_w <= l.content_w + 0.01, "{w}x{h}");
        }
        let plain = layout(1400.0, 900.0, 8, 4, 4);
        assert_eq!(plain.pad_r, plain.pad_x);
    }

    fn exists_only(path: &'static str) -> impl Fn(&Path) -> bool {
        move |p| p == Path::new(path)
    }

    #[test]
    fn the_wallpaper_value_reads_auto_presets_paths_and_a_missing_file_as_auto() {
        let none = |_: &Path| false;
        assert_eq!(Wallpaper::parse("auto", &none), Wallpaper::Auto);
        assert_eq!(Wallpaper::parse("", &none), Wallpaper::Auto);
        assert_eq!(Wallpaper::parse("dusk", &none), Wallpaper::Dusk);
        assert_eq!(Wallpaper::parse("Daylight", &none), Wallpaper::Daylight);
        assert_eq!(Wallpaper::parse("deep-sea", &none), Wallpaper::DeepSea);
        assert_eq!(Wallpaper::parse("sunset", &none), Wallpaper::Sunset);
        assert_eq!(Wallpaper::parse("mist", &none), Wallpaper::Mist);
        assert_eq!(Wallpaper::parse("nonsense", &none), Wallpaper::Auto);
        let here = exists_only("/data/newtab-wallpaper.png");
        assert_eq!(
            Wallpaper::parse("/data/newtab-wallpaper.png", &here),
            Wallpaper::Image(PathBuf::from("/data/newtab-wallpaper.png"))
        );
        // The file is gone: auto. A relative path is never an image.
        assert_eq!(Wallpaper::parse("/data/other.png", &here), Wallpaper::Auto);
        assert_eq!(Wallpaper::parse("wall.png", &|_| true), Wallpaper::Auto);
        assert_eq!(Wallpaper::Sunset.setting(), "sunset");
        assert_eq!(
            Wallpaper::Image(PathBuf::from("/a/b.png")).setting(),
            "/a/b.png"
        );
    }

    #[test]
    fn the_wallpaper_picks_its_swatch_tone_and_dunes() {
        assert_eq!(Wallpaper::Auto.swatch(true), "dusk");
        assert_eq!(Wallpaper::Auto.swatch(false), "daylight");
        assert_eq!(Wallpaper::Mist.swatch(true), "mist");
        assert_eq!(
            Wallpaper::Image(PathBuf::from("/x.png")).swatch(true),
            "image"
        );
        assert!(Wallpaper::Auto.dark_tone(true) && !Wallpaper::Auto.dark_tone(false));
        assert!(Wallpaper::DeepSea.dark_tone(false) && Wallpaper::Sunset.dark_tone(false));
        assert!(!Wallpaper::Mist.dark_tone(true) && !Wallpaper::Daylight.dark_tone(true));
        assert!(Wallpaper::Auto.dark_dunes(true) && !Wallpaper::Auto.dark_dunes(false));
        assert!(Wallpaper::Dusk.dark_dunes(false) && !Wallpaper::Daylight.dark_dunes(true));
        assert!(Wallpaper::Dusk.gradient().is_none() && Wallpaper::Mist.gradient().is_some());
    }

    #[test]
    fn the_glass_level_maps_to_clear_the_default_look_and_frosted() {
        assert!((glass_alpha(0, true) - GLASS_CLEAR).abs() < 1e-6);
        assert!((glass_alpha(0, false) - GLASS_CLEAR).abs() < 1e-6);
        assert!((glass_alpha(GLASS_DEFAULT, true) - 0.36).abs() < 1e-6);
        assert!((glass_alpha(GLASS_DEFAULT, false) - 0.46).abs() < 1e-6);
        assert!((glass_alpha(100, true) - GLASS_FROSTED).abs() < 1e-6);
        assert!((glass_alpha(100, false) - GLASS_FROSTED).abs() < 1e-6);
        // Beyond the range is the end; the map only ever rises.
        assert!((glass_alpha(255, true) - GLASS_FROSTED).abs() < 1e-6);
        let mut last = 0.0;
        for level in 0..=100 {
            let a = glass_alpha(level, true);
            assert!(a >= last);
            last = a;
        }
        assert!((sheet_alpha(0) - 0.55).abs() < 1e-6);
        assert!((sheet_alpha(100) - 0.95).abs() < 1e-6);
    }

    #[test]
    fn the_preferences_read_from_setting_values() {
        let defaults = Prefs::from_values(&|_| String::new());
        assert_eq!(defaults, Prefs::default());
        let values = |k: &str| {
            match k {
                "appearance.mode" => "dark",
                "newtab.wallpaper" => "mist",
                "newtab.glass" => "80",
                "newtab.show_clock" => "off",
                "newtab.show_blocked" => "off",
                "newtab.show_sponsored" => "off",
                _ => "",
            }
            .to_owned()
        };
        let p = Prefs::from_values(&values);
        assert!(!p.sponsored);
        assert_eq!(p.mode_id(), "dark");
        assert_eq!(p.wallpaper, Wallpaper::Mist);
        assert_eq!(p.glass, 80);
        assert!(!p.clock && !p.blocked && p.shortcuts && p.reading && p.closed);
        // Unusable values fall back.
        let bad = |k: &str| {
            match k {
                "newtab.glass" => "300",
                "appearance.mode" => "sepia",
                "newtab.wallpaper" => "/no/such/file.png",
                _ => "",
            }
            .to_owned()
        };
        let p = Prefs::from_values(&bad);
        assert_eq!((p.glass, p.mode_id()), (GLASS_DEFAULT, "auto"));
        assert_eq!(p.wallpaper, Wallpaper::Auto);
    }

    #[test]
    fn a_chosen_image_is_limited_in_size_and_type() {
        assert!(wallpaper_size_ok(1));
        assert!(wallpaper_size_ok(WALLPAPER_MAX_BYTES));
        assert!(!wallpaper_size_ok(WALLPAPER_MAX_BYTES + 1));
        assert!(!wallpaper_size_ok(0));
        let name = |p: &str| wallpaper_file_name(Path::new(p));
        assert_eq!(
            name("/a/Photo.PNG").as_deref(),
            Some("newtab-wallpaper.png")
        );
        assert_eq!(name("/a/b.jpeg").as_deref(), Some("newtab-wallpaper.jpeg"));
        assert_eq!(name("/a/b.webp").as_deref(), Some("newtab-wallpaper.webp"));
        assert_eq!(name("/a/b.HEIC").as_deref(), Some("newtab-wallpaper.jpg"));
        assert_eq!(name("/a/b.gif"), None);
        assert_eq!(name("/a/noext"), None);
    }

    fn sponsored_list() -> Vec<Sponsored> {
        sponsored::parse(
            r#"[
                {"title": "Alpha", "url": "https://alpha.example/"},
                {"title": "Beta", "url": "https://beta.example/"},
                {"title": "Gamma", "url": "https://github.com/x"}
            ]"#,
        )
    }

    fn sponsored_view(kind: WindowKind, d: &NewTabData, p: &Prefs) -> View {
        view_with(kind, d, &[], 0, 0, p, &sponsored_list())
    }

    #[test]
    fn sponsored_tiles_sit_at_the_end_of_the_row_and_are_marked() {
        let v = sponsored_view(WindowKind::Normal, &data(), &Prefs::default());
        let flags: Vec<bool> = v.sites.iter().map(|t| t.sponsored).collect();
        // Two shortcuts of the user, then Alpha and Beta; Gamma is a site the user has.
        assert_eq!(flags, [false, false, true, true]);
        assert_eq!(v.sites[2].label, "Alpha");
        assert_eq!(v.sites[2].url, "https://alpha.example/");
        assert!(
            v.sites
                .iter()
                .filter(|t| !t.sponsored)
                .all(|t| t.label != "Gamma")
        );
    }

    #[test]
    fn sponsored_tiles_never_show_in_private_or_protected_windows() {
        for kind in [WindowKind::Private, WindowKind::Protected] {
            let v = sponsored_view(kind, &data(), &Prefs::default());
            assert_eq!(v.sites.len(), 2, "{kind:?}");
            assert!(v.sites.iter().all(|t| !t.sponsored), "{kind:?}");
        }
    }

    #[test]
    fn sponsored_tiles_follow_their_switch_and_the_shortcuts_switch() {
        let d = data();
        let v = sponsored_view(WindowKind::Normal, &d, &off(|p| p.sponsored = false));
        assert!(v.sites.iter().all(|t| !t.sponsored));
        assert_eq!(v.sites.len(), 2);
        let v = sponsored_view(WindowKind::Normal, &d, &off(|p| p.shortcuts = false));
        assert!(v.sites.is_empty());
        // Sponsored on, shortcuts off: not even the sponsored ones.
        let both = off(|p| {
            p.shortcuts = false;
            p.sponsored = true;
        });
        assert!(
            sponsored_view(WindowKind::Normal, &d, &both)
                .sites
                .is_empty()
        );
    }

    #[test]
    fn sponsored_tiles_are_dropped_before_any_shortcut_of_the_user() {
        let mut d = data();
        d.sites = (0..SITE_LIMIT)
            .map(|i| SiteData {
                url: format!("https://site{i}.example/"),
                host: format!("site{i}.example"),
            })
            .collect();
        let v = sponsored_view(WindowKind::Normal, &d, &Prefs::default());
        assert_eq!(v.sites.len(), SITE_LIMIT);
        assert!(v.sites.iter().all(|t| !t.sponsored), "no room left");
        d.sites.truncate(SITE_LIMIT - 1);
        let v = sponsored_view(WindowKind::Normal, &d, &Prefs::default());
        assert_eq!(v.sites.len(), SITE_LIMIT);
        assert_eq!(v.sites.iter().filter(|t| t.sponsored).count(), 1);
        assert!(!v.sites[SITE_LIMIT - 2].sponsored);
        // A page area too small for every tile drops from the end: the sponsored ones first.
        let l = layout(480.0, 380.0, v.sites.len(), 0, 0);
        assert!(l.tiles < v.sites.len());
        assert!(v.sites[..l.tiles].iter().all(|t| !t.sponsored));
    }

    #[test]
    fn the_shipped_list_adds_no_tile() {
        let d = data();
        let shipped = view(WindowKind::Normal, &d, &[], 0, 0, &Prefs::default());
        assert_eq!(shipped.sites.len(), d.sites.len());
        assert!(shipped.sites.iter().all(|t| !t.sponsored));
    }

    #[test]
    fn the_sponsored_label_row_is_part_of_the_layout() {
        let plain = layout_with(1200.0, 800.0, 4, 0, 0, Show::default());
        let with = layout_with(
            1200.0,
            800.0,
            4,
            0,
            0,
            Show {
                sponsored: true,
                ..Show::default()
            },
        );
        assert_eq!(plain.tiles_y, with.tiles_y);
        assert!(with.shelf_y <= plain.shelf_y);
        // Tiles still fit inside the page area at every size, label included.
        let mut h = 302.0;
        while h <= 900.0 {
            let l = layout_with(
                480.0,
                h,
                8,
                0,
                0,
                Show {
                    sponsored: true,
                    ..Show::default()
                },
            );
            if l.tiles > 0 {
                let rows = l.tiles.div_ceil(l.tile_cols);
                let bottom = l.tiles_y
                    + rows as f32 * TILE_H
                    + (rows - 1) as f32 * TILE_ROW_GAP
                    + SPONSORED_LABEL_H;
                assert!(bottom + 12.0 <= l.foot_y + 0.01, "h {h}");
            }
            h += 13.0;
        }
    }
}
