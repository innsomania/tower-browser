//! The history panel (⌘Y), the downloads panel (the right pill's download
//! button, ⌘⌥L), the two saved-login popovers (the save prompt and the
//! key button's list) and the menu of the right pill's dots button (the app's
//! actions and the import from other browsers): the logic behind them without
//! any window.
//!
//! All panels live in one overlay window per browser window (`PopWindow` in
//! `ui/shell.slint`, hosted by `chrome_native::pop_install`), one at a time.
//! This module holds what can be tested without a window:
//!
//! * the history list: day grouping ([`day_label`]), paging and search with
//!   stale answers dropped by sequence number ([`HistoryView`]);
//! * the downloads: status text ([`download_status`], [`format_size`]), which
//!   buttons a row has ([`row_actions`]), the combined progress ring on the
//!   right pill's download icon ([`ring_state`], [`ring_path`]), and the
//!   arguments of "Show in Finder" / "open" ([`reveal_args`], [`open_args`]);
//! * the saved logins: the save prompt's text ([`save_prompt_title`],
//!   [`PASSWORD_DOTS`]: the UI never receives a password), when the key
//!   button shows ([`key_button_visible`]) and the rows of its list
//!   ([`login_rows`]); the list is read on the worker
//!   ([`Request::Logins`] / [`Reply::Logins`]), never on the UI thread;
//! * the permission prompt ([`permission_title`], [`permission_lines`],
//!   [`remember_label`], [`remember_default`]): "<site> wants to" with one line
//!   per kind (camera, microphone, location, notifications), "Allow" and
//!   "Block", and a "remember" checkbox. It is the same overlay window as the
//!   other panels ([`PopMode::Permission`]); Esc or a click outside is "Block"
//!   this time only;
//! * the dots menu ([`ImportMenu`], [`menu_rows`], [`step_menu_selection`],
//!   [`import_status`]): a quick settings block ([`MENU_QUICK_HEIGHT`]: ad blocking,
//!   theme mode, zoom), then the rows in Chrome's order (new tab / window, history,
//!   downloads, bookmarks, privacy, find, print, settings, developer tools, quit)
//!   with their shortcuts and enable rules, separators, the keyboard selection,
//!   one "Import from <Browser>" row per browser found on this Mac plus "Import
//!   passwords from CSV file…", the result lines, the Full Disk Access hint for Safari
//!   ([`settings_args`]), and the disabled state in private and protected
//!   windows ([`MENU_PRIVATE_NOTE`]). The import runs on the worker
//!   ([`Request::Import`] / [`Reply::Import`]), never on the UI thread;
//! * the group list ([`GroupsPanel`], [`step_selection`], [`groups_title`]): a
//!   click on a site group's tile lists its tabs (✕ per row), a click on the
//!   "+N" tile lists the collapsed groups ([`PopMode::Groups`]); the rows
//!   come from the view model ([`crate::view_model::GroupListRow`]);
//! * the shield popover ([`ShieldView`], [`shield_view`], [`mode_action`],
//!   [`ModeAction`]): the shield icon in the right pill opens the blocked
//!   counts of the page and the browser, the most blocked domains and this
//!   site's privacy mode ([`PopMode::Shield`]). The data is read on the worker
//!   ([`Request::Shield`] / [`Reply::Shield`]) when it opens and again about
//!   every 500 ms while it is open, and a mode pick runs there too
//!   ([`Request::SetSiteMode`]: store, then reload the tab);
//! * the Launchpad (the new-tab button, ⌘T, ⌘K and the dots menu's "New tab", [`PopMode::Launchpad`]): an
//!   OPAQUE centered card over the dimmed current page (which stays loaded; nothing is navigated)
//!   with a search field and sections of icon tiles (most visited, bookmarks, open tabs,
//!   sponsored). It opens in every window, also without a tab, and a second press of the button,
//!   ⌘T or ⌘K closes it. Typed text shows the search results: open tabs, bookmarks, history, the
//!   search engine's suggestions and a first "go to / search the web" row in one list. The rows,
//!   their order, limits, debounce and stale-answer dropping are `suggest`'s ([`crate::suggest::Panel`]);
//!   [`search_action`](crate::suggest::search_action) decides what a row does (an open tab is
//!   switched to, everything else opens in a new tab). The search worker reads history and
//!   bookmarks and asks the engine's suggestions in normal, private and protected windows alike
//!   and writes nothing; the row's new tab goes through the same core rules as Enter in the
//!   address field (`open_tab` cleans the address for a protected window), so a protected window
//!   gains no new way out. The sections, privacy
//!   rules and tile actions are `launchpad`'s; its data is read on the worker
//!   ([`Request::Launchpad`] / [`Reply::Launchpad`]) and [`layout::launchpad_card`] is its geometry;
//! * the panel sizes ([`layout`]) the native host and the tests share;
//! * the worker ([`spawn_worker`]) that talks to app-core on the core thread,
//!   never on the UI thread. It polls the downloads about every 500 ms while
//!   one is live or a panel is open, and every 2 s otherwise (a cheap query
//!   that only notices a new download, so the ring can start by itself).
//!
//! Private and protected windows show no history and no downloads
//! ([`history_available`], [`downloads_available`]); their panels only show a
//! note ([`PRIVATE_HISTORY_NOTE`], [`PRIVATE_DOWNLOADS_NOTE`]).

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use app_core::{
    AppError, BrowserHandle, DownloadInfo, DownloadState, HistoryEntry, HistoryRange, ImportError,
    ImportReport, ImportSource, ImportWhat, LoginEntry, PermissionKind, PrivacyMode, ShieldInfo,
    WindowId,
};
use tokio::sync::mpsc;

use crate::settings_logic::MODE_CHOICES;
use crate::theme::ModeChoice;
use crate::view_model::{GroupListKind, group_name, short_domain};

/// Pages shown per history page ("Show more" loads the next ones).
pub const PAGE: usize = 100;
/// Downloads listed in the panel.
pub const DOWNLOAD_LIMIT: usize = 20;
/// Poll interval while a download is live or a panel is open.
pub const POLL: Duration = Duration::from_millis(500);
/// Poll interval otherwise (only notices a new download).
pub const IDLE_POLL: Duration = Duration::from_secs(2);

/// Shown in the history panel of a private or protected window.
pub const PRIVATE_HISTORY_NOTE: &str = "History is not saved in this window";
/// Shown in the downloads panel of a private or protected window.
pub const PRIVATE_DOWNLOADS_NOTE: &str = "Downloads are off in this window";

/// Which panel is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PopMode {
    /// The history (⌘Y).
    History,
    /// The downloads (the right pill's download button, ⌘⌥L).
    Downloads,
    /// "Save password for …?" after a login was submitted.
    SaveLogin,
    /// The saved logins of the site (the key button in the address field).
    Logins,
    /// The menu of the right pill's dots button (import from other browsers).
    Menu,
    /// "<site> wants to use your camera ..." after a page asked for a permission.
    Permission,
    /// The tabs of a site group (a click on its tile) or the groups the "+N"
    /// tile collapsed (a click on that tile), under the island.
    Groups,
    /// The shield in the right pill: blocked counts, top blocked domains and
    /// this site's privacy mode, under the shield.
    Shield,
    /// The Launchpad (the new-tab button, ⌘T, ⌘K): the whole page area is the overlay (a dimmed
    /// scrim that closes it when clicked), with an opaque centered card.
    Launchpad,
}

// ------------------------------------------------- right pill: hover menus

/// How long the pointer rests on a right-pill button before its menu opens.
pub const HOVER_OPEN_MS: i64 = 120;
/// How long a hover-opened menu stays after the pointer left its button and the menu.
pub const HOVER_CLOSE_MS: i64 = 300;

/// Where the pointer is, as the native host sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PopPointer {
    /// Over the open panel (its own native window).
    pub in_menu: bool,
    /// In the main window's top bar. A button hover counts only then: the main
    /// window may not hear that the pointer left it.
    pub in_band: bool,
}

impl Default for PopPointer {
    /// Without a native host the button hover is taken as it is.
    fn default() -> Self {
        Self {
            in_menu: false,
            in_band: true,
        }
    }
}

/// What is open, as the hover rules see it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PillSurface {
    /// Nothing (or a panel a pill menu may replace).
    Nothing,
    /// The downloads, dots menu or shield. `by_hover`: opened by hover and not
    /// clicked since; only such a menu closes by itself.
    Menu { mode: PopMode, by_hover: bool },
    /// Anything else (another panel, the address field): hover does nothing.
    Other,
}

/// What the host does after a [`PillHover::tick`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoverStep {
    /// Nothing changes.
    Stay,
    /// Open this pill menu, or switch to it.
    Open(PopMode),
    /// Close the hover-opened menu.
    Close,
}

/// Hover open / close timing of the right pill's menus. Pure: the host gives
/// the time in ms and does what [`PillHover::tick`] returns.
#[derive(Debug, Default)]
pub struct PillHover {
    /// The button under the pointer.
    over: Option<PopMode>,
    /// The pointer came onto `over` since the last tick.
    entered: bool,
    /// The button whose menu just closed under the pointer: no reopening until it leaves.
    blocked: Option<PopMode>,
    /// The menu about to open, and since when the pointer rests on its button.
    intent: Option<(PopMode, i64)>,
    /// Since when the pointer is away from a hover-opened menu and the buttons.
    away_since: Option<i64>,
}

impl PillHover {
    /// The pointer came onto the button of `mode`.
    pub fn enter(&mut self, mode: PopMode) {
        self.over = Some(mode);
        self.entered = true;
    }

    /// The pointer left the button of `mode`.
    pub fn leave(&mut self, mode: PopMode) {
        if self.over == Some(mode) {
            self.over = None;
        }
        if self.blocked == Some(mode) {
            self.blocked = None;
        }
    }

    /// The panel was closed (click, Esc, shortcut, action or hover).
    pub fn closed(&mut self) {
        self.blocked = self.over;
        self.entered = false;
        self.intent = None;
        self.away_since = None;
    }

    /// Whether a delay is running, so the host must tick again although no
    /// button hover changes.
    #[must_use]
    pub fn waiting(&self, surface: PillSurface) -> bool {
        self.intent.is_some() || matches!(surface, PillSurface::Menu { by_hover: true, .. })
    }

    /// Applies the rules at time `now` (ms).
    pub fn tick(&mut self, now: i64, pointer: PopPointer, surface: PillSurface) -> HoverStep {
        let button = self.over.filter(|_| pointer.in_band);
        let entered = std::mem::take(&mut self.entered);
        match surface {
            PillSurface::Other => {
                self.intent = None;
                self.away_since = None;
                HoverStep::Stay
            }
            PillSurface::Nothing => {
                self.away_since = None;
                let Some(mode) = button.filter(|m| self.blocked != Some(*m)) else {
                    self.intent = None;
                    return HoverStep::Stay;
                };
                let since = match self.intent {
                    Some((m, since)) if m == mode => since,
                    _ => now,
                };
                if now - since >= HOVER_OPEN_MS {
                    self.intent = None;
                    HoverStep::Open(mode)
                } else {
                    self.intent = Some((mode, since));
                    HoverStep::Stay
                }
            }
            PillSurface::Menu { mode, by_hover } => {
                self.intent = None;
                // Only a pointer that just arrived switches: a shortcut that opens
                // another menu is not undone by a pointer resting on a button.
                if let Some(other) = button.filter(|m| entered && *m != mode) {
                    self.away_since = None;
                    return HoverStep::Open(other);
                }
                if !by_hover || button.is_some() || pointer.in_menu {
                    self.away_since = None;
                    return HoverStep::Stay;
                }
                let since = *self.away_since.get_or_insert(now);
                if now - since >= HOVER_CLOSE_MS {
                    self.away_since = None;
                    HoverStep::Close
                } else {
                    HoverStep::Stay
                }
            }
        }
    }
}

/// The open group list: which list, and the row the keyboard selected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupsPanel {
    pub kind: GroupListKind,
    /// The selected row (↑ / ↓, Enter); kept inside the list by [`GroupsPanel::clamp`].
    pub selected: usize,
}

impl GroupsPanel {
    /// What a click on a tile (`requested`) leaves open, given the list open
    /// now: `None` (closed) for a second click on the same tile, else the
    /// requested list with nothing selected yet.
    #[must_use]
    pub fn toggled(current: Option<&GroupsPanel>, requested: GroupListKind) -> Option<GroupsPanel> {
        if current.is_some_and(|c| c.kind == requested) {
            None
        } else {
            Some(GroupsPanel {
                kind: requested,
                selected: 0,
            })
        }
    }

    /// Moves the selection by `delta` rows in a list of `len` rows (no wrap).
    pub fn step(&mut self, delta: i32, len: usize) {
        self.selected = step_selection(self.selected, delta, len);
    }

    /// Keeps the selection inside a list of `len` rows (after a ✕ removed one).
    pub fn clamp(&mut self, len: usize) {
        self.selected = self.selected.min(len.saturating_sub(1));
    }
}

/// The selection after moving `delta` rows from `selected` in a list of `len`
/// rows: stays inside the list (0 for an empty one).
#[must_use]
pub fn step_selection(selected: usize, delta: i32, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    let moved = i64::try_from(selected)
        .unwrap_or(i64::MAX)
        .saturating_add(i64::from(delta));
    usize::try_from(moved.max(0)).unwrap_or(0).min(len - 1)
}

/// The header of the group list: the site name, or "More sites" for the
/// "+N" list.
#[must_use]
pub fn groups_title(kind: &GroupListKind) -> String {
    match kind {
        GroupListKind::Tabs { site } => group_name(site),
        GroupListKind::Hidden => "More sites".to_owned(),
    }
}

/// Whether the group list should stay open after the tabs changed: it closes
/// when its list is empty (the group lost its last tab).
#[must_use]
pub fn groups_stay_open(rows: usize) -> bool {
    rows > 0
}

// ------------------------------------------------------------------ shield

/// How many blocked domains the shield popover lists.
pub const SHIELD_TOP_DOMAINS: usize = 5;
/// Shown when no request was blocked on the page.
pub const SHIELD_EMPTY: &str = "Nothing blocked on this page yet";
/// Why the mode picker is off on a page without a host.
pub const SHIELD_NO_HOST_NOTE: &str = "Not available for this page";
/// Why the mode picker is off in a protected window.
pub const SHIELD_PROTECTED_NOTE: &str = "Fixed in protected windows";
/// Said under the picker after a mode was picked (the page reloads).
pub const SHIELD_RELOAD_HINT: &str = "Page reloaded to apply the new mode";
/// Said under the picker while the page can still use its old mode.
pub const SHIELD_PICK_HINT: &str = "The page reloads to apply a new mode";

/// What a pick in the mode picker does to the stored per-site setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModeAction {
    /// Remove the site's override: the default mode applies again.
    Clear,
    /// Store this mode for the site.
    Set(PrivacyMode),
}

/// Why the mode picker is disabled for `info`, if it is: no host (new tab
/// page, `about:`, `file:`) or a protected window (its policy is fixed).
#[must_use]
pub fn picker_disabled_reason(info: &ShieldInfo) -> Option<&'static str> {
    if info.protected {
        Some(SHIELD_PROTECTED_NOTE)
    } else if info.host.is_none() {
        Some(SHIELD_NO_HOST_NOTE)
    } else {
        None
    }
}

/// What picking `picked` does for the site of `info`; `None` when nothing
/// should happen (the picker is disabled, or the site already has that mode).
///
/// Picking the default mode removes the site's override ([`ModeAction::Clear`])
/// unless only a parent domain's override applies: removing the site's own
/// (missing) override would change nothing, so the default is stored for the
/// site instead.
#[must_use]
pub fn mode_action(info: &ShieldInfo, picked: PrivacyMode) -> Option<ModeAction> {
    if picker_disabled_reason(info).is_some() {
        return None;
    }
    let redundant_override = info.site_override && picked == info.default_mode;
    if info.mode == Some(picked) && !redundant_override {
        return None;
    }
    if picked == info.default_mode && !info.inherited_override {
        Some(ModeAction::Clear)
    } else {
        Some(ModeAction::Set(picked))
    }
}

/// One listed blocked domain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShieldDomainRow {
    /// The request host.
    pub domain: String,
    /// How many requests were blocked, as text.
    pub count: String,
}

/// One segment of the mode picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShieldModeButton {
    /// "Strict", "Balanced" or "Off".
    pub label: &'static str,
    /// The site's current mode.
    pub selected: bool,
    /// Whether a click does anything.
    pub enabled: bool,
}

/// Everything the shield popover shows, ready for the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShieldView {
    /// The site (or "This page" without a host).
    pub title: String,
    /// "Blocked on this page: N".
    pub page_line: String,
    /// "Total blocked: N".
    pub total_line: String,
    /// The most blocked domains (at most [`SHIELD_TOP_DOMAINS`]).
    pub domains: Vec<ShieldDomainRow>,
    /// The empty-state line when `domains` is empty (and the data is here).
    pub empty_text: String,
    /// Strict, Balanced, Off.
    pub modes: [ShieldModeButton; 3],
    /// Why the picker is off, or the "reloads" hint, or empty.
    pub note: String,
}

/// A number with thousands separators ("12 345").
#[must_use]
pub fn count_text(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

/// The popover's content: `info` is `None` until the worker answered (zero
/// counts, picker off). `changed` says a mode was just picked.
#[must_use]
pub fn shield_view(info: Option<&ShieldInfo>, changed: bool) -> ShieldView {
    let labels = [
        ("Strict", PrivacyMode::Strict),
        ("Balanced", PrivacyMode::Balanced),
        ("Off", PrivacyMode::Off),
    ];
    let Some(info) = info else {
        return ShieldView {
            title: "Shield".to_owned(),
            page_line: "Blocked on this page: …".to_owned(),
            total_line: "Total blocked: …".to_owned(),
            domains: Vec::new(),
            empty_text: String::new(),
            modes: labels.map(|(label, _)| ShieldModeButton {
                label,
                selected: false,
                enabled: false,
            }),
            note: String::new(),
        };
    };
    let reason = picker_disabled_reason(info);
    let note = match reason {
        Some(reason) => reason,
        None if changed => SHIELD_RELOAD_HINT,
        None => SHIELD_PICK_HINT,
    };
    ShieldView {
        title: info
            .host
            .as_deref()
            .map_or_else(|| "This page".to_owned(), short_host),
        page_line: format!("Blocked on this page: {}", count_text(info.blocked_page)),
        total_line: format!("Total blocked: {}", count_text(info.blocked_total)),
        domains: info
            .top
            .iter()
            .take(SHIELD_TOP_DOMAINS)
            .map(|(domain, n)| ShieldDomainRow {
                domain: domain.clone(),
                count: count_text(*n),
            })
            .collect(),
        empty_text: SHIELD_EMPTY.to_owned(),
        modes: labels.map(|(label, mode)| ShieldModeButton {
            label,
            selected: info.mode == Some(mode),
            enabled: reason.is_none(),
        }),
        note: note.to_owned(),
    }
}

/// The host without a leading "www.".
fn short_host(host: &str) -> String {
    host.strip_prefix("www.").unwrap_or(host).to_owned()
}

/// Whether a window lists the history (not private, not protected).
#[must_use]
pub fn history_available(private: bool) -> bool {
    !private
}

/// Whether a window lists downloads (they are refused in private and protected windows).
#[must_use]
pub fn downloads_available(private: bool) -> bool {
    !private
}

// ----------------------------------------------------------- saved logins

/// The password in the save prompt: always the same dots, whatever the
/// length. The UI never receives the password.
pub const PASSWORD_DOTS: &str = "••••••••";

/// Shown for a saved login without a user name.
pub const NO_USERNAME_LABEL: &str = "No user name";

/// Shown in the key button's list when the site has no saved login any more.
pub const NO_LOGINS_NOTE: &str = "No saved passwords for this site";

/// Whether the key button shows in the address field: the page has a login
/// form and saved logins exist for the site (`logins_available`), and the
/// window is not protected. A private window shows it (filling is allowed
/// there); only saving is not.
#[must_use]
pub fn key_button_visible(logins_available: bool, protected: bool) -> bool {
    logins_available && !protected
}

/// The title of the save prompt for the login typed on `origin`: "Save
/// password for example.com?", or "Update password for example.com?" when the
/// user name is already saved with another password.
#[must_use]
pub fn save_prompt_title(origin: &str, update: bool) -> String {
    let domain = short_domain(origin);
    let site = if domain.is_empty() {
        "this site"
    } else {
        domain.as_str()
    };
    let verb = if update { "Update" } else { "Save" };
    format!("{verb} password for {site}?")
}

// ------------------------------------------------------- site permissions

/// The title of the permission prompt: "example.com wants to", with the short
/// domain of the requesting origin ("This site wants to" when it has none).
#[must_use]
pub fn permission_title(origin: &str) -> String {
    let domain = short_domain(origin);
    if domain.is_empty() {
        "This site wants to".to_owned()
    } else {
        format!("{domain} wants to")
    }
}

/// The line the prompt shows for one kind.
#[must_use]
pub fn permission_line(kind: PermissionKind) -> &'static str {
    match kind {
        PermissionKind::Camera => "Use your camera",
        PermissionKind::Microphone => "Use your microphone",
        PermissionKind::Location => "Know your location",
        PermissionKind::Notifications => "Show notifications",
        // A kind the shell does not know is never allowed by default text.
        _ => "Use a permission",
    }
}

/// The lines of the prompt in a fixed order (camera, microphone, location,
/// notifications), each kind once, whatever order they came in.
#[must_use]
pub fn permission_lines(kinds: &[PermissionKind]) -> Vec<&'static str> {
    let mut sorted: Vec<PermissionKind> = kinds.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    sorted.into_iter().map(permission_line).collect()
}

/// The label of the "remember" checkbox: a private window keeps the decision
/// only until it closes.
#[must_use]
pub fn remember_label(private: bool) -> &'static str {
    if private {
        "Remember until this window closes"
    } else {
        "Remember for this site"
    }
}

/// Whether the checkbox starts checked: in a normal window yes; a private
/// window starts unchecked (it keeps nothing unless the user asks).
#[must_use]
pub fn remember_default(private: bool) -> bool {
    !private
}

/// One row of the key button's list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginRow {
    /// Storage id; `fill_login` takes it.
    pub id: i64,
    /// What the row shows: the user name, or [`NO_USERNAME_LABEL`].
    pub label: String,
}

/// The rows for the saved logins of a site, in the order given.
#[must_use]
pub fn login_rows(entries: &[LoginEntry]) -> Vec<LoginRow> {
    entries
        .iter()
        .map(|e| LoginRow {
            id: e.id,
            label: if e.username.trim().is_empty() {
                NO_USERNAME_LABEL.to_owned()
            } else {
                e.username.clone()
            },
        })
        .collect()
}

// ---------------------------------------------------------------- layout

/// What a request for the settings panel does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsStep {
    /// No panel shows: open it in the asking window.
    Open,
    /// It shows in another window: move it to the asking one.
    Move,
    /// It shows in the asking window and stays (switching to the requested section, if any).
    Stay,
    /// Close it.
    Close,
}

/// The rule of the one settings panel: `shown_in` is the window it shows in, `from` the asking
/// window. With `toggle` (⌘,) asking again in the same window closes it; otherwise ("All
/// settings…", "Privacy settings…") it stays open. Another window always gets the panel.
#[must_use]
pub fn settings_step<W: PartialEq>(shown_in: Option<&W>, from: &W, toggle: bool) -> SettingsStep {
    match shown_in {
        None => SettingsStep::Open,
        Some(w) if w != from => SettingsStep::Move,
        Some(_) if toggle => SettingsStep::Close,
        Some(_) => SettingsStep::Stay,
    }
}

// ------------------------------------------------- pop panels: open and close

/// How long after the native show a panel's fade/scale-in is started, so that it starts
/// from 0 on a rendered frame.
pub const POP_IN_DELAY_MS: u64 = 50;

/// What the native host of a panel window does with the window's opacity (the glass under
/// the content does not fade with the content).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopFade {
    /// Invisible at once (just shown; [`PopFade::In`] follows).
    Clear,
    /// Fade to opaque over this time.
    In(std::time::Duration),
    /// Closing: no more input, the keyboard goes back, fade out over this time.
    Out(std::time::Duration),
}

/// What an opening panel has to do about its animation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopOpen {
    /// This panel is already open: nothing restarts.
    Keep,
    /// Opened again while it was closing: it fades back from where it is.
    Resume,
    /// Starts from 0: [`PopMotion::open_due`] with `ticket` after [`POP_IN_DELAY_MS`].
    /// `from_hidden` says that the window was not on screen.
    Replay { ticket: u64, from_hidden: bool },
}

/// The open/close animation state of the pop panel window. It only decides; the host keeps
/// the time and hands back the ticket, and a ticket that was overtaken does nothing.
#[derive(Debug, Default)]
pub struct PopMotion {
    /// The panel in the window, until the window is hidden.
    panel: Option<PopMode>,
    is_in: bool,
    closing: bool,
    ticket: u64,
}

impl PopMotion {
    /// The window's `pop-in` flag.
    #[must_use]
    pub fn is_in(&self) -> bool {
        self.is_in
    }

    /// The window's `pop-closing` flag.
    #[must_use]
    pub fn is_closing(&self) -> bool {
        self.closing
    }

    /// `mode` is being shown. Cancels a pending hide.
    pub fn open(&mut self, mode: PopMode) -> PopOpen {
        let before = self.panel.replace(mode);
        if before == Some(mode) {
            if !self.closing {
                return PopOpen::Keep;
            }
            self.ticket += 1;
            self.closing = false;
            self.is_in = true;
            return PopOpen::Resume;
        }
        self.ticket += 1;
        self.closing = false;
        self.is_in = false;
        PopOpen::Replay {
            ticket: self.ticket,
            from_hidden: before.is_none(),
        }
    }

    /// The delay after an open is over: true when the panel now animates in.
    pub fn open_due(&mut self, ticket: u64) -> bool {
        let due = ticket == self.ticket && self.panel.is_some() && !self.closing;
        if due {
            self.is_in = true;
        }
        due
    }

    /// Starts closing: the ticket for [`PopMotion::hide_due`], `None` when nothing is open.
    pub fn close(&mut self) -> Option<u64> {
        if self.panel.is_none() || self.closing {
            return None;
        }
        self.ticket += 1;
        self.closing = true;
        self.is_in = false;
        Some(self.ticket)
    }

    /// The close duration is over: true when the window is to be hidden now.
    pub fn hide_due(&mut self, ticket: u64) -> bool {
        let due = ticket == self.ticket && self.closing;
        if due {
            self.panel = None;
            self.closing = false;
        }
        due
    }
}

#[cfg(test)]
mod pop_motion_tests {
    use super::*;

    fn replay(step: PopOpen) -> u64 {
        match step {
            PopOpen::Replay { ticket, .. } => ticket,
            other => panic!("expected a replay, got {other:?}"),
        }
    }

    #[test]
    fn pop_open_sets_the_flag_after_the_delay() {
        let mut motion = PopMotion::default();
        let step = motion.open(PopMode::Menu);
        assert!(matches!(
            step,
            PopOpen::Replay {
                from_hidden: true,
                ..
            }
        ));
        assert!(!motion.is_in());
        assert!(motion.open_due(replay(step)));
        assert!(motion.is_in());
        assert_eq!(motion.open(PopMode::Menu), PopOpen::Keep);
        assert!(motion.is_in());
    }

    #[test]
    fn pop_switching_panels_replays_from_zero() {
        let mut motion = PopMotion::default();
        let first = replay(motion.open(PopMode::Menu));
        let step = motion.open(PopMode::Downloads);
        assert!(matches!(
            step,
            PopOpen::Replay {
                from_hidden: false,
                ..
            }
        ));
        assert!(!motion.open_due(first));
        assert!(!motion.is_in());
        assert!(motion.open_due(replay(step)));
    }

    #[test]
    fn pop_close_clears_the_flag_and_hides_after_the_close_duration() {
        let mut motion = PopMotion::default();
        assert_eq!(motion.close(), None);
        let open = replay(motion.open(PopMode::Shield));
        let hide = motion.close().expect("open");
        assert!(!motion.is_in());
        assert!(motion.is_closing());
        // The open delay ends after the close: nothing comes back.
        assert!(!motion.open_due(open));
        assert_eq!(motion.close(), None);
        assert!(motion.hide_due(hide));
        assert!(!motion.is_closing());
        assert!(!motion.hide_due(hide));
    }

    #[test]
    fn pop_reopen_during_close_cancels_the_hide() {
        let mut motion = PopMotion::default();
        motion.open(PopMode::Launchpad);
        let hide = motion.close().expect("open");
        assert_eq!(motion.open(PopMode::Launchpad), PopOpen::Resume);
        assert!(motion.is_in());
        assert!(!motion.is_closing());
        assert!(!motion.hide_due(hide));
        let hide = motion.close().expect("open");
        assert!(matches!(
            motion.open(PopMode::History),
            PopOpen::Replay {
                from_hidden: false,
                ..
            }
        ));
        assert!(!motion.hide_due(hide));
    }
}

/// Sizes of the overlay panels, in logical pixels from the main window's
/// top-left corner. The native host and the tests use the same numbers.
pub mod layout {
    use super::PopMode;

    /// Width of the settings panel docked on the right.
    pub const SETTINGS_WIDTH: f64 = 420.0;
    /// The narrowest the settings panel gets: its rows (text beside a control) still fit.
    pub const SETTINGS_MIN_WIDTH: f64 = 320.0;
    /// Page left visible beside the settings panel, as long as the panel keeps
    /// [`SETTINGS_MIN_WIDTH`].
    pub const SETTINGS_PAGE_MIN: f64 = 320.0;

    /// The settings panel: docked to the window's right edge, from under the top band to the
    /// window's bottom. [`SETTINGS_WIDTH`] wide, narrower on a narrow window so that
    /// [`SETTINGS_PAGE_MIN`] of the page stays visible, never under [`SETTINGS_MIN_WIDTH`] and
    /// never wider than the window.
    #[must_use]
    pub fn settings_frame(win_w: f64, win_h: f64) -> Frame {
        let width = (win_w - SETTINGS_PAGE_MIN)
            .clamp(SETTINGS_MIN_WIDTH, SETTINGS_WIDTH)
            .min(win_w.max(0.0));
        let top = crate::CHROME_HEIGHT;
        Frame {
            left: (win_w - width).max(0.0),
            top,
            width,
            height: (win_h - top).max(0.0),
        }
    }

    /// Width of the three right-pill menus (downloads, dots menu, shield): one
    /// standard place under the pill, so a menu never moves.
    pub const PILL_MENU_WIDTH: f64 = 320.0;
    /// Distance of the right-pill menus from the window's top edge.
    pub const PILL_MENU_TOP: f64 = 56.0;
    /// Distance of the right-pill menus from the window's right edge.
    pub const PILL_MENU_RIGHT: f64 = 14.0;
    /// Downloads panel header height.
    pub const DOWNLOADS_HEADER: f64 = 46.0;
    /// Height of one download row.
    pub const DOWNLOAD_ROW: f64 = 58.0;
    /// Rows shown before the list scrolls.
    pub const DOWNLOADS_VISIBLE: usize = 7;
    /// Height of the body when there is no download (the empty state).
    pub const DOWNLOADS_EMPTY: f64 = 130.0;
    /// Padding under the downloads list.
    pub const DOWNLOADS_PAD_BOTTOM: f64 = 8.0;
    /// Width of the two saved-login popovers.
    pub const LOGIN_WIDTH: f64 = 340.0;
    /// Distance of the saved-login popovers from the window's top edge.
    pub const LOGIN_TOP: f64 = 56.0;
    /// Height of the save prompt (title, user name, password, buttons).
    pub const SAVE_LOGIN_HEIGHT: f64 = 196.0;
    /// Height of the permission prompt without its lines (padding, title,
    /// remember row, buttons).
    pub const PERMISSION_BASE: f64 = 136.0;
    /// Height of one line of the permission prompt ("Use your camera").
    pub const PERMISSION_LINE: f64 = 22.0;
    /// Header of the key button's list.
    pub const LOGINS_HEADER: f64 = 46.0;
    /// Height of one login row.
    pub const LOGIN_ROW: f64 = 44.0;
    /// Rows shown before the list scrolls.
    pub const LOGINS_VISIBLE: usize = 6;
    /// Height of the list's body when it is empty.
    pub const LOGINS_EMPTY: f64 = 60.0;
    /// Padding under the list.
    pub const LOGINS_PAD_BOTTOM: f64 = 8.0;
    /// Header of the dots menu.
    pub const MENU_HEADER: f64 = 46.0;
    /// Height of one menu row (and of one unit of the status block).
    pub const MENU_ROW: f64 = 34.0;
    /// Height of one separator line between groups of menu rows.
    pub const MENU_SEPARATOR: f64 = 13.0;
    /// Padding under the menu.
    pub const MENU_PAD_BOTTOM: f64 = 10.0;
    /// Width of the group list.
    pub const GROUPS_WIDTH: f64 = 340.0;
    /// Distance of the group list from the window's top edge (under the island).
    pub const GROUPS_TOP: f64 = 56.0;
    /// Header of the group list.
    pub const GROUPS_HEADER: f64 = 46.0;
    /// Height of one row of the group list.
    pub const GROUPS_ROW: f64 = 44.0;
    /// Rows shown before the group list scrolls.
    pub const GROUPS_VISIBLE: usize = 8;
    /// Padding under the group list.
    pub const GROUPS_PAD_BOTTOM: f64 = 8.0;
    /// Header (the site) of the shield popover.
    pub const SHIELD_HEADER: f64 = 46.0;
    /// The two count lines.
    pub const SHIELD_STATS: f64 = 48.0;
    /// The "Most blocked" label.
    pub const SHIELD_SECTION: f64 = 28.0;
    /// One listed domain (the empty-state line is one row too).
    pub const SHIELD_DOMAIN_ROW: f64 = 26.0;
    /// The mode label and its three segments.
    pub const SHIELD_MODES: f64 = 68.0;
    /// The hint line under the picker.
    pub const SHIELD_NOTE: f64 = 26.0;
    /// The "Privacy settings…" row.
    pub const SHIELD_LINK: f64 = 40.0;
    /// Padding under the shield popover.
    pub const SHIELD_PAD_BOTTOM: f64 = 8.0;
    /// Widest the Launchpad's card gets (mirrored by `launchpad-card` in `ui/shell.slint`).
    pub const LAUNCHPAD_WIDTH: f64 = 600.0;
    /// The Launchpad card's top edge, as a share of the page area's height.
    pub const LAUNCHPAD_TOP_FRACTION: f64 = 0.10;
    /// See [`LAUNCHPAD_TOP_FRACTION`]: at least this far from the area's top.
    pub const LAUNCHPAD_TOP_MIN: f64 = 24.0;
    /// The card's header (search field and the dots button).
    pub const LAUNCHPAD_HEADER: f64 = 60.0;
    /// A section's title line.
    pub const LAUNCHPAD_SECTION_TITLE: f64 = 36.0;
    /// One row of tiles (icon, name, and the sponsored label).
    pub const LAUNCHPAD_TILE_ROW: f64 = 104.0;
    /// Space under a section.
    pub const LAUNCHPAD_SECTION_GAP: f64 = 8.0;
    /// One typed-result row.
    pub const LAUNCHPAD_RESULT_ROW: f64 = 48.0;
    /// The hint line shown while the typed text has no result.
    pub const LAUNCHPAD_HINT_ROW: f64 = 44.0;
    /// Padding under the card's body.
    pub const LAUNCHPAD_PAD_BOTTOM: f64 = 16.0;
    /// History panel's widest width.
    pub const HISTORY_MAX_WIDTH: f64 = 640.0;
    /// Distance of the history panel from the window's top edge.
    pub const HISTORY_TOP: f64 = 70.0;
    /// Room kept free below the history panel and at the window's sides.
    pub const MARGIN: f64 = 20.0;
    /// History panel's smallest and largest height.
    pub const HISTORY_MIN_HEIGHT: f64 = 240.0;
    /// See [`HISTORY_MIN_HEIGHT`].
    pub const HISTORY_MAX_HEIGHT: f64 = 640.0;

    /// A rectangle from the window's top-left corner.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub struct Frame {
        /// Distance from the window's left edge.
        pub left: f64,
        /// Distance from the window's top edge.
        pub top: f64,
        /// Width.
        pub width: f64,
        /// Height.
        pub height: f64,
    }

    /// The frame of a right-pill menu `height` tall: right-aligned under the pill,
    /// kept inside a narrow window.
    fn pill_menu(win_w: f64, height: f64) -> Frame {
        let width = PILL_MENU_WIDTH.min((win_w - 2.0 * MARGIN).max(0.0));
        Frame {
            left: (win_w - PILL_MENU_RIGHT - width).max(0.0),
            top: PILL_MENU_TOP,
            width,
            height,
        }
    }

    /// Where the panel `mode` goes in a window `win_w` x `win_h` wide, with
    /// `rows` downloads or logins listed (ignored for the history and the
    /// save prompt; for the dots menu it is the content height in px, see
    /// [`super::ImportMenu::host_height`]). The two login popovers hang under the middle of the top
    /// bar, where the address field opens.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn frame(mode: PopMode, rows: usize, win_w: f64, win_h: f64) -> Frame {
        match mode {
            PopMode::Downloads => {
                let body = if rows == 0 {
                    DOWNLOADS_EMPTY
                } else {
                    rows.min(DOWNLOADS_VISIBLE) as f64 * DOWNLOAD_ROW
                };
                pill_menu(win_w, DOWNLOADS_HEADER + body + DOWNLOADS_PAD_BOTTOM)
            }
            PopMode::Menu => {
                // `rows` is the content height in px. Never taller than the window leaves
                // room for (the rows scroll then), but at least one row.
                let room =
                    (win_h - PILL_MENU_TOP - MARGIN).max(MENU_HEADER + MENU_ROW + MENU_PAD_BOTTOM);
                pill_menu(
                    win_w,
                    (MENU_HEADER + rows as f64 + MENU_PAD_BOTTOM).min(room),
                )
            }
            PopMode::Shield => {
                let domains = rows.clamp(1, super::SHIELD_TOP_DOMAINS) as f64;
                pill_menu(
                    win_w,
                    SHIELD_HEADER
                        + SHIELD_STATS
                        + SHIELD_SECTION
                        + domains * SHIELD_DOMAIN_ROW
                        + SHIELD_MODES
                        + SHIELD_NOTE
                        + SHIELD_LINK
                        + SHIELD_PAD_BOTTOM,
                )
            }
            PopMode::Groups => {
                let width = GROUPS_WIDTH.min((win_w - 2.0 * MARGIN).max(0.0));
                // Never taller than the window leaves room for (small windows scroll sooner).
                let room = (win_h - GROUPS_TOP - MARGIN - GROUPS_HEADER - GROUPS_PAD_BOTTOM)
                    .max(GROUPS_ROW);
                let body = (rows.clamp(1, GROUPS_VISIBLE) as f64 * GROUPS_ROW).min(room);
                Frame {
                    left: ((win_w - width) / 2.0).max(0.0),
                    top: GROUPS_TOP,
                    width,
                    height: GROUPS_HEADER + body + GROUPS_PAD_BOTTOM,
                }
            }
            // The overlay covers the page area (everything below the band), so the dimmed
            // scrim and the click outside the card work; the card is placed inside it
            // ([`launchpad_card`]).
            PopMode::Launchpad => Frame {
                left: 0.0,
                top: crate::CHROME_HEIGHT,
                width: win_w.max(0.0),
                height: (win_h - crate::CHROME_HEIGHT).max(0.0),
            },
            PopMode::Permission => Frame {
                left: ((win_w - LOGIN_WIDTH.min((win_w - 2.0 * MARGIN).max(0.0))) / 2.0).max(0.0),
                top: LOGIN_TOP,
                width: LOGIN_WIDTH.min((win_w - 2.0 * MARGIN).max(0.0)),
                height: PERMISSION_BASE + rows as f64 * PERMISSION_LINE,
            },
            PopMode::SaveLogin | PopMode::Logins => {
                let width = LOGIN_WIDTH.min((win_w - 2.0 * MARGIN).max(0.0));
                let height = if mode == PopMode::SaveLogin {
                    SAVE_LOGIN_HEIGHT
                } else {
                    let body = if rows == 0 {
                        LOGINS_EMPTY
                    } else {
                        rows.min(LOGINS_VISIBLE) as f64 * LOGIN_ROW
                    };
                    LOGINS_HEADER + body + LOGINS_PAD_BOTTOM
                };
                Frame {
                    left: ((win_w - width) / 2.0).max(0.0),
                    top: LOGIN_TOP,
                    width,
                    height,
                }
            }
            PopMode::History => {
                let width = HISTORY_MAX_WIDTH.min((win_w - 2.0 * MARGIN).max(0.0));
                let room = win_h - HISTORY_TOP - MARGIN;
                Frame {
                    left: ((win_w - width) / 2.0).max(0.0),
                    top: HISTORY_TOP,
                    width,
                    height: room.clamp(HISTORY_MIN_HEIGHT, HISTORY_MAX_HEIGHT),
                }
            }
        }
    }

    /// The Launchpad card inside the overlay (the page area, `page_w` x `page_h`) for a body
    /// of `content_h` px (the sections, or the typed results; see `crate::launchpad`):
    /// centered, at most [`LAUNCHPAD_WIDTH`] wide with [`MARGIN`] kept free at the sides, its
    /// top edge in the upper part of the area, never taller than the area leaves room for
    /// (the body scrolls then). `ui/shell.slint` (`launchpad-card`) uses the same formula.
    #[must_use]
    pub fn launchpad_card(page_w: f64, page_h: f64, content_h: f64) -> Frame {
        let width = LAUNCHPAD_WIDTH.min((page_w - 2.0 * MARGIN).max(0.0));
        let top = (page_h * LAUNCHPAD_TOP_FRACTION).max(LAUNCHPAD_TOP_MIN);
        let wanted = LAUNCHPAD_HEADER + content_h.max(0.0) + LAUNCHPAD_PAD_BOTTOM;
        let room = (page_h - top - MARGIN)
            .max(LAUNCHPAD_HEADER + LAUNCHPAD_SECTION_TITLE + LAUNCHPAD_PAD_BOTTOM);
        Frame {
            left: ((page_w - width) / 2.0).max(0.0),
            top,
            width,
            height: wanted.min(room),
        }
    }
}

// ---------------------------------------------------------------- history

const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 24 * HOUR_MS;

/// Days since 1970-01-01 for a Unix-millisecond time shifted to local time.
pub(crate) fn local_day(ms: i64, utc_offset_ms: i64) -> i64 {
    ms.saturating_add(utc_offset_ms).div_euclid(DAY_MS)
}

/// Year, month (1-12) and day of month of a day count since 1970-01-01.
pub(crate) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    // Howard Hinnant's algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let month = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// The group title of a visit: "Today", "Yesterday", else the date ("Mon, 5 Jan",
/// with the year when it is not this year's). `utc_offset_ms` is the local
/// time zone's offset.
#[must_use]
pub fn day_label(visit_ms: i64, now_ms: i64, utc_offset_ms: i64) -> String {
    const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let day = local_day(visit_ms, utc_offset_ms);
    let today = local_day(now_ms, utc_offset_ms);
    if day == today {
        return "Today".to_owned();
    }
    if day == today - 1 {
        return "Yesterday".to_owned();
    }
    let (year, month, of_month) = civil_from_days(day);
    // 1970-01-01 was a Thursday.
    let weekday = WEEKDAYS[usize::try_from((day + 4).rem_euclid(7)).unwrap_or(0)];
    let month_name = MONTHS[usize::try_from(month - 1).unwrap_or(0).min(11)];
    let this_year = civil_from_days(today).0;
    if year == this_year {
        format!("{weekday}, {of_month} {month_name}")
    } else {
        format!("{weekday}, {of_month} {month_name} {year}")
    }
}

/// "14:05": the local time of day of a visit.
#[must_use]
pub fn time_label(visit_ms: i64, utc_offset_ms: i64) -> String {
    let minutes = visit_ms.saturating_add(utc_offset_ms).rem_euclid(DAY_MS) / 60_000;
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// What one list line of the history panel is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    /// A day heading.
    Day,
    /// One visited page.
    Page,
    /// The "Show more" line.
    More,
}

/// One line of the history list as the panel shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryItem {
    /// What the line is.
    pub kind: ItemKind,
    /// The day heading, or the page title (the address when it has none).
    pub title: String,
    /// The page's domain (pages only).
    pub domain: String,
    /// Local time of the latest visit (pages only).
    pub time: String,
    /// The page address (pages only); what a click opens and ✕ deletes.
    pub url: String,
}

/// The history list's state: what is loaded, the search text and the
/// sequence number that makes stale answers harmless.
#[derive(Debug, Default)]
pub struct HistoryView {
    seq: u64,
    query: String,
    entries: Vec<HistoryEntry>,
    more: bool,
    /// Whether the first answer for the current query has arrived.
    loaded: bool,
}

/// What the history list asks the worker for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryAsk {
    /// Sequence number; the answer carries it back.
    pub seq: u64,
    /// Search text (empty: the plain list).
    pub query: String,
    /// At most this many pages.
    pub limit: usize,
    /// Skip this many (plain list only).
    pub offset: usize,
}

impl HistoryView {
    /// An empty list; `seq_base` keeps sequence numbers apart between windows.
    #[must_use]
    pub fn new(seq_base: u64) -> Self {
        Self {
            seq: seq_base,
            ..Self::default()
        }
    }

    fn ask(&mut self, limit: usize, offset: usize) -> HistoryAsk {
        self.seq += 1;
        HistoryAsk {
            seq: self.seq,
            query: self.query.clone(),
            limit,
            offset,
        }
    }

    /// The panel opens: forget the old list and the search text, ask for the first page.
    pub fn open(&mut self) -> HistoryAsk {
        self.query.clear();
        self.restart()
    }

    /// Asks for the first page of the current query again (after a clear).
    pub fn restart(&mut self) -> HistoryAsk {
        self.entries.clear();
        self.more = false;
        self.loaded = false;
        self.ask(PAGE, 0)
    }

    /// The search text changed. The list stays until the answer arrives.
    pub fn set_query(&mut self, text: &str) -> HistoryAsk {
        text.clone_into(&mut self.query);
        self.loaded = false;
        self.ask(PAGE, 0)
    }

    /// "Show more": the next page of the plain list, or (a search has no
    /// offset) a longer search. `None` when there is nothing more.
    pub fn show_more(&mut self) -> Option<HistoryAsk> {
        if !self.more {
            return None;
        }
        let have = self.entries.len();
        Some(if self.query.trim().is_empty() {
            self.ask(PAGE, have)
        } else {
            self.ask(have + PAGE, 0)
        })
    }

    /// An answer from the worker. Answers to anything but the latest request
    /// are dropped (returns false); otherwise the list is replaced (offset 0)
    /// or extended, and true is returned.
    pub fn on_reply(
        &mut self,
        seq: u64,
        limit: usize,
        offset: usize,
        entries: Vec<HistoryEntry>,
    ) -> bool {
        if seq != self.seq {
            return false;
        }
        // A full page means there may be more (the plain list asks `limit`
        // pages after `offset`; a search asks `limit` pages from the start).
        self.more = limit > 0 && entries.len() >= limit;
        if offset == 0 {
            self.entries = entries;
        } else {
            self.entries.extend(entries);
        }
        self.loaded = true;
        true
    }

    /// Forgets `url` locally (after ✕ asked the worker to delete it).
    pub fn remove_url(&mut self, url: &str) {
        self.entries.retain(|e| e.url.as_str() != url);
    }

    /// Whether the first answer for the current query is in.
    #[must_use]
    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    /// The current search text.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// Whether the list has no page.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The list lines: day headings, pages newest first, and "Show more" when
    /// there are more pages. `utc_offset_ms` is the local time zone's offset.
    #[must_use]
    pub fn items(&self, now_ms: i64, utc_offset_ms: i64) -> Vec<HistoryItem> {
        let mut sorted: Vec<&HistoryEntry> = self.entries.iter().collect();
        // A search answers by relevance; the list always reads newest first.
        sorted.sort_by_key(|e| std::cmp::Reverse(e.last_visit));
        let mut out = Vec::with_capacity(sorted.len() + 8);
        let mut last_day = None;
        for entry in sorted {
            let day = local_day(entry.last_visit, utc_offset_ms);
            if last_day != Some(day) {
                last_day = Some(day);
                out.push(HistoryItem {
                    kind: ItemKind::Day,
                    title: day_label(entry.last_visit, now_ms, utc_offset_ms),
                    domain: String::new(),
                    time: String::new(),
                    url: String::new(),
                });
            }
            let url = entry.url.to_string();
            let domain = short_domain(&url);
            let title = if entry.title.trim().is_empty() {
                if domain.is_empty() {
                    url.clone()
                } else {
                    domain.clone()
                }
            } else {
                entry.title.clone()
            };
            out.push(HistoryItem {
                kind: ItemKind::Page,
                title,
                domain,
                time: time_label(entry.last_visit, utc_offset_ms),
                url,
            });
        }
        if self.more {
            out.push(HistoryItem {
                kind: ItemKind::More,
                title: "Show more".to_owned(),
                domain: String::new(),
                time: String::new(),
                url: String::new(),
            });
        }
        out
    }
}

// -------------------------------------------------------------- downloads

/// "3.2 MB": a size with decimal units (as Finder shows them), one decimal
/// below 100 and none above, a trailing ".0" dropped.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1000.0;
    let mut unit = 0;
    while value >= 999.95 && unit + 1 < UNITS.len() {
        value /= 1000.0;
        unit += 1;
    }
    let number = if value >= 99.95 {
        format!("{value:.0}")
    } else {
        let text = format!("{value:.1}");
        text.strip_suffix(".0").map_or(text.clone(), str::to_owned)
    };
    format!("{number} {}", UNITS[unit])
}

/// The status line of a download row.
#[must_use]
pub fn download_status(info: &DownloadInfo) -> String {
    match info.state {
        DownloadState::Completed => format_size(info.total.unwrap_or(info.received)),
        DownloadState::Paused => "Paused".to_owned(),
        DownloadState::Interrupted => "Interrupted".to_owned(),
        DownloadState::Cancelled => "Cancelled".to_owned(),
        DownloadState::Failed => match info.error.as_deref().map(str::trim) {
            Some(error) if !error.is_empty() => format!("Failed: {error}"),
            _ => "Failed".to_owned(),
        },
        DownloadState::InProgress => match info.total {
            Some(total) if total > 0 => format!(
                "{} of {}",
                format_size(info.received.min(total)),
                format_size(total)
            ),
            _ => format_size(info.received),
        },
    }
}

/// The share of one download received, when its size is known.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn progress_fraction(info: &DownloadInfo) -> Option<f64> {
    match info.state {
        DownloadState::Completed => Some(1.0),
        _ => info
            .total
            .filter(|t| *t > 0)
            .map(|t| (info.received as f64 / t as f64).clamp(0.0, 1.0)),
    }
}

/// Whether a row is transferring or paused in this session (what the ring
/// shows and what the fast poll waits for).
fn is_live(info: &DownloadInfo) -> bool {
    info.live
        && matches!(
            info.state,
            DownloadState::InProgress | DownloadState::Paused
        )
}

/// Whether any download is live.
#[must_use]
pub fn any_live(downloads: &[DownloadInfo]) -> bool {
    downloads.iter().any(is_live)
}

/// What the ring on the right pill's download icon shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ring {
    /// No download is live: no ring.
    Hidden,
    /// The combined progress of the live downloads (0..=1).
    Known(f64),
    /// A live download has no known size: a turning ring.
    Unknown,
}

/// The ring for a list of downloads: the live ones' received bytes over their
/// total bytes, or [`Ring::Unknown`] when one of them has no known total.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn ring_state(downloads: &[DownloadInfo]) -> Ring {
    let live: Vec<&DownloadInfo> = downloads.iter().filter(|d| is_live(d)).collect();
    if live.is_empty() {
        return Ring::Hidden;
    }
    if live.iter().any(|d| d.total.is_none_or(|t| t == 0)) {
        return Ring::Unknown;
    }
    let total: u64 = live.iter().filter_map(|d| d.total).sum();
    let received: u64 = live
        .iter()
        .map(|d| d.received.min(d.total.unwrap_or(0)))
        .sum();
    Ring::Known((received as f64 / total as f64).clamp(0.0, 1.0))
}

/// The SVG path of the ring's arc in a 26 x 26 box (radius 12, starting at
/// the top, clockwise) for `fraction` of a full turn. At least a small arc
/// shows so a started download is visible; a full turn is two half circles.
#[must_use]
pub fn ring_path(fraction: f64) -> String {
    let fraction = if fraction.is_nan() {
        0.0
    } else {
        fraction.clamp(0.03, 1.0)
    };
    if fraction >= 0.999 {
        return "M 13 1 A 12 12 0 1 1 13 25 A 12 12 0 1 1 13 1".to_owned();
    }
    let angle = fraction * std::f64::consts::TAU;
    let (x, y) = (13.0 + 12.0 * angle.sin(), 13.0 - 12.0 * angle.cos());
    let large = i32::from(angle > std::f64::consts::PI);
    format!("M 13 1 A 12 12 0 {large} 1 {x:.3} {y:.3}")
}

/// Which buttons a download row has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RowActions {
    /// Pause (live and transferring).
    pub pause: bool,
    /// Resume (paused, or interrupted by an earlier session).
    pub resume: bool,
    /// Cancel (live).
    pub cancel: bool,
    /// "Show in Finder" (saved completely, with a path).
    pub reveal: bool,
    /// A click on the row opens the file (saved completely, with a path).
    pub open: bool,
}

/// The buttons of a row.
#[must_use]
pub fn row_actions(info: &DownloadInfo) -> RowActions {
    let saved = info.state == DownloadState::Completed && info.path.is_some();
    RowActions {
        pause: info.live && info.state == DownloadState::InProgress,
        resume: (info.live && info.state == DownloadState::Paused)
            || info.state == DownloadState::Interrupted,
        cancel: info.live
            && matches!(
                info.state,
                DownloadState::InProgress | DownloadState::Paused
            ),
        reveal: saved,
        open: saved,
    }
}

/// The file type badge of a row: the extension in capitals, at most four
/// characters ("PDF"), or empty.
#[must_use]
pub fn extension_badge(file_name: &str) -> String {
    Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.chars().take(4).collect::<String>().to_uppercase())
        .unwrap_or_default()
}

/// Arguments of `open` that show `path` in Finder (`open -R <path>`). Only
/// an absolute path is accepted, so the argument can never be taken for an
/// option. The caller runs it without a shell ([`run_open`]).
#[must_use]
pub fn reveal_args(path: &Path) -> Option<Vec<OsString>> {
    path.is_absolute()
        .then(|| vec![OsString::from("-R"), path.as_os_str().to_owned()])
}

/// Arguments of `open` that open the file at `path` (`open <path>`), for an
/// absolute path of a kind that is safe to open by a click. Programs and
/// scripts are shown in Finder instead ([`open_or_reveal_args`]).
#[must_use]
pub fn open_args(path: &Path) -> Option<Vec<OsString>> {
    (path.is_absolute() && !runs_code(path)).then(|| vec![path.as_os_str().to_owned()])
}

/// [`open_args`], or [`reveal_args`] for a file that would run code when
/// opened (an app, a script, an installer): a click never starts those.
#[must_use]
pub fn open_or_reveal_args(path: &Path) -> Option<Vec<OsString>> {
    open_args(path).or_else(|| reveal_args(path))
}

/// Whether opening the file would run code.
fn runs_code(path: &Path) -> bool {
    const RISKY: [&str; 24] = [
        "app",
        "command",
        "sh",
        "bash",
        "zsh",
        "csh",
        "tool",
        "pkg",
        "mpkg",
        "jar",
        "scpt",
        "scptd",
        "workflow",
        "action",
        "terminal",
        "py",
        "pl",
        "rb",
        "php",
        "webloc",
        "inetloc",
        "url",
        "mobileconfig",
        "osax",
    ];
    path.extension()
        .and_then(|e| e.to_str())
        .is_none_or(|e| RISKY.contains(&e.to_ascii_lowercase().as_str()))
}

/// Runs `/usr/bin/open` with `args`, without a shell, and does not wait.
///
/// # Errors
/// When the process cannot be started.
pub fn run_open(args: &[OsString]) -> std::io::Result<()> {
    std::process::Command::new("/usr/bin/open")
        .args(args)
        .spawn()
        .map(drop)
}

// -------------------------------------------------------------- dots menu

/// Shown in the dots menu of a private or protected window: importing writes
/// the normal profile, so the import rows are disabled there.
pub const MENU_PRIVATE_NOTE: &str = "Open a normal window to import";

/// The row that opens the developer tools of the active tab (Chrome: More tools, Developer
/// tools). Disabled in a protected window; a private window has it.
pub const MENU_DEV_TOOLS_LABEL: &str = "Developer tools";

/// The row that opens the settings panel (also in private and protected windows; the settings
/// are app-wide).
pub const MENU_SETTINGS_LABEL: &str = "All settings…";

/// The height of the quick settings block at the top of the dots menu, above the rows: ad
/// blocking, theme mode and page zoom (a row each) and a separator. It is not part of
/// [`menu_rows`]: its controls do not close the menu and the keyboard selection skips them.
/// `MenuQuickSettings` in ui/shell.slint draws it.
pub const MENU_QUICK_HEIGHT: f64 = 3.0 * layout::MENU_ROW + layout::MENU_SEPARATOR;

/// The setting the quick "Ad blocking" switch reads and writes: the default blocking mode, the
/// one the Settings panel's Privacy section sets (per-site modes still take precedence).
pub const MENU_BLOCKING_KEY: &str = "privacy.default";

/// Whether the switch is on for a stored [`MENU_BLOCKING_KEY`] value: only `off` turns blocking
/// off (a missing or invalid value means balanced).
#[must_use]
pub fn quick_blocking_on(stored: &str) -> bool {
    stored != "off"
}

/// The value the switch stores: on is the default mode, balanced.
#[must_use]
pub fn quick_blocking_value(on: bool) -> &'static str {
    if on { "balanced" } else { "off" }
}

/// The segment of [`MODE_CHOICES`] that shows `mode`.
#[must_use]
pub fn quick_mode_index(mode: ModeChoice) -> usize {
    MODE_CHOICES
        .iter()
        .position(|(id, _)| ModeChoice::parse(id) == Some(mode))
        .unwrap_or(0)
}

/// The `appearance.mode` value and the mode of the clicked segment.
#[must_use]
pub fn quick_mode_at(index: i32) -> Option<(&'static str, ModeChoice)> {
    let (id, _) = MODE_CHOICES.get(usize::try_from(index).ok()?)?;
    Some((id, ModeChoice::parse(id)?))
}

/// The quick zoom control: the percent it shows and whether "−", the percent (back to 100 %)
/// and "+" act. They need a tab.
#[must_use]
pub fn quick_zoom(percent: u16, has_tab: bool) -> (String, bool) {
    let percent = if has_tab { percent } else { 100 };
    (format!("{percent} %"), has_tab)
}

/// How far below the top of the menu's scrolled content the selected row starts (0 without a
/// selection): the quick block, then the rows above it.
#[must_use]
pub fn menu_selected_top(rows: &[MenuRow], selected: Option<usize>) -> f64 {
    selected.map_or(0.0, |i| MENU_QUICK_HEIGHT + menu_row_top(rows, i))
}

/// The row that imports passwords from a CSV file.
pub const MENU_CSV_LABEL: &str = "Import passwords from CSV file…";

/// The row that quits the app (the same path as closing the last window, see
/// `quit_app` in `main.rs`).
pub const MENU_QUIT_LABEL: &str = concat!("Quit ", engine_api::product_name!());

/// Shown after a CSV import: the file holds every password in plain text.
pub const CSV_DELETE_HINT: &str = "Delete the CSV file now; it holds your passwords in plain text.";

/// Shown while an import runs.
pub const IMPORTING_TEXT: &str = "Importing…";

/// Shown when Safari cannot be read without Full Disk Access.
pub const FULL_DISK_ACCESS_TEXT: &str = concat!(
    engine_api::product_name!(),
    " needs Full Disk Access to read Safari data. System Settings → Privacy & Security → Full Disk Access."
);

/// The label of the button that opens the Full Disk Access settings.
pub const OPEN_SETTINGS_LABEL: &str = "Open System Settings";

/// The settings pane that lists Full Disk Access.
const FULL_DISK_ACCESS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles";

/// The arguments for `/usr/bin/open` ([`run_open`]) that show the Full Disk
/// Access settings pane. No shell is involved.
#[must_use]
pub fn settings_args() -> Vec<OsString> {
    vec![OsString::from(FULL_DISK_ACCESS_URL)]
}

/// The menu row of one browser.
#[must_use]
pub fn import_label(source: &ImportSource) -> String {
    format!("Import from {}", source.name())
}

/// What a menu row does. Every action but the imports and [`MenuAction::Separator`] runs an
/// action the app already has (a shortcut, a panel or a command).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuAction {
    /// A thin line between groups of rows; not a row you can pick.
    Separator,
    /// ⌘T: a new tab.
    NewTab,
    /// ⌘N: a new window.
    NewWindow,
    /// ⇧⌘N: a new private window.
    NewPrivateWindow,
    /// ⌘Y: the history panel.
    History,
    /// ⌥⌘L: the downloads panel.
    Downloads,
    /// ⌥⌘B: the address field with the list of all bookmarks.
    Bookmarks,
    /// The shield popover of the active page (blocked counts, the site's privacy mode).
    Privacy,
    /// ⌘F: the find bar.
    Find,
    /// ⌘P: print the active page.
    Print,
    /// ⌘,: open the settings panel.
    Settings,
    /// Import bookmarks and history of this browser.
    Browser(ImportSource),
    /// Choose a CSV file and import its passwords.
    Csv,
    /// ⌥⌘I: toggle the developer tools of the active tab.
    DevTools,
    /// ⌘Q: quit the app.
    Quit,
}

/// One row of the dots menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuRow {
    /// The text (empty for a separator).
    pub label: String,
    /// The shortcut shown dim at the right end ("⌘T"), or empty.
    pub shortcut: &'static str,
    /// False when this window or tab cannot do it (see [`menu_rows`]).
    pub enabled: bool,
    /// What a click does.
    pub action: MenuAction,
}

impl MenuRow {
    fn new(label: &str, shortcut: &'static str, enabled: bool, action: MenuAction) -> Self {
        Self {
            label: label.to_owned(),
            shortcut,
            enabled,
            action,
        }
    }

    fn separator() -> Self {
        Self::new("", "", false, MenuAction::Separator)
    }

    /// Whether this is a separator line.
    #[must_use]
    pub fn is_separator(&self) -> bool {
        self.action == MenuAction::Separator
    }

    /// Whether the keyboard selection may stop here: an enabled row that is not a separator.
    #[must_use]
    pub fn selectable(&self) -> bool {
        self.enabled && !self.is_separator()
    }
}

/// The rows of the dots menu, in Chrome's order, each with the rule its shortcut already has:
///
/// 1. New tab, New window, New private window (always).
/// 2. History, Downloads (always: a private or protected window shows a note in the panel),
///    Bookmarks (always, like ⌥⌘B), Privacy and blocking (needs a tab, like the shield button).
/// 3. Find…, Print… (need a tab, like ⌘F and ⌘P).
/// 4. All settings… (always), "Import from <Browser>" for each detected source in the given order
///    and the CSV row (off in a private or protected window), Developer tools (needs a tab; off
///    in a protected window).
/// 5. Quit Tower Browser (always).
///
/// Separators sit between these groups. `has_tab` is whether the window has an active tab.
#[must_use]
pub fn menu_rows(
    sources: &[ImportSource],
    private: bool,
    protected: bool,
    has_tab: bool,
) -> Vec<MenuRow> {
    let mut rows = vec![
        MenuRow::new("New tab", "⌘T", true, MenuAction::NewTab),
        MenuRow::new("New window", "⌘N", true, MenuAction::NewWindow),
        MenuRow::new(
            "New private window",
            "⇧⌘N",
            true,
            MenuAction::NewPrivateWindow,
        ),
        MenuRow::separator(),
        MenuRow::new("History", "⌘Y", true, MenuAction::History),
        MenuRow::new("Downloads", "⌥⌘L", true, MenuAction::Downloads),
        MenuRow::new("Bookmarks", "⌥⌘B", true, MenuAction::Bookmarks),
        MenuRow::new("Privacy and blocking", "", has_tab, MenuAction::Privacy),
        MenuRow::separator(),
        MenuRow::new("Find…", "⌘F", has_tab, MenuAction::Find),
        MenuRow::new("Print…", "⌘P", has_tab, MenuAction::Print),
        MenuRow::separator(),
        MenuRow::new(MENU_SETTINGS_LABEL, "⌘,", true, MenuAction::Settings),
    ];
    rows.extend(
        sources
            .iter()
            .filter(|s| !matches!(s, ImportSource::PasswordCsv(_)))
            .map(|s| {
                MenuRow::new(
                    &import_label(s),
                    "",
                    !private,
                    MenuAction::Browser(s.clone()),
                )
            }),
    );
    rows.push(MenuRow::new(MENU_CSV_LABEL, "", !private, MenuAction::Csv));
    rows.push(MenuRow::new(
        MENU_DEV_TOOLS_LABEL,
        "⌥⌘I",
        has_tab && !protected,
        MenuAction::DevTools,
    ));
    rows.push(MenuRow::separator());
    rows.push(MenuRow::new(MENU_QUIT_LABEL, "⌘Q", true, MenuAction::Quit));
    rows
}

/// Height in px of the rows (rows and separators have their own heights).
#[must_use]
pub fn menu_rows_height(rows: &[MenuRow]) -> f64 {
    rows.iter()
        .map(|r| {
            if r.is_separator() {
                layout::MENU_SEPARATOR
            } else {
                layout::MENU_ROW
            }
        })
        .sum()
}

/// Distance in px from the top of the rows to the top of row `index`.
#[must_use]
pub fn menu_row_top(rows: &[MenuRow], index: usize) -> f64 {
    menu_rows_height(&rows[..index.min(rows.len())])
}

/// The row the keyboard selection reaches after `delta` (-1 up, 1 down) from `from`: the next
/// selectable row in that direction, skipping separators and disabled rows, wrapping around.
/// With nothing selected, down reaches the first and up the last selectable row. `None` when no
/// row can be selected.
#[must_use]
pub fn step_menu_selection(rows: &[MenuRow], from: Option<usize>, delta: i32) -> Option<usize> {
    let len = rows.len();
    let down = delta >= 0;
    let mut i = match from {
        Some(f) if f < len => f,
        _ if down => len.wrapping_sub(1),
        _ => 0,
    };
    for _ in 0..len {
        i = if down {
            (i + 1) % len
        } else {
            (i + len - 1) % len
        };
        if rows[i].selectable() {
            return Some(i);
        }
    }
    None
}

/// What the worker reports about an import.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportOutcome {
    /// It ran; this is what it added.
    Done(ImportReport),
    /// Safari data cannot be read without Full Disk Access.
    NeedsFullDiskAccess,
    /// A private or protected window may not import.
    Refused,
    /// Anything else; the text names the problem without any file content.
    Failed(String),
}

impl ImportOutcome {
    /// Sorts the result of [`app_core::BrowserHandle::import`].
    #[must_use]
    pub fn from_result(result: Result<ImportReport, AppError>) -> Self {
        match result {
            Ok(report) => Self::Done(report),
            Err(AppError::Import(ImportError::NeedsFullDiskAccess)) => Self::NeedsFullDiskAccess,
            Err(AppError::ImportRefused) => Self::Refused,
            Err(err) => Self::Failed(err.to_string()),
        }
    }
}

/// `1234567` as "1,234,567".
#[must_use]
pub fn with_commas(n: usize) -> String {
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

fn counted(n: usize, one: &str, many: &str) -> String {
    format!("{} {}", with_commas(n), if n == 1 { one } else { many })
}

/// The result line of a browser import: "Imported 120 bookmarks, 4,000
/// history items".
#[must_use]
pub fn browser_result_text(report: &ImportReport) -> String {
    let mut parts = Vec::new();
    if report.bookmarks > 0 {
        parts.push(counted(report.bookmarks, "bookmark", "bookmarks"));
    }
    if report.history > 0 {
        parts.push(counted(report.history, "history item", "history items"));
    }
    if parts.is_empty() {
        "Nothing new to import".to_owned()
    } else {
        format!("Imported {}", parts.join(", "))
    }
}

/// The result line of a CSV import: "Imported 12 passwords, 2 updated".
#[must_use]
pub fn csv_result_text(report: &ImportReport) -> String {
    let mut parts = Vec::new();
    if report.passwords > 0 {
        parts.push(counted(report.passwords, "password", "passwords"));
    }
    if report.passwords_updated > 0 {
        parts.push(format!("{} updated", with_commas(report.passwords_updated)));
    }
    if parts.is_empty() {
        "No new passwords to import".to_owned()
    } else {
        format!("Imported {}", parts.join(", "))
    }
}

/// What the menu's status block shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum MenuStatus {
    /// Nothing.
    #[default]
    Idle,
    /// An import is running.
    Importing,
    /// A result line and an optional hint under it.
    Message {
        /// The result.
        text: String,
        /// The advice under it.
        hint: Option<&'static str>,
    },
    /// Safari needs Full Disk Access: the text and the settings button.
    NeedsAccess,
}

/// The status block for the worker's answer; `csv` tells which import it was.
#[must_use]
pub fn import_status(csv: bool, outcome: &ImportOutcome) -> MenuStatus {
    match outcome {
        ImportOutcome::Done(report) if csv => MenuStatus::Message {
            text: csv_result_text(report),
            hint: Some(CSV_DELETE_HINT),
        },
        ImportOutcome::Done(report) => MenuStatus::Message {
            text: browser_result_text(report),
            hint: None,
        },
        ImportOutcome::NeedsFullDiskAccess => MenuStatus::NeedsAccess,
        ImportOutcome::Refused => MenuStatus::Message {
            text: MENU_PRIVATE_NOTE.to_owned(),
            hint: None,
        },
        ImportOutcome::Failed(why) => MenuStatus::Message {
            text: format!("Import failed: {why}"),
            hint: None,
        },
    }
}

/// The state of the dots menu: the browsers found and the status block.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportMenu {
    /// The browsers found on this Mac (empty until the worker answers).
    pub sources: Vec<ImportSource>,
    /// The status block.
    pub status: MenuStatus,
    /// The row the keyboard selected (kept by its action, so it stays on the same row when the
    /// import rows appear). `None` until ↑ or ↓ is pressed.
    pub selected: Option<MenuAction>,
}

impl ImportMenu {
    /// Forgets the status of an earlier import and the keyboard selection (the menu opens
    /// again).
    pub fn reset(&mut self) {
        self.status = MenuStatus::Idle;
        self.selected = None;
    }

    /// The rows of the menu (see [`menu_rows`]).
    #[must_use]
    pub fn rows(&self, private: bool, protected: bool, has_tab: bool) -> Vec<MenuRow> {
        menu_rows(&self.sources, private, protected, has_tab)
    }

    /// Whether a row can be clicked: it is enabled and, for an import, none is running. A
    /// separator never can.
    #[must_use]
    pub fn can_start(&self, row: &MenuRow) -> bool {
        row.selectable()
            && (!matches!(row.action, MenuAction::Browser(_) | MenuAction::Csv)
                || self.status != MenuStatus::Importing)
    }

    /// The index of the keyboard-selected row in `rows`, if it is still a selectable row.
    #[must_use]
    pub fn selected_index(&self, rows: &[MenuRow]) -> Option<usize> {
        let action = self.selected.as_ref()?;
        rows.iter()
            .position(|r| &r.action == action && r.selectable())
    }

    /// ↑ (`delta` -1) or ↓ (1): moves the keyboard selection to the next selectable row
    /// ([`step_menu_selection`]).
    pub fn step(&mut self, rows: &[MenuRow], delta: i32) {
        let next = step_menu_selection(rows, self.selected_index(rows), delta);
        self.selected = next.map(|i| rows[i].action.clone());
    }

    /// The note under the rows: the private-window note, else the status text.
    #[must_use]
    pub fn status_text(&self, private: bool) -> String {
        if private {
            return MENU_PRIVATE_NOTE.to_owned();
        }
        match &self.status {
            MenuStatus::Idle => String::new(),
            MenuStatus::Importing => IMPORTING_TEXT.to_owned(),
            MenuStatus::Message { text, .. } => text.clone(),
            MenuStatus::NeedsAccess => FULL_DISK_ACCESS_TEXT.to_owned(),
        }
    }

    /// The advice under the status text (CSV delete hint), or empty.
    #[must_use]
    pub fn hint_text(&self, private: bool) -> String {
        match (&self.status, private) {
            (MenuStatus::Message { hint: Some(h), .. }, false) => (*h).to_owned(),
            _ => String::new(),
        }
    }

    /// Whether the "Open System Settings" button shows.
    #[must_use]
    pub fn shows_settings_button(&self, private: bool) -> bool {
        !private && self.status == MenuStatus::NeedsAccess
    }

    /// The block under the rows (status line, hint, Full Disk Access button), counted in row
    /// heights ([`layout::MENU_ROW`]).
    #[must_use]
    pub fn status_units(&self, private: bool) -> usize {
        if private {
            return 2;
        }
        match &self.status {
            MenuStatus::Idle => 0,
            MenuStatus::Importing => 1,
            MenuStatus::Message { hint: None, .. } => 2,
            MenuStatus::Message { hint: Some(_), .. } => 3,
            MenuStatus::NeedsAccess => 4,
        }
    }

    /// The content height in px the native host sizes the panel with ([`layout::frame`] adds the
    /// header and the padding and caps the total): the quick settings block, the rows and
    /// separators plus the status block.
    #[must_use]
    pub fn host_height(&self, private: bool, protected: bool, has_tab: bool) -> usize {
        let rows = self.rows(private, protected, has_tab);
        let px = MENU_QUICK_HEIGHT
            + menu_rows_height(&rows)
            + self.status_units(private) as f64 * layout::MENU_ROW;
        // A small positive number of px, so the cast cannot lose anything that matters.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            px.ceil() as usize
        }
    }
}

// ----------------------------------------------------------------- worker

/// What the UI asks the panel worker for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// The history list or a search (see [`HistoryAsk`]).
    History(HistoryAsk),
    /// Remove one page from the history.
    DeleteUrl(String),
    /// Clear a time range of the history; `utc_offset_ms` is the local offset.
    Clear {
        /// Which visits.
        range: HistoryRange,
        /// The local time zone's offset from UTC, in ms.
        utc_offset_ms: i64,
    },
    /// Refresh the downloads now.
    Downloads,
    /// Pause the live download with this storage row.
    Pause(i64),
    /// Resume the download with this storage row.
    Resume(i64),
    /// Cancel the download with this storage row.
    Cancel(i64),
    /// A panel of the window opened (true) or closed (false): the downloads
    /// poll fast while one is open.
    Visible(bool),
    /// The saved logins for the page of tab `tab` at `url` (the key button's
    /// list); answered with [`Reply::Logins`] to the asking window.
    Logins {
        /// The tab's id.
        tab: u64,
        /// The tab's address.
        url: String,
    },
    /// Start (`Some(tab)`) or stop (`None`) showing the shield data of `tab`:
    /// answered at once with [`Reply::Shield`] to the asking window, and again
    /// whenever it changes (checked about every 500 ms while it is watched).
    Shield(Option<u64>),
    /// Apply a pick of the shield's mode picker for `host`: store it, reload
    /// the tab so the new mode applies, then answer with fresh
    /// [`Reply::Shield`] data.
    SetSiteMode {
        /// The tab the shield belongs to (the one that reloads).
        tab: u64,
        /// The site the mode is for.
        host: String,
        /// What to store.
        action: ModeAction,
    },
    /// The data of the Launchpad (`crate::launchpad`), answered with [`Reply::Launchpad`] to
    /// the asking window: the most visited sites and the newest bookmarks (only when `full`,
    /// a normal window; otherwise empty). It only reads; nothing is stored.
    Launchpad {
        /// Whether to read the sites and bookmarks (a normal window).
        full: bool,
    },
    /// Which browsers can be imported from (the dots menu opened); answered
    /// with [`Reply::ImportSources`] to the asking window.
    ImportSources,
    /// Import from `source` into the profile, from the window of tab `tab`;
    /// answered with [`Reply::Import`] to the asking window. It runs beside
    /// the other requests, so history and downloads stay responsive.
    Import {
        /// The window's active tab (the core finds the window from it).
        tab: u64,
        /// Where from.
        source: ImportSource,
        /// What to bring over.
        what: ImportWhat,
    },
}

/// What the worker answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    /// A history page (only to the window that asked).
    History {
        /// The request's sequence number.
        seq: u64,
        /// The request's limit.
        limit: usize,
        /// The request's offset.
        offset: usize,
        /// The pages.
        entries: Vec<HistoryEntry>,
    },
    /// The downloads, newest first (to every window, when they changed or were asked for).
    Downloads(Vec<DownloadInfo>),
    /// The saved logins for a tab's page (only to the window that asked).
    Logins {
        /// The tab's id, as asked.
        tab: u64,
        /// The address, as asked.
        url: String,
        /// The saved user names, never the passwords.
        entries: Vec<LoginEntry>,
    },
    /// The shield data of a tab (only to the window that watches it).
    Shield {
        /// The tab's id, as asked.
        tab: u64,
        /// What the popover shows.
        info: ShieldInfo,
    },
    /// The Launchpad's data (only to the window that asked).
    Launchpad(crate::launchpad::LaunchpadData),
    /// The browsers found on this Mac (only to the window that asked).
    ImportSources(Vec<ImportSource>),
    /// An import ended (only to the window that asked).
    Import {
        /// Whether it was a password CSV import.
        csv: bool,
        /// How it went.
        outcome: ImportOutcome,
    },
}

/// Sends requests to the worker.
#[derive(Clone)]
pub struct RequestSender {
    tx: mpsc::UnboundedSender<(WindowId, Request)>,
}

impl RequestSender {
    /// Queues `request` from `window`; requests are served in order.
    pub fn send(&self, window: WindowId, request: Request) {
        let _ = self.tx.send((window, request));
    }
}

/// Starts the worker on the current tokio runtime. `sink` gets every answer
/// with the window it belongs to (`None`: every window).
pub fn spawn_worker(
    handle: BrowserHandle,
    sink: impl Fn(Option<WindowId>, Reply) + Send + Sync + 'static,
) -> RequestSender {
    let (tx, mut rx) = mpsc::unbounded_channel::<(WindowId, Request)>();
    let shared = Arc::new(sink);
    let sink = {
        let shared = Arc::clone(&shared);
        move |window: Option<WindowId>, reply: Reply| (*shared)(window, reply)
    };
    tokio::spawn(async move {
        let mut visible: BTreeSet<WindowId> = BTreeSet::new();
        let mut live = false;
        let mut last: Option<Vec<DownloadInfo>> = None;
        // The shield popovers that are open: the tab each shows and the last data sent.
        let mut shields: BTreeMap<WindowId, (u64, Option<ShieldInfo>)> = BTreeMap::new();
        loop {
            let wait = if live || !visible.is_empty() {
                POLL
            } else {
                IDLE_POLL
            };
            let mut force = false;
            match tokio::time::timeout(wait, rx.recv()).await {
                Ok(None) => return,
                Ok(Some((window, request))) => match request {
                    Request::History(ask) => {
                        let found = if ask.query.trim().is_empty() {
                            handle.recent_history(ask.limit, ask.offset).await
                        } else {
                            handle.search_history(&ask.query, ask.limit).await
                        };
                        let entries = found.unwrap_or_default();
                        sink(
                            Some(window),
                            Reply::History {
                                seq: ask.seq,
                                limit: ask.limit,
                                offset: ask.offset,
                                entries,
                            },
                        );
                        continue;
                    }
                    Request::Logins { tab, url } => {
                        let view = app_core::TabId(tab).view();
                        let entries = handle.logins_for(view, &url).await.unwrap_or_default();
                        sink(Some(window), Reply::Logins { tab, url, entries });
                        continue;
                    }
                    Request::Shield(None) => {
                        shields.remove(&window);
                        continue;
                    }
                    Request::Shield(Some(tab)) => {
                        shields.insert(window, (tab, None));
                        send_shield(&handle, &sink, &mut shields, window).await;
                        continue;
                    }
                    Request::SetSiteMode { tab, host, action } => {
                        let done = match action {
                            ModeAction::Clear => handle.clear_privacy_mode(&host).await,
                            ModeAction::Set(mode) => {
                                handle.set_privacy_mode(Some(&host), mode).await
                            }
                        };
                        match done {
                            Ok(()) => {
                                if let Err(err) = handle.reload(app_core::TabId(tab)).await {
                                    eprintln!("tower: reload after a privacy change failed: {err}");
                                }
                            }
                            Err(err) => eprintln!("tower: changing the privacy mode failed: {err}"),
                        }
                        if let Some(entry) = shields.get_mut(&window) {
                            entry.1 = None;
                        }
                        send_shield(&handle, &sink, &mut shields, window).await;
                        continue;
                    }
                    Request::Launchpad { full } => {
                        let data = if full {
                            let top = handle
                                .top_sites(crate::launchpad::SECTION_MAX)
                                .await
                                .unwrap_or_default();
                            let bookmarks = handle.bookmarks().await.unwrap_or_default();
                            crate::launchpad::LaunchpadData::from_core(&top, &bookmarks)
                        } else {
                            crate::launchpad::LaunchpadData::default()
                        };
                        sink(Some(window), Reply::Launchpad(data));
                        continue;
                    }
                    Request::ImportSources => {
                        let sources = handle.import_sources().await;
                        sink(Some(window), Reply::ImportSources(sources));
                        continue;
                    }
                    Request::Import { tab, source, what } => {
                        let handle = handle.clone();
                        let shared = Arc::clone(&shared);
                        tokio::spawn(async move {
                            let csv = matches!(source, ImportSource::PasswordCsv(_));
                            let view = app_core::TabId(tab).view();
                            let outcome =
                                ImportOutcome::from_result(handle.import(view, source, what).await);
                            (*shared)(Some(window), Reply::Import { csv, outcome });
                        });
                        continue;
                    }
                    Request::DeleteUrl(url) => {
                        if let Ok(url) = url.parse() {
                            let _ = handle.delete_history_url(&url).await;
                        }
                        continue;
                    }
                    Request::Clear {
                        range,
                        utc_offset_ms,
                    } => {
                        if let Err(err) = handle.clear_history(range, utc_offset_ms).await {
                            eprintln!("tower: clearing history failed: {err}");
                        }
                        continue;
                    }
                    Request::Visible(on) => {
                        if on {
                            visible.insert(window);
                        } else {
                            visible.remove(&window);
                        }
                        force = on;
                    }
                    Request::Downloads => force = true,
                    Request::Pause(row) => {
                        if let Err(err) = handle.pause_download(row).await {
                            eprintln!("tower: pause failed: {err}");
                        }
                        force = true;
                    }
                    Request::Resume(row) => {
                        if let Err(err) = handle.resume_download(row).await {
                            eprintln!("tower: resume failed: {err}");
                        }
                        force = true;
                    }
                    Request::Cancel(row) => {
                        if let Err(err) = handle.cancel_download(row).await {
                            eprintln!("tower: cancel failed: {err}");
                        }
                        force = true;
                    }
                },
                Err(_) => {}
            }
            let watching: Vec<WindowId> = shields.keys().copied().collect();
            for window in watching {
                send_shield(&handle, &sink, &mut shields, window).await;
            }
            match handle.downloads(DOWNLOAD_LIMIT).await {
                Ok(list) => {
                    live = any_live(&list);
                    if force || last.as_ref() != Some(&list) {
                        last = Some(list.clone());
                        sink(None, Reply::Downloads(list));
                    }
                }
                Err(_) => return,
            }
        }
    });
    RequestSender { tx }
}

/// Reads the shield data of the tab `window` watches and sends it when it
/// differs from what was sent last. A tab that is gone sends nothing (the
/// window closes the popover when its tab changes).
async fn send_shield(
    handle: &BrowserHandle,
    sink: &impl Fn(Option<WindowId>, Reply),
    shields: &mut BTreeMap<WindowId, (u64, Option<ShieldInfo>)>,
    window: WindowId,
) {
    let Some((tab, last)) = shields.get_mut(&window) else {
        return;
    };
    let Ok(info) = handle
        .shield_info(app_core::TabId(*tab), SHIELD_TOP_DOMAINS)
        .await
    else {
        return;
    };
    if last.as_ref() != Some(&info) {
        *last = Some(info.clone());
        sink(Some(window), Reply::Shield { tab: *tab, info });
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use app_core::Url;

    use super::*;

    const NOON: i64 = 1_704_196_800_000; // 2024-01-02 12:00 UTC, a Tuesday

    fn entry(url: &str, title: &str, last_visit: i64) -> HistoryEntry {
        HistoryEntry {
            url: Url::parse(url).unwrap(),
            title: title.to_owned(),
            visit_count: 1,
            last_visit,
        }
    }

    fn download(
        state: DownloadState,
        received: u64,
        total: Option<u64>,
        live: bool,
    ) -> DownloadInfo {
        DownloadInfo {
            row_id: 1,
            url: "https://example.com/file.zip".to_owned(),
            file_name: "file.zip".to_owned(),
            path: Some(PathBuf::from("/Users/x/Downloads/file.zip")),
            state,
            received,
            total,
            error: None,
            live,
        }
    }

    #[test]
    fn the_permission_title_names_the_short_domain() {
        assert_eq!(
            permission_title("https://www.meet.example.com"),
            "meet.example.com wants to"
        );
        assert_eq!(
            permission_title("https://maps.example.com:8443"),
            "maps.example.com wants to"
        );
        assert_eq!(permission_title(""), "This site wants to");
    }

    #[test]
    fn the_permission_lines_follow_the_kinds_in_a_fixed_order() {
        use PermissionKind::{Camera, Location, Microphone, Notifications};
        assert_eq!(permission_lines(&[Camera]), ["Use your camera"]);
        assert_eq!(
            permission_lines(&[Microphone, Camera]),
            ["Use your camera", "Use your microphone"]
        );
        assert_eq!(permission_lines(&[Location]), ["Know your location"]);
        assert_eq!(
            permission_lines(&[Notifications, Location, Camera, Microphone, Camera]),
            [
                "Use your camera",
                "Use your microphone",
                "Know your location",
                "Show notifications"
            ]
        );
    }

    #[test]
    fn the_remember_checkbox_differs_in_private_windows() {
        assert_eq!(remember_label(false), "Remember for this site");
        assert_eq!(remember_label(true), "Remember until this window closes");
        assert!(remember_default(false));
        assert!(!remember_default(true));
    }

    #[test]
    fn the_permission_prompt_grows_with_its_lines_and_stays_in_the_window() {
        let one = layout::frame(PopMode::Permission, 1, 1100.0, 760.0);
        let four = layout::frame(PopMode::Permission, 4, 1100.0, 760.0);
        assert!((four.height - one.height - 3.0 * layout::PERMISSION_LINE).abs() < 1e-9);
        assert!((one.left - (1100.0 - layout::LOGIN_WIDTH) / 2.0).abs() < 1e-9);
        assert!((one.top - layout::LOGIN_TOP).abs() < 1e-9);
        let small = layout::frame(PopMode::Permission, 2, 300.0, 400.0);
        assert!(small.left >= 0.0 && small.left + small.width <= 300.0);
    }

    #[test]
    fn the_save_prompt_names_the_short_domain() {
        assert_eq!(
            save_prompt_title("https://www.example.com", false),
            "Save password for example.com?"
        );
        assert_eq!(
            save_prompt_title("https://accounts.example.com:8443", true),
            "Update password for accounts.example.com?"
        );
        assert_eq!(
            save_prompt_title("http://localhost:3000", false),
            "Save password for localhost?"
        );
        assert_eq!(save_prompt_title("", false), "Save password for this site?");
        // The prompt never holds a real password.
        assert!(PASSWORD_DOTS.chars().all(|c| c == '•'));
    }

    #[test]
    fn the_key_button_shows_with_a_form_and_logins_but_never_when_protected() {
        // A normal window.
        assert!(key_button_visible(true, false));
        assert!(!key_button_visible(false, false));
        // A private window is not protected: filling is allowed there, so it
        // looks the same as a normal one.
        assert!(key_button_visible(true, false));
        // A protected window never shows it.
        assert!(!key_button_visible(true, true));
        assert!(!key_button_visible(false, true));
    }

    #[test]
    fn login_rows_show_the_user_name_or_a_placeholder() {
        let entries = [
            LoginEntry {
                id: 7,
                username: "ann@example.com".into(),
            },
            LoginEntry {
                id: 3,
                username: "  ".into(),
            },
        ];
        assert_eq!(
            login_rows(&entries),
            [
                LoginRow {
                    id: 7,
                    label: "ann@example.com".into()
                },
                LoginRow {
                    id: 3,
                    label: NO_USERNAME_LABEL.into()
                },
            ]
        );
        assert!(login_rows(&[]).is_empty());
    }

    #[test]
    fn the_login_popovers_hang_under_the_top_bar_and_fit_small_windows() {
        let save = layout::frame(PopMode::SaveLogin, 0, 1100.0, 760.0);
        assert!((save.left - (1100.0 - layout::LOGIN_WIDTH) / 2.0).abs() < 1e-9);
        assert!((save.top - layout::LOGIN_TOP).abs() < 1e-9);
        assert!((save.height - layout::SAVE_LOGIN_HEIGHT).abs() < 1e-9);
        let two = layout::frame(PopMode::Logins, 2, 1100.0, 760.0);
        let none = layout::frame(PopMode::Logins, 0, 1100.0, 760.0);
        let many = layout::frame(PopMode::Logins, 40, 1100.0, 760.0);
        assert!(none.height < two.height);
        assert!(
            (many.height
                - (layout::LOGINS_HEADER + 6.0 * layout::LOGIN_ROW + layout::LOGINS_PAD_BOTTOM))
                .abs()
                < 1e-9
        );
        let small = layout::frame(PopMode::SaveLogin, 0, 300.0, 400.0);
        assert!(small.left >= 0.0 && small.width <= 300.0 - 2.0 * layout::MARGIN);
    }

    #[test]
    fn day_labels_today_yesterday_and_dates() {
        assert_eq!(day_label(NOON - HOUR_MS, NOON, 0), "Today");
        assert_eq!(day_label(NOON - DAY_MS, NOON, 0), "Yesterday");
        assert_eq!(day_label(NOON - 2 * DAY_MS, NOON, 0), "Sun, 31 Dec 2023");
        assert_eq!(day_label(NOON - 30 * DAY_MS, NOON, 0), "Sun, 3 Dec 2023");
        // Same year: no year. 2024-01-02 minus nothing; use a date in 2024.
        let march = NOON + 60 * DAY_MS; // 2024-03-02, Saturday
        assert_eq!(day_label(march, march, 0), "Today");
        assert_eq!(day_label(march - 10 * DAY_MS, march, 0), "Wed, 21 Feb");
    }

    #[test]
    fn day_labels_follow_the_local_offset() {
        // 23:30 UTC on the 1st is 02:30 on the 2nd in UTC+3: "Today" at noon of the 2nd.
        let late = NOON - 13 * HOUR_MS + HOUR_MS / 2;
        assert_eq!(day_label(late, NOON, 0), "Yesterday");
        assert_eq!(day_label(late, NOON, 3 * HOUR_MS), "Today");
    }

    #[test]
    fn time_labels_are_local_clock_times() {
        assert_eq!(time_label(NOON, 0), "12:00");
        assert_eq!(time_label(NOON + 5 * 60_000, 3 * HOUR_MS), "15:05");
        assert_eq!(time_label(NOON, -13 * HOUR_MS), "23:00");
    }

    #[test]
    fn history_items_group_by_day_newest_first() {
        let mut view = HistoryView::new(0);
        let ask = view.open();
        let entries = vec![
            entry("https://old.example/", "", NOON - 3 * DAY_MS),
            entry("https://www.today.example/a", "Today A", NOON - HOUR_MS),
            entry(
                "https://yesterday.example/",
                "Yesterday page",
                NOON - DAY_MS,
            ),
            entry("https://today.example/b", "Today B", NOON - 2 * HOUR_MS),
        ];
        assert!(view.on_reply(ask.seq, ask.limit, ask.offset, entries));
        let items = view.items(NOON, 0);
        let shape: Vec<(ItemKind, &str)> =
            items.iter().map(|i| (i.kind, i.title.as_str())).collect();
        assert_eq!(
            shape,
            [
                (ItemKind::Day, "Today"),
                (ItemKind::Page, "Today A"),
                (ItemKind::Page, "Today B"),
                (ItemKind::Day, "Yesterday"),
                (ItemKind::Page, "Yesterday page"),
                (ItemKind::Day, "Sat, 30 Dec 2023"),
                (ItemKind::Page, "old.example"),
            ]
        );
        assert_eq!(items[1].domain, "today.example");
        assert_eq!(items[1].time, "11:00");
        assert_eq!(items[1].url, "https://www.today.example/a");
    }

    #[test]
    fn stale_history_answers_are_dropped() {
        let mut view = HistoryView::new(10);
        let first = view.set_query("ru");
        let second = view.set_query("rust");
        assert!(second.seq > first.seq);
        let old = vec![entry("https://ru.example/", "ru", 1)];
        assert!(!view.on_reply(first.seq, first.limit, 0, old));
        assert!(view.is_empty() && !view.is_loaded());
        let new = vec![entry("https://rust.example/", "rust", 2)];
        assert!(view.on_reply(second.seq, second.limit, 0, new));
        assert!(view.is_loaded());
        assert_eq!(view.items(NOON, 0).len(), 2); // a day heading and the page
        // Another window's sequence numbers never collide.
        assert_ne!(HistoryView::new(1 << 32).set_query("x").seq, second.seq);
    }

    #[test]
    fn show_more_pages_the_plain_list_and_lengthens_a_search() {
        let mut view = HistoryView::new(0);
        let ask = view.open();
        assert_eq!((ask.limit, ask.offset), (PAGE, 0));
        let page: Vec<HistoryEntry> = (0..PAGE)
            .map(|i| {
                entry(
                    &format!("https://e.example/{i}"),
                    "",
                    NOON - i64::try_from(i).unwrap(),
                )
            })
            .collect();
        assert!(view.on_reply(ask.seq, ask.limit, ask.offset, page));
        assert_eq!(view.items(NOON, 0).last().unwrap().kind, ItemKind::More);
        let more = view.show_more().unwrap();
        assert_eq!((more.limit, more.offset), (PAGE, PAGE));
        let tail = vec![entry("https://e.example/tail", "", 5)];
        assert!(view.on_reply(more.seq, more.limit, more.offset, tail));
        assert!(view.show_more().is_none(), "a short page is the last one");
        assert_eq!(
            view.items(NOON, 0)
                .iter()
                .filter(|i| i.kind == ItemKind::Page)
                .count(),
            PAGE + 1
        );
        // A search has no offset: it asks for a longer list.
        let mut search = HistoryView::new(0);
        let ask = search.set_query("e");
        let full: Vec<HistoryEntry> = (0..PAGE)
            .map(|i| {
                entry(
                    &format!("https://s.example/{i}"),
                    "e",
                    10 + i64::try_from(i).unwrap(),
                )
            })
            .collect();
        assert!(search.on_reply(ask.seq, ask.limit, 0, full));
        let longer = search.show_more().unwrap();
        assert_eq!((longer.limit, longer.offset), (2 * PAGE, 0));
    }

    #[test]
    fn removing_a_url_drops_it_from_the_list() {
        let mut view = HistoryView::new(0);
        let ask = view.open();
        view.on_reply(
            ask.seq,
            ask.limit,
            0,
            vec![
                entry("https://a.example/", "A", 2),
                entry("https://b.example/", "B", 1),
            ],
        );
        view.remove_url("https://a.example/");
        let pages: Vec<String> = view
            .items(NOON, 0)
            .into_iter()
            .filter(|i| i.kind == ItemKind::Page)
            .map(|i| i.title)
            .collect();
        assert_eq!(pages, ["B"]);
    }

    #[test]
    fn private_and_protected_windows_have_no_history_or_downloads() {
        assert!(history_available(false) && downloads_available(false));
        assert!(!history_available(true) && !downloads_available(true));
        assert_eq!(PRIVATE_HISTORY_NOTE, "History is not saved in this window");
        assert_eq!(PRIVATE_DOWNLOADS_NOTE, "Downloads are off in this window");
    }

    #[test]
    fn sizes_use_decimal_units() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(999), "999 B");
        assert_eq!(format_size(1_000), "1 KB");
        assert_eq!(format_size(3_200_000), "3.2 MB");
        assert_eq!(format_size(10_000_000), "10 MB");
        assert_eq!(format_size(512_345), "512 KB");
        assert_eq!(format_size(1_500_000_000), "1.5 GB");
        assert_eq!(format_size(999_960), "1 MB");
    }

    #[test]
    fn status_text_per_state() {
        let known = download(DownloadState::InProgress, 3_200_000, Some(10_000_000), true);
        assert_eq!(download_status(&known), "3.2 MB of 10 MB");
        let unknown = download(DownloadState::InProgress, 3_200_000, None, true);
        assert_eq!(download_status(&unknown), "3.2 MB");
        assert_eq!(
            download_status(&download(DownloadState::Paused, 5, Some(10), true)),
            "Paused"
        );
        assert_eq!(
            download_status(&download(DownloadState::Cancelled, 5, Some(10), false)),
            "Cancelled"
        );
        assert_eq!(
            download_status(&download(
                DownloadState::Completed,
                10_000_000,
                Some(10_000_000),
                false
            )),
            "10 MB"
        );
        assert_eq!(
            download_status(&download(DownloadState::Completed, 2_000_000, None, false)),
            "2 MB"
        );
        let mut failed = download(DownloadState::Failed, 0, None, false);
        assert_eq!(download_status(&failed), "Failed");
        failed.error = Some("network lost".to_owned());
        assert_eq!(download_status(&failed), "Failed: network lost");
    }

    #[test]
    fn ring_fraction_known_unknown_and_combined() {
        assert_eq!(ring_state(&[]), Ring::Hidden);
        let done = download(DownloadState::Completed, 10, Some(10), false);
        assert_eq!(ring_state(std::slice::from_ref(&done)), Ring::Hidden);
        let half = download(DownloadState::InProgress, 5, Some(10), true);
        assert_eq!(ring_state(std::slice::from_ref(&half)), Ring::Known(0.5));
        // Several live downloads: received over total, summed (not the mean of the shares).
        let small = download(DownloadState::InProgress, 10, Some(10), true);
        let big = download(DownloadState::InProgress, 0, Some(90), true);
        assert_eq!(ring_state(&[small, big, done.clone()]), Ring::Known(0.1));
        // One without a known size makes the ring a turning one.
        let unknown = download(DownloadState::InProgress, 7, None, true);
        assert_eq!(ring_state(&[half, unknown]), Ring::Unknown);
        // Stored but not live in this session: no ring.
        let stale = download(DownloadState::InProgress, 5, Some(10), false);
        assert_eq!(ring_state(&[stale]), Ring::Hidden);
        assert!(!any_live(&[done]));
    }

    #[test]
    fn ring_path_is_an_arc_from_the_top() {
        assert_eq!(ring_path(0.5), "M 13 1 A 12 12 0 0 1 13.000 25.000");
        let quarter = ring_path(0.25);
        assert!(
            quarter.starts_with("M 13 1 A 12 12 0 0 1 25.000 13.000"),
            "{quarter}"
        );
        assert!(
            ring_path(0.75).contains(" 1 1 "),
            "a long arc sets the large-arc flag"
        );
        assert!(ring_path(1.0).contains("13 25 A"));
        assert!(ring_path(0.0).starts_with("M 13 1 A 12 12 0 0 1"));
    }

    #[test]
    fn row_buttons_follow_the_state() {
        let running = row_actions(&download(DownloadState::InProgress, 1, Some(2), true));
        assert_eq!(
            running,
            RowActions {
                pause: true,
                cancel: true,
                ..RowActions::default()
            }
        );
        let paused = row_actions(&download(DownloadState::Paused, 1, Some(2), true));
        assert!(paused.resume && paused.cancel && !paused.pause);
        let done = row_actions(&download(DownloadState::Completed, 2, Some(2), false));
        assert!(done.reveal && done.open && !done.pause && !done.cancel);
        let mut no_path = download(DownloadState::Completed, 2, Some(2), false);
        no_path.path = None;
        assert_eq!(row_actions(&no_path), RowActions::default());
        let interrupted = row_actions(&download(DownloadState::Interrupted, 1, Some(2), false));
        assert!(interrupted.resume && !interrupted.cancel);
        assert_eq!(
            row_actions(&download(DownloadState::Failed, 0, None, false)),
            RowActions::default()
        );
    }

    #[test]
    fn show_in_finder_builds_open_dash_r_without_a_shell() {
        let args = reveal_args(Path::new("/Users/x/Downloads/my file; rm -rf ~.zip")).unwrap();
        assert_eq!(
            args,
            [
                OsString::from("-R"),
                OsString::from("/Users/x/Downloads/my file; rm -rf ~.zip")
            ]
        );
        // The path is one argument: nothing is split or interpreted.
        assert_eq!(args.len(), 2);
        // A relative path (it could be taken for an option) is refused.
        assert!(reveal_args(Path::new("-R")).is_none());
        assert!(reveal_args(Path::new("file.zip")).is_none());
    }

    #[test]
    fn clicking_a_row_opens_data_but_only_reveals_programs() {
        let zip = Path::new("/Users/x/Downloads/a.zip");
        assert_eq!(open_args(zip).unwrap(), [OsString::from(zip)]);
        assert_eq!(open_or_reveal_args(zip), open_args(zip));
        let app = Path::new("/Users/x/Downloads/Tool.APP");
        assert!(open_args(app).is_none());
        assert_eq!(
            open_or_reveal_args(app).unwrap(),
            [OsString::from("-R"), OsString::from(app)]
        );
        assert!(open_args(Path::new("/Users/x/Downloads/noext")).is_none());
        assert!(open_args(Path::new("relative.pdf")).is_none());
    }

    #[test]
    fn extension_badges() {
        assert_eq!(extension_badge("report.pdf"), "PDF");
        assert_eq!(extension_badge("archive.tar.gz"), "GZ");
        assert_eq!(extension_badge("x.jpeg2000"), "JPEG");
        assert_eq!(extension_badge("noext"), "");
    }

    #[test]
    fn right_pill_menus_share_top_right_edge_and_width() {
        for (w, h) in [(1100.0, 760.0), (300.0, 400.0)] {
            let downloads = layout::frame(PopMode::Downloads, 3, w, h);
            for other in [
                layout::frame(PopMode::Menu, 400, w, h),
                layout::frame(PopMode::Shield, 2, w, h),
            ] {
                assert_eq!(other.top, downloads.top);
                assert_eq!(other.width, downloads.width);
                assert_eq!(other.left + other.width, downloads.left + downloads.width);
            }
        }
    }

    const AWAY: PopPointer = PopPointer {
        in_menu: false,
        in_band: true,
    };

    const fn hovered(mode: PopMode) -> PillSurface {
        PillSurface::Menu {
            mode,
            by_hover: true,
        }
    }

    #[test]
    fn hover_opens_after_the_intent_delay() {
        let mut h = PillHover::default();
        h.enter(PopMode::Downloads);
        assert_eq!(h.tick(0, AWAY, PillSurface::Nothing), HoverStep::Stay);
        assert!(h.waiting(PillSurface::Nothing));
        assert_eq!(h.tick(119, AWAY, PillSurface::Nothing), HoverStep::Stay);
        assert_eq!(
            h.tick(120, AWAY, PillSurface::Nothing),
            HoverStep::Open(PopMode::Downloads)
        );
        // Leaving before the delay opens nothing.
        h.enter(PopMode::Menu);
        assert_eq!(h.tick(200, AWAY, PillSurface::Nothing), HoverStep::Stay);
        h.leave(PopMode::Menu);
        assert_eq!(h.tick(400, AWAY, PillSurface::Nothing), HoverStep::Stay);
        assert!(!h.waiting(PillSurface::Nothing));
        h.enter(PopMode::Menu);
        assert_eq!(h.tick(500, AWAY, PillSurface::Other), HoverStep::Stay);
        assert_eq!(h.tick(900, AWAY, PillSurface::Other), HoverStep::Stay);
    }

    #[test]
    fn hover_switches_at_once_and_closes_after_leaving_button_and_menu() {
        let mut h = PillHover::default();
        h.enter(PopMode::Menu);
        assert_eq!(
            h.tick(0, AWAY, hovered(PopMode::Downloads)),
            HoverStep::Open(PopMode::Menu)
        );
        h.leave(PopMode::Menu);
        let in_menu = PopPointer {
            in_menu: true,
            in_band: false,
        };
        let menu = hovered(PopMode::Menu);
        assert_eq!(h.tick(100, AWAY, menu), HoverStep::Stay);
        // Down into the menu before the delay ran out: it stays.
        assert_eq!(h.tick(300, in_menu, menu), HoverStep::Stay);
        assert_eq!(h.tick(5000, in_menu, menu), HoverStep::Stay);
        assert_eq!(h.tick(6000, AWAY, menu), HoverStep::Stay);
        assert_eq!(h.tick(6299, AWAY, menu), HoverStep::Stay);
        assert_eq!(h.tick(6300, AWAY, menu), HoverStep::Close);
        // A button hover the window never took back does not count outside the top bar.
        h.enter(PopMode::Menu);
        let gone = PopPointer {
            in_menu: false,
            in_band: false,
        };
        assert_eq!(h.tick(7000, gone, menu), HoverStep::Stay);
        assert_eq!(h.tick(7300, gone, menu), HoverStep::Close);
    }

    #[test]
    fn a_clicked_menu_never_closes_by_hover_and_stays_closed_after_a_click() {
        let mut h = PillHover::default();
        let pinned = PillSurface::Menu {
            mode: PopMode::Downloads,
            by_hover: false,
        };
        assert_eq!(h.tick(0, AWAY, pinned), HoverStep::Stay);
        assert_eq!(h.tick(10_000, AWAY, pinned), HoverStep::Stay);
        assert!(!h.waiting(pinned));
        // A pointer resting on another button does not take over a menu opened by shortcut.
        h.enter(PopMode::Menu);
        let _ = h.tick(10_001, AWAY, hovered(PopMode::Menu));
        assert_eq!(h.tick(10_002, AWAY, pinned), HoverStep::Stay);
        // Closed under the pointer: no reopening until it leaves the button.
        h.closed();
        assert_eq!(h.tick(11_000, AWAY, PillSurface::Nothing), HoverStep::Stay);
        assert_eq!(h.tick(12_000, AWAY, PillSurface::Nothing), HoverStep::Stay);
        h.leave(PopMode::Menu);
        h.enter(PopMode::Menu);
        assert_eq!(h.tick(13_000, AWAY, PillSurface::Nothing), HoverStep::Stay);
        assert_eq!(
            h.tick(13_120, AWAY, PillSurface::Nothing),
            HoverStep::Open(PopMode::Menu)
        );
    }

    #[test]
    fn panel_frames_follow_the_mockup() {
        use layout::*;
        let downloads = frame(PopMode::Downloads, 2, 1100.0, 760.0);
        assert_eq!(downloads.width, 320.0);
        assert_eq!(downloads.left, 1100.0 - 14.0 - 320.0);
        assert_eq!(downloads.top, 56.0);
        assert_eq!(downloads.height, 46.0 + 2.0 * 58.0 + 8.0);
        assert_eq!(
            frame(PopMode::Downloads, 0, 1100.0, 760.0).height,
            46.0 + 130.0 + 8.0
        );
        assert_eq!(
            frame(PopMode::Downloads, 20, 1100.0, 760.0).height,
            46.0 + 7.0 * 58.0 + 8.0
        );
        let history = frame(PopMode::History, 0, 1100.0, 760.0);
        assert_eq!(history.width, 640.0);
        assert_eq!(history.left, 230.0);
        assert_eq!(history.height, 640.0);
        let small = frame(PopMode::History, 0, 480.0, 400.0);
        assert_eq!(small.width, 440.0);
        assert_eq!(small.height, 310.0);
    }
    // ------------------------------------------------------------ dots menu

    fn chrome() -> ImportSource {
        ImportSource::Chromium(app_core::ChromiumKind::Chrome)
    }

    fn report(bookmarks: usize, history: usize) -> ImportReport {
        ImportReport {
            bookmarks,
            history,
            ..ImportReport::default()
        }
    }

    fn labels(rows: &[MenuRow]) -> Vec<&str> {
        rows.iter().map(|r| r.label.as_str()).collect()
    }

    fn found() -> [ImportSource; 4] {
        [
            chrome(),
            ImportSource::Safari,
            ImportSource::Firefox,
            ImportSource::PasswordCsv(PathBuf::from("/x.csv")),
        ]
    }

    #[test]
    fn the_quick_block_comes_first_and_all_settings_keeps_its_shortcut() {
        let rows = menu_rows(&[], false, false, true);
        // The first row starts under the quick block; without a selection nothing scrolls.
        assert_eq!(menu_selected_top(&rows, Some(0)), MENU_QUICK_HEIGHT);
        assert_eq!(menu_selected_top(&rows, None), 0.0);
        let settings = rows
            .iter()
            .find(|r| r.action == MenuAction::Settings)
            .expect("settings row");
        assert_eq!(
            (settings.label.as_str(), settings.shortcut),
            ("All settings…", "⌘,")
        );
    }

    #[test]
    fn the_menu_height_includes_the_quick_block_and_still_caps_at_the_window() {
        let menu = ImportMenu::default();
        let rows = menu.rows(false, false, true);
        let height = menu.host_height(false, false, true);
        assert_eq!(
            height as f64,
            (MENU_QUICK_HEIGHT + menu_rows_height(&rows)).ceil()
        );
        let tall = layout::frame(PopMode::Menu, height, 1200.0, 2000.0);
        let short = layout::frame(PopMode::Menu, height, 1200.0, 300.0);
        assert!(tall.height > height as f64);
        assert!(short.height <= 300.0 && short.height < tall.height);
    }

    #[test]
    fn quick_theme_and_blocking_map_to_the_stored_values() {
        assert!(quick_blocking_on("balanced"));
        assert!(quick_blocking_on("strict"));
        assert!(quick_blocking_on(""));
        assert!(!quick_blocking_on("off"));
        assert_eq!(quick_blocking_value(true), "balanced");
        assert_eq!(quick_blocking_value(false), "off");
        for (i, (id, _)) in MODE_CHOICES.iter().enumerate() {
            let index = i32::try_from(i).expect("small");
            let (value, mode) = quick_mode_at(index).expect("a segment");
            assert_eq!(value, *id);
            assert_eq!(quick_mode_index(mode), i);
        }
        assert_eq!(quick_mode_at(-1), None);
        assert_eq!(quick_mode_at(3), None);
    }

    #[test]
    fn quick_zoom_is_disabled_without_a_tab() {
        assert_eq!(quick_zoom(125, true), ("125 %".to_owned(), true));
        assert_eq!(quick_zoom(125, false), ("100 %".to_owned(), false));
    }

    #[test]
    fn the_menu_lists_the_existing_actions_in_chromes_order() {
        let rows = menu_rows(&found(), false, false, true);
        assert_eq!(
            labels(&rows),
            [
                "New tab",
                "New window",
                "New private window",
                "",
                "History",
                "Downloads",
                "Bookmarks",
                "Privacy and blocking",
                "",
                "Find…",
                "Print…",
                "",
                "All settings…",
                "Import from Chrome",
                "Import from Safari",
                "Import from Firefox",
                "Import passwords from CSV file…",
                "Developer tools",
                "",
                "Quit Tower Browser"
            ]
        );
        let actions: Vec<&MenuAction> = rows.iter().map(|r| &r.action).collect();
        assert_eq!(
            actions,
            [
                &MenuAction::NewTab,
                &MenuAction::NewWindow,
                &MenuAction::NewPrivateWindow,
                &MenuAction::Separator,
                &MenuAction::History,
                &MenuAction::Downloads,
                &MenuAction::Bookmarks,
                &MenuAction::Privacy,
                &MenuAction::Separator,
                &MenuAction::Find,
                &MenuAction::Print,
                &MenuAction::Separator,
                &MenuAction::Settings,
                &MenuAction::Browser(chrome()),
                &MenuAction::Browser(ImportSource::Safari),
                &MenuAction::Browser(ImportSource::Firefox),
                &MenuAction::Csv,
                &MenuAction::DevTools,
                &MenuAction::Separator,
                &MenuAction::Quit,
            ]
        );
        // A normal window with a tab can do everything but the separators.
        assert!(rows.iter().all(|r| r.enabled != r.is_separator()));
        // No browser found: the CSV row stays.
        let none = menu_rows(&[], false, false, true);
        assert_eq!(none.len(), 17);
        assert!(none.iter().any(|r| r.action == MenuAction::Csv));
    }

    #[test]
    fn the_shortcuts_are_shown_where_one_exists() {
        let rows = menu_rows(&found(), false, false, true);
        let shortcut = |a: &MenuAction| {
            rows.iter()
                .find(|r| &r.action == a)
                .map(|r| r.shortcut)
                .unwrap()
        };
        assert_eq!(shortcut(&MenuAction::NewTab), "⌘T");
        assert_eq!(shortcut(&MenuAction::NewWindow), "⌘N");
        assert_eq!(shortcut(&MenuAction::NewPrivateWindow), "⇧⌘N");
        assert_eq!(shortcut(&MenuAction::History), "⌘Y");
        assert_eq!(shortcut(&MenuAction::Downloads), "⌥⌘L");
        assert_eq!(shortcut(&MenuAction::Bookmarks), "⌥⌘B");
        assert_eq!(shortcut(&MenuAction::Find), "⌘F");
        assert_eq!(shortcut(&MenuAction::Print), "⌘P");
        assert_eq!(shortcut(&MenuAction::Settings), "⌘,");
        assert_eq!(shortcut(&MenuAction::DevTools), "⌥⌘I");
        assert_eq!(shortcut(&MenuAction::Quit), "⌘Q");
        assert_eq!(shortcut(&MenuAction::Privacy), "");
        assert_eq!(shortcut(&MenuAction::Csv), "");
        assert!(
            rows.iter()
                .filter(|r| r.is_separator())
                .all(|r| r.shortcut.is_empty() && r.label.is_empty())
        );
    }

    fn enabled(rows: &[MenuRow], action: &MenuAction) -> bool {
        rows.iter()
            .find(|r| &r.action == action)
            .is_some_and(|r| r.enabled)
    }

    #[test]
    fn a_private_window_disables_only_the_imports() {
        let rows = menu_rows(&found(), true, false, true);
        for action in [
            MenuAction::NewTab,
            MenuAction::NewWindow,
            MenuAction::NewPrivateWindow,
            MenuAction::History,
            MenuAction::Downloads,
            MenuAction::Bookmarks,
            MenuAction::Privacy,
            MenuAction::Find,
            MenuAction::Print,
            MenuAction::Settings,
            MenuAction::DevTools,
            MenuAction::Quit,
        ] {
            assert!(enabled(&rows, &action), "{action:?}");
        }
        assert!(!enabled(&rows, &MenuAction::Csv));
        assert!(!enabled(&rows, &MenuAction::Browser(chrome())));
        assert!(!enabled(&rows, &MenuAction::Browser(ImportSource::Safari)));
    }

    #[test]
    fn a_protected_window_also_disables_the_developer_tools() {
        // The protected window is private too.
        let rows = menu_rows(&found(), true, true, true);
        assert!(!enabled(&rows, &MenuAction::DevTools));
        assert!(!enabled(&rows, &MenuAction::Csv));
        for action in [
            MenuAction::NewTab,
            MenuAction::Settings,
            MenuAction::Privacy,
            MenuAction::Find,
            MenuAction::Print,
            MenuAction::Quit,
        ] {
            assert!(enabled(&rows, &action), "{action:?}");
        }
    }

    #[test]
    fn a_window_without_a_tab_disables_what_needs_a_page() {
        let rows = menu_rows(&found(), false, false, false);
        for action in [
            MenuAction::Privacy,
            MenuAction::Find,
            MenuAction::Print,
            MenuAction::DevTools,
        ] {
            assert!(!enabled(&rows, &action), "{action:?}");
        }
        for action in [
            MenuAction::NewTab,
            MenuAction::History,
            MenuAction::Downloads,
            MenuAction::Bookmarks,
            MenuAction::Settings,
            MenuAction::Csv,
            MenuAction::Quit,
        ] {
            assert!(enabled(&rows, &action), "{action:?}");
        }
    }

    #[test]
    fn the_keyboard_skips_separators_and_disabled_rows_and_wraps() {
        let rows = menu_rows(&[], true, true, true);
        let at = |i: usize| rows[i].action.clone();
        let mut menu = ImportMenu::default();
        // Nothing selected: down reaches the first row, up (from nothing) the last one.
        menu.step(&rows, 1);
        assert_eq!(menu.selected, Some(MenuAction::NewTab));
        let mut up = ImportMenu::default();
        up.step(&rows, -1);
        assert_eq!(up.selected, Some(MenuAction::Quit));
        // Down from "New private window" jumps over the separator.
        menu.selected = Some(MenuAction::NewPrivateWindow);
        menu.step(&rows, 1);
        assert_eq!(menu.selected, Some(at(4)));
        assert_eq!(menu.selected, Some(MenuAction::History));
        menu.step(&rows, -1);
        assert_eq!(menu.selected, Some(MenuAction::NewPrivateWindow));
        // Down from Settings skips the disabled CSV and developer tools rows and the separator.
        menu.selected = Some(MenuAction::Settings);
        menu.step(&rows, 1);
        assert_eq!(menu.selected, Some(MenuAction::Quit));
        // And wraps to the top.
        menu.step(&rows, 1);
        assert_eq!(menu.selected, Some(MenuAction::NewTab));
        menu.step(&rows, -1);
        assert_eq!(menu.selected, Some(MenuAction::Quit));
        // Up from Quit skips the disabled developer tools row.
        menu.step(&rows, -1);
        assert_eq!(menu.selected, Some(MenuAction::Settings));
        assert_eq!(menu.selected_index(&rows), Some(12));
    }

    #[test]
    fn nothing_is_selected_when_no_row_can_be_picked() {
        let mut rows = menu_rows(&[], true, true, true);
        for r in &mut rows {
            r.enabled = false;
        }
        assert_eq!(step_menu_selection(&rows, None, 1), None);
        assert_eq!(step_menu_selection(&rows, Some(2), -1), None);
        assert_eq!(step_menu_selection(&[], None, 1), None);
        // A selection that is no longer selectable shows nothing.
        let menu = ImportMenu {
            selected: Some(MenuAction::Quit),
            ..ImportMenu::default()
        };
        assert_eq!(menu.selected_index(&rows), None);
        // Opening the menu again forgets it.
        let mut menu = menu;
        menu.reset();
        assert_eq!(menu.selected, None);
    }

    #[test]
    fn separators_and_disabled_rows_cannot_be_started() {
        let menu = ImportMenu::default();
        let rows = menu_rows(&found(), true, false, true);
        for r in &rows {
            assert_eq!(menu.can_start(r), r.selectable());
        }
        assert!(
            rows.iter()
                .filter(|r| r.is_separator())
                .all(|r| !menu.can_start(r))
        );
    }

    #[test]
    fn the_height_counts_rows_and_separators_separately() {
        let rows = menu_rows(&found(), false, false, true);
        let separators = rows.iter().filter(|r| r.is_separator()).count();
        assert_eq!(separators, 4);
        let expected = (rows.len() - separators) as f64 * layout::MENU_ROW
            + separators as f64 * layout::MENU_SEPARATOR;
        assert!((menu_rows_height(&rows) - expected).abs() < f64::EPSILON);
        // Row tops: the first row at 0, the one after a separator past it.
        assert!(menu_row_top(&rows, 0).abs() < f64::EPSILON);
        assert!(
            (menu_row_top(&rows, 4) - (3.0 * layout::MENU_ROW + layout::MENU_SEPARATOR)).abs()
                < f64::EPSILON
        );
        assert!((menu_row_top(&rows, rows.len() + 5) - menu_rows_height(&rows)).abs() < 1e-9);
    }

    #[test]
    fn every_chromium_browser_has_its_own_label() {
        use app_core::ChromiumKind;
        let names: Vec<String> = ChromiumKind::ALL
            .iter()
            .map(|k| import_label(&ImportSource::Chromium(*k)))
            .collect();
        assert_eq!(
            names,
            [
                "Import from Chrome",
                "Import from Edge",
                "Import from Brave",
                "Import from Arc",
                "Import from Vivaldi"
            ]
        );
    }

    #[test]
    fn private_and_protected_windows_show_the_imports_disabled_with_a_note() {
        let mut menu = ImportMenu {
            sources: vec![chrome(), ImportSource::Safari],
            ..ImportMenu::default()
        };
        let rows = menu.rows(true, true, true);
        let import_rows: Vec<&MenuRow> = rows
            .iter()
            .filter(|r| matches!(r.action, MenuAction::Browser(_) | MenuAction::Csv))
            .collect();
        assert_eq!(import_rows.len(), 3);
        assert!(import_rows.iter().all(|r| !r.enabled && !menu.can_start(r)));
        let settings = rows
            .iter()
            .find(|r| r.action == MenuAction::Settings)
            .unwrap();
        assert!(settings.enabled && menu.can_start(settings));
        assert_eq!(menu.status_text(true), "Open a normal window to import");
        // Even a stale result is not shown there.
        menu.status = MenuStatus::NeedsAccess;
        assert_eq!(menu.status_text(true), MENU_PRIVATE_NOTE);
        assert!(!menu.shows_settings_button(true));
        assert!(
            menu.rows(false, false, true)
                .iter()
                .all(|r| menu.can_start(r) == !r.is_separator())
        );
    }

    #[test]
    fn only_the_imports_wait_while_an_import_runs() {
        let mut menu = ImportMenu {
            sources: vec![chrome()],
            ..ImportMenu::default()
        };
        menu.status = MenuStatus::Importing;
        assert_eq!(menu.status_text(false), "Importing…");
        assert!(
            menu.rows(false, false, true)
                .iter()
                .all(|r| menu.can_start(r)
                    == (!r.is_separator()
                        && !matches!(r.action, MenuAction::Browser(_) | MenuAction::Csv)))
        );
        menu.reset();
        assert_eq!(menu.status_text(false), "");
    }

    #[test]
    fn counts_get_thousands_separators() {
        assert_eq!(with_commas(0), "0");
        assert_eq!(with_commas(999), "999");
        assert_eq!(with_commas(1000), "1,000");
        assert_eq!(with_commas(4000), "4,000");
        assert_eq!(with_commas(1_234_567), "1,234,567");
    }

    #[test]
    fn the_browser_result_line_names_what_was_imported() {
        assert_eq!(
            browser_result_text(&report(120, 4000)),
            "Imported 120 bookmarks, 4,000 history items"
        );
        assert_eq!(
            browser_result_text(&report(1, 1)),
            "Imported 1 bookmark, 1 history item"
        );
        assert_eq!(
            browser_result_text(&report(0, 7)),
            "Imported 7 history items"
        );
        assert_eq!(browser_result_text(&report(3, 0)), "Imported 3 bookmarks");
        assert_eq!(browser_result_text(&report(0, 0)), "Nothing new to import");
    }

    #[test]
    fn the_csv_result_line_counts_new_and_updated_passwords() {
        let r = ImportReport {
            passwords: 12,
            passwords_updated: 2,
            ..ImportReport::default()
        };
        assert_eq!(csv_result_text(&r), "Imported 12 passwords, 2 updated");
        let one = ImportReport {
            passwords: 1,
            ..ImportReport::default()
        };
        assert_eq!(csv_result_text(&one), "Imported 1 password");
        assert_eq!(
            csv_result_text(&ImportReport::default()),
            "No new passwords to import"
        );
    }

    #[test]
    fn a_csv_result_carries_the_delete_hint_and_a_browser_result_does_not() {
        let done = ImportOutcome::Done(ImportReport {
            passwords: 2,
            ..ImportReport::default()
        });
        let MenuStatus::Message { text, hint } = import_status(true, &done) else {
            panic!("a message");
        };
        assert_eq!(text, "Imported 2 passwords");
        assert_eq!(
            hint,
            Some("Delete the CSV file now; it holds your passwords in plain text.")
        );
        let browser = import_status(false, &ImportOutcome::Done(report(5, 0)));
        assert_eq!(
            browser,
            MenuStatus::Message {
                text: "Imported 5 bookmarks".to_owned(),
                hint: None
            }
        );
        let menu = ImportMenu {
            status: import_status(true, &done),
            ..ImportMenu::default()
        };
        assert_eq!(menu.hint_text(false), CSV_DELETE_HINT);
        assert_eq!(menu.hint_text(true), "");
    }

    #[test]
    fn safari_without_access_shows_the_hint_and_the_settings_button() {
        let status = import_status(false, &ImportOutcome::NeedsFullDiskAccess);
        assert_eq!(status, MenuStatus::NeedsAccess);
        let menu = ImportMenu {
            status,
            ..ImportMenu::default()
        };
        assert_eq!(
            menu.status_text(false),
            "Tower Browser needs Full Disk Access to read Safari data. System Settings → Privacy & Security → Full Disk Access."
        );
        assert!(menu.shows_settings_button(false));
        assert!(!ImportMenu::default().shows_settings_button(false));
        assert_eq!(
            settings_args(),
            vec![OsString::from(
                "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles"
            )]
        );
    }

    #[test]
    fn outcomes_sort_the_core_errors() {
        assert_eq!(
            ImportOutcome::from_result(Ok(report(1, 2))),
            ImportOutcome::Done(report(1, 2))
        );
        assert_eq!(
            ImportOutcome::from_result(Err(AppError::Import(ImportError::NeedsFullDiskAccess))),
            ImportOutcome::NeedsFullDiskAccess
        );
        assert_eq!(
            ImportOutcome::from_result(Err(AppError::ImportRefused)),
            ImportOutcome::Refused
        );
        assert!(matches!(
            ImportOutcome::from_result(Err(AppError::Import(ImportError::NotFound(
                "Bookmarks".into()
            )))),
            ImportOutcome::Failed(why) if why.contains("not found")
        ));
        assert_eq!(
            import_status(false, &ImportOutcome::Refused),
            MenuStatus::Message {
                text: MENU_PRIVATE_NOTE.to_owned(),
                hint: None
            }
        );
    }

    #[test]
    fn the_menu_panel_hangs_under_the_right_pill_and_grows_with_its_rows() {
        let menu = ImportMenu {
            sources: vec![chrome(), ImportSource::Safari],
            ..ImportMenu::default()
        };
        let idle = layout::frame(
            PopMode::Menu,
            menu.host_height(false, false, true),
            1100.0,
            900.0,
        );
        assert!((idle.left + idle.width - (1100.0 - layout::PILL_MENU_RIGHT)).abs() < f64::EPSILON);
        assert!((idle.top - layout::PILL_MENU_TOP).abs() < f64::EPSILON);
        // The quick settings block, then 19 rows, 4 of them separators.
        let body = MENU_QUICK_HEIGHT + 15.0 * layout::MENU_ROW + 4.0 * layout::MENU_SEPARATOR;
        assert!(
            (idle.height - (layout::MENU_HEADER + body + layout::MENU_PAD_BOTTOM)).abs()
                < f64::EPSILON
        );
        let access = ImportMenu {
            status: MenuStatus::NeedsAccess,
            ..menu.clone()
        };
        assert!(access.host_height(false, false, true) > menu.host_height(false, false, true));
        assert!(menu.host_height(true, false, true) > menu.host_height(false, false, true));
        assert_eq!(menu.status_units(false), 0);
        assert_eq!(access.status_units(false), 4);
        assert_eq!(access.status_units(true), 2);
        let narrow = layout::frame(PopMode::Menu, 300, 300.0, 400.0);
        assert!(narrow.left >= 0.0 && narrow.width <= 300.0 - 2.0 * layout::MARGIN);
    }

    #[test]
    fn a_tall_menu_is_capped_by_the_window_and_scrolls() {
        let menu = ImportMenu {
            sources: vec![chrome(), ImportSource::Safari, ImportSource::Firefox],
            ..ImportMenu::default()
        };
        let want = menu.host_height(false, false, true);
        let tall = layout::frame(PopMode::Menu, want, 1100.0, 2000.0);
        assert!(
            (tall.height - (layout::MENU_HEADER + want as f64 + layout::MENU_PAD_BOTTOM)).abs()
                < f64::EPSILON
        );
        // A 500 px window leaves room only for what is under the top offset and the margin.
        let capped = layout::frame(PopMode::Menu, want, 1100.0, 500.0);
        assert!(
            (capped.height - (500.0 - layout::PILL_MENU_TOP - layout::MARGIN)).abs() < f64::EPSILON
        );
        assert!(capped.height < tall.height);
        // A tiny window still shows the header and one row.
        let tiny = layout::frame(PopMode::Menu, want, 1100.0, 100.0);
        assert!(
            (tiny.height - (layout::MENU_HEADER + layout::MENU_ROW + layout::MENU_PAD_BOTTOM))
                .abs()
                < f64::EPSILON
        );
    }
}

#[cfg(test)]
mod group_list_tests {
    use super::*;

    fn tabs(site: &str) -> GroupListKind {
        GroupListKind::Tabs { site: site.into() }
    }

    #[test]
    fn a_second_click_on_the_same_tile_closes_the_list() {
        let open = GroupsPanel::toggled(None, tabs("a.com")).unwrap();
        assert_eq!(open.kind, tabs("a.com"));
        assert_eq!(open.selected, 0);
        assert_eq!(GroupsPanel::toggled(Some(&open), tabs("a.com")), None);
        // Another tile switches the list; the "+N" tile is its own list.
        let other = GroupsPanel::toggled(Some(&open), tabs("b.com")).unwrap();
        assert_eq!(other.kind, tabs("b.com"));
        let hidden = GroupsPanel::toggled(Some(&other), GroupListKind::Hidden).unwrap();
        assert_eq!(
            GroupsPanel::toggled(Some(&hidden), GroupListKind::Hidden),
            None
        );
    }

    #[test]
    fn selection_moves_inside_the_list() {
        assert_eq!(step_selection(0, 1, 3), 1);
        assert_eq!(step_selection(2, 1, 3), 2, "stops at the end");
        assert_eq!(step_selection(0, -1, 3), 0, "stops at the start");
        assert_eq!(step_selection(1, -1, 3), 0);
        assert_eq!(step_selection(5, 0, 0), 0);
        let mut p = GroupsPanel {
            kind: GroupListKind::Hidden,
            selected: 2,
        };
        p.clamp(2);
        assert_eq!(p.selected, 1, "a ✕ removed the last row");
        p.step(-5, 2);
        assert_eq!(p.selected, 0);
        p.clamp(0);
        assert_eq!(p.selected, 0);
    }

    #[test]
    fn the_list_closes_when_it_becomes_empty() {
        assert!(groups_stay_open(1));
        assert!(!groups_stay_open(0));
    }

    #[test]
    fn titles() {
        assert_eq!(groups_title(&tabs("a.com")), "a.com");
        assert_eq!(groups_title(&tabs("")), "New tab");
        assert_eq!(groups_title(&GroupListKind::Hidden), "More sites");
    }

    #[test]
    fn height_grows_with_rows_then_scrolls() {
        use layout::{GROUPS_HEADER, GROUPS_PAD_BOTTOM, GROUPS_ROW, GROUPS_VISIBLE, GROUPS_WIDTH};
        let one = layout::frame(PopMode::Groups, 1, 1100.0, 760.0);
        let three = layout::frame(PopMode::Groups, 3, 1100.0, 760.0);
        assert_eq!(one.height, GROUPS_HEADER + GROUPS_ROW + GROUPS_PAD_BOTTOM);
        assert_eq!(three.height - one.height, 2.0 * GROUPS_ROW);
        let cap = layout::frame(PopMode::Groups, GROUPS_VISIBLE, 1100.0, 760.0);
        let many = layout::frame(PopMode::Groups, 100, 1100.0, 760.0);
        assert_eq!(many.height, cap.height, "long lists scroll");
        assert_eq!(many.width, GROUPS_WIDTH);
        assert_eq!(many.left, (1100.0 - GROUPS_WIDTH) / 2.0);
        assert_eq!(many.top, layout::GROUPS_TOP);
        // An empty list still has room for one row.
        assert_eq!(layout::frame(PopMode::Groups, 0, 1100.0, 760.0), one);
    }

    #[test]
    fn small_windows_cap_the_height_and_width() {
        let small = layout::frame(PopMode::Groups, 30, 300.0, 260.0);
        assert!(small.top + small.height <= 260.0);
        assert_eq!(small.width, 260.0);
        assert_eq!(small.left, 20.0);
    }

    fn shield(host: Option<&str>) -> ShieldInfo {
        ShieldInfo {
            host: host.map(str::to_owned),
            protected: false,
            blocked_page: 12,
            blocked_total: 12_345,
            top: vec![("ads.example".to_owned(), 9), ("t.example".to_owned(), 3)],
            mode: host.map(|_| PrivacyMode::Balanced),
            default_mode: PrivacyMode::Balanced,
            site_override: false,
            inherited_override: false,
        }
    }

    #[test]
    fn shield_counts_have_separators() {
        assert_eq!(count_text(0), "0");
        assert_eq!(count_text(999), "999");
        assert_eq!(count_text(1000), "1 000");
        assert_eq!(count_text(1_234_567), "1 234 567");
    }

    #[test]
    fn shield_view_rows_and_lines() {
        let v = shield_view(Some(&shield(Some("www.news.test"))), false);
        assert_eq!(v.title, "news.test");
        assert_eq!(v.page_line, "Blocked on this page: 12");
        assert_eq!(v.total_line, "Total blocked: 12 345");
        assert_eq!(
            v.domains,
            [
                ShieldDomainRow {
                    domain: "ads.example".into(),
                    count: "9".into()
                },
                ShieldDomainRow {
                    domain: "t.example".into(),
                    count: "3".into()
                }
            ]
        );
        let selected: Vec<_> = v.modes.iter().map(|m| m.selected).collect();
        assert_eq!(selected, [false, true, false]);
        assert!(v.modes.iter().all(|m| m.enabled));
        assert_eq!(v.note, SHIELD_PICK_HINT);
        assert_eq!(
            shield_view(Some(&shield(Some("a.test"))), true).note,
            SHIELD_RELOAD_HINT
        );
    }

    #[test]
    fn shield_view_lists_at_most_five_domains() {
        let mut info = shield(Some("a.test"));
        info.top = (0..9).map(|i| (format!("d{i}.example"), 9 - i)).collect();
        assert_eq!(
            shield_view(Some(&info), false).domains.len(),
            SHIELD_TOP_DOMAINS
        );
    }

    #[test]
    fn shield_view_before_data_has_nothing_enabled() {
        let v = shield_view(None, false);
        assert!(v.modes.iter().all(|m| !m.enabled && !m.selected));
        assert!(v.domains.is_empty());
    }

    #[test]
    fn shield_picker_is_off_without_host_and_in_protected_windows() {
        let none = shield(None);
        assert_eq!(picker_disabled_reason(&none), Some(SHIELD_NO_HOST_NOTE));
        let v = shield_view(Some(&none), false);
        assert!(v.modes.iter().all(|m| !m.enabled && !m.selected));
        assert_eq!(v.title, "This page");
        assert_eq!(v.note, SHIELD_NO_HOST_NOTE);
        assert_eq!(mode_action(&none, PrivacyMode::Off), None);

        let mut room = shield(Some("a.test"));
        room.protected = true;
        assert_eq!(picker_disabled_reason(&room), Some(SHIELD_PROTECTED_NOTE));
        assert_eq!(mode_action(&room, PrivacyMode::Off), None);
        // Counts still show.
        assert_eq!(
            shield_view(Some(&room), false).page_line,
            "Blocked on this page: 12"
        );
        assert_eq!(picker_disabled_reason(&shield(Some("a.test"))), None);
    }

    #[test]
    fn shield_mode_pick_maps_to_commands() {
        let mut info = shield(Some("a.test"));
        // The default mode is already in effect: nothing to do.
        assert_eq!(mode_action(&info, PrivacyMode::Balanced), None);
        assert_eq!(
            mode_action(&info, PrivacyMode::Strict),
            Some(ModeAction::Set(PrivacyMode::Strict))
        );
        assert_eq!(
            mode_action(&info, PrivacyMode::Off),
            Some(ModeAction::Set(PrivacyMode::Off))
        );
        // With an override, picking the default clears it.
        info.mode = Some(PrivacyMode::Off);
        info.site_override = true;
        assert_eq!(
            mode_action(&info, PrivacyMode::Balanced),
            Some(ModeAction::Clear)
        );
        assert_eq!(mode_action(&info, PrivacyMode::Off), None);
        assert_eq!(
            mode_action(&info, PrivacyMode::Strict),
            Some(ModeAction::Set(PrivacyMode::Strict))
        );
        // An override that equals the default is removed by picking it.
        info.mode = Some(PrivacyMode::Balanced);
        assert_eq!(
            mode_action(&info, PrivacyMode::Balanced),
            Some(ModeAction::Clear)
        );
        // A changed default: Strict is the default, so Strict clears.
        let mut strict_default = shield(Some("a.test"));
        strict_default.default_mode = PrivacyMode::Strict;
        strict_default.mode = Some(PrivacyMode::Balanced);
        strict_default.site_override = true;
        assert_eq!(
            mode_action(&strict_default, PrivacyMode::Strict),
            Some(ModeAction::Clear)
        );
        // Only a parent domain has an override: the default is stored for the site.
        let mut inherited = shield(Some("www.a.test"));
        inherited.mode = Some(PrivacyMode::Off);
        inherited.inherited_override = true;
        assert_eq!(
            mode_action(&inherited, PrivacyMode::Balanced),
            Some(ModeAction::Set(PrivacyMode::Balanced))
        );
    }

    #[test]
    fn shield_height_follows_the_domain_rows() {
        let empty = layout::frame(PopMode::Shield, 0, 1100.0, 760.0);
        let one = layout::frame(PopMode::Shield, 1, 1100.0, 760.0);
        let five = layout::frame(PopMode::Shield, SHIELD_TOP_DOMAINS, 1100.0, 760.0);
        let many = layout::frame(PopMode::Shield, 50, 1100.0, 760.0);
        assert_eq!(empty, one, "the empty line takes one row");
        assert!((five.height - one.height - 4.0 * layout::SHIELD_DOMAIN_ROW).abs() < 1e-9);
        assert_eq!(many, five, "at most five domains are listed");
        assert!((one.left + one.width - (1100.0 - layout::PILL_MENU_RIGHT)).abs() < 1e-9);
        assert_eq!(one.top, layout::PILL_MENU_TOP);
        let narrow = layout::frame(PopMode::Shield, 3, 300.0, 400.0);
        assert!(narrow.left >= 0.0 && narrow.left + narrow.width <= 300.0);
    }

    #[test]
    fn the_settings_panel_docks_right_over_the_full_height_below_the_band() {
        let f = layout::settings_frame(1100.0, 760.0);
        assert_eq!(f.width, layout::SETTINGS_WIDTH);
        assert_eq!(f.left + f.width, 1100.0);
        assert_eq!(f.top, crate::CHROME_HEIGHT);
        assert_eq!(f.top + f.height, 760.0);
    }

    #[test]
    fn the_settings_panel_narrows_to_keep_the_page_visible() {
        let capped = layout::settings_frame(700.0, 500.0);
        assert_eq!(capped.width, 380.0);
        assert_eq!(capped.left, layout::SETTINGS_PAGE_MIN);
        // The smallest browser window: the panel keeps its own minimum.
        let smallest = layout::settings_frame(480.0, 360.0);
        assert_eq!(smallest.width, layout::SETTINGS_MIN_WIDTH);
        assert_eq!(smallest.left, 160.0);
        let tiny = layout::settings_frame(200.0, 40.0);
        assert_eq!((tiny.left, tiny.width, tiny.height), (0.0, 200.0, 0.0));
    }

    #[test]
    fn cmd_comma_toggles_the_settings_panel_and_other_windows_take_it_over() {
        for toggle in [false, true] {
            assert_eq!(settings_step(None, &1, toggle), SettingsStep::Open);
            assert_eq!(settings_step(Some(&2), &1, toggle), SettingsStep::Move);
        }
        assert_eq!(settings_step(Some(&1), &1, true), SettingsStep::Close);
        assert_eq!(settings_step(Some(&1), &1, false), SettingsStep::Stay);
    }
}
