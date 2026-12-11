//! Slint-free view-model of the browser chrome.
//!
//! Actions (user input) return the [`Command`]s the caller must send to the
//! application core. State changes come back as [`Update`]s; actions never
//! change the tab list themselves, so the core stays the source of truth.
//!
//! The island shows one tile per SITE group (see [`crate::groups`]), a view
//! over the tab list; clicks on it only produce [`Command::ActivateTab`].

use app_core::ZoomAction;
use engine_api::Favicon;

use crate::find::{self, FindBar};
use crate::groups::{self, TITLE_MIN};
use crate::settings_logic::Section;

/// Tab identifier; task 23 maps it to the core's `TabId`.
pub type TabId = u64;

/// One tab as the core reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabView {
    pub id: TabId,
    pub title: String,
    pub url: String,
    pub loading: bool,
    /// Load progress from 0 to 100 (see `app_core::TabInfo::progress`).
    pub progress: u8,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    /// The page's own icon, once the engine has reported one for this site.
    pub favicon: Option<Favicon>,
    /// Zoom of the tab's site in percent.
    pub zoom: u16,
    /// Result of the tab's search: (matches, selected match).
    pub find: Option<(u32, u32)>,
    /// The tab is pinned: it stays at the start and shows in the pinned pill
    /// (the first `groups::PINNED_CAP` of them; more stay in the island).
    pub pinned: bool,
    /// The user muted the tab.
    pub muted: bool,
    /// The tab's page is in full screen (a video's full-screen button).
    pub fullscreen: bool,
    /// The tab's address has a bookmark (the star is filled).
    pub bookmarked: bool,
    /// The tab is in a protected window, which saves nothing (no bookmarks).
    pub protected: bool,
    /// The page has a login form and saved logins exist for its site: the
    /// key button shows (never true in a protected window).
    pub logins_available: bool,
    /// A login the user just submitted, waiting for "Save" or "Not now".
    /// It never holds the password.
    pub login_offer: Option<LoginOfferView>,
    /// A page of the tab asks for camera, microphone, location or
    /// notifications and waits for the user (never in a protected window).
    pub permission_prompt: Option<PermissionPromptView>,
}

/// What the permission prompt shows: who asks and for what.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionPromptView {
    /// The engine's id of the request; a new id is a new prompt.
    pub request_id: u64,
    /// The requesting origin, like `https://meet.example.com`.
    pub origin: String,
    /// What is asked for, never empty.
    pub kinds: Vec<engine_api::PermissionKind>,
}

/// What the save prompt shows about a submitted login (no password).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginOfferView {
    /// The origin the login was typed on, like `https://www.example.com`.
    pub origin: String,
    /// The user name (may be empty).
    pub username: String,
    /// The user name is already saved with another password.
    pub update: bool,
}

impl TabView {
    /// The title the island shows: trimmed, on one line; a tab without a
    /// title shows its short domain, else "New tab".
    #[must_use]
    pub fn display_title(&self) -> String {
        let one_line = self.title.split_whitespace().collect::<Vec<_>>().join(" ");
        if !one_line.is_empty() {
            return one_line;
        }
        let domain = short_domain(&self.url);
        if domain.is_empty() {
            "New tab".to_owned()
        } else {
            domain
        }
    }

    /// The tile of this tab.
    #[must_use]
    pub fn tile(&self, active: bool) -> IslandTile {
        let domain = short_domain(&self.url);
        let title = self.display_title();
        let letter = domain
            .chars()
            .chain(title.chars())
            .find(|c| c.is_alphanumeric())
            .map_or_else(|| "•".to_owned(), |c| c.to_uppercase().collect());
        // FNV-1a over the site (or the title for pages without one).
        let key = if domain.is_empty() { &title } else { &domain };
        let hash = key.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        });
        #[allow(clippy::cast_possible_truncation)]
        let color = TILE_COLORS[(hash % TILE_COLORS.len() as u64) as usize];
        IslandTile {
            group: 0,
            badge: 0,
            overflow: false,
            title_max: TITLE_MIN,
            letter,
            color,
            favicon: self.favicon.clone(),
            active,
            title: if active { title } else { String::new() },
            domain: if active { domain } else { String::new() },
            muted: false,
        }
    }

    /// A blank, idle tab.
    pub fn blank(id: TabId) -> Self {
        Self {
            id,
            title: "New tab".into(),
            url: String::new(),
            loading: false,
            progress: 0,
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

    /// Whether the star may be used: a web or local file page in a window
    /// that saves things (about:blank, data: pages and protected windows no).
    #[must_use]
    pub fn can_bookmark(&self) -> bool {
        !self.protected
            && ["http://", "https://", "file://"]
                .iter()
                .any(|p| self.url.starts_with(p))
    }
}

/// The address without its `#fragment` (a jump inside the page is no navigation).
fn without_fragment(url: &str) -> &str {
    url.split('#').next().unwrap_or(url)
}

/// The short domain of an address for the island: no scheme, no `www.`, no
/// user info, port, path, query or fragment (`https://www.youtube.com/watch?v=1`
/// gives `youtube.com`). Empty for a blank page and for addresses without a
/// host (`about:blank`, `data:...`).
#[must_use]
pub fn short_domain(url: &str) -> String {
    let url = url.trim();
    let Some((scheme, rest)) = url.split_once("://") else {
        return String::new();
    };
    if scheme.is_empty()
        || !scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
    {
        return String::new();
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or("");
    // A bracketed IPv6 literal keeps its brackets; otherwise cut the port.
    let host = if host_port.starts_with('[') {
        host_port
            .split_once(']')
            .map_or(host_port, |(h, _)| &host_port[..=h.len()])
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host.strip_prefix("www.")
        .map_or(host.clone(), str::to_owned)
}

/// Colors of the letter tiles, shown while a site has no favicon (the engine
/// reports icons after the page loads; some sites have none). The tile of a
/// site always gets the same one.
const TILE_COLORS: [[u8; 3]; 8] = [
    [0xe6, 0x21, 0x17],
    [0x24, 0x29, 0x2f],
    [0xcc, 0x00, 0x00],
    [0x2b, 0x6c, 0xb0],
    [0x2f, 0x85, 0x5a],
    [0xb7, 0x79, 0x1f],
    [0x6b, 0x46, 0xc1],
    [0x0e, 0x74, 0x90],
];

/// A tile in the island: one site group, or the "+N" tile for the groups that
/// did not fit.
#[derive(Debug, Clone, PartialEq)]
pub struct IslandTile {
    /// Index of the group (see [`ViewModel::click_group`]); `usize::MAX` for
    /// the "+N" tile.
    pub group: usize,
    /// Number of tabs in the group; the badge shows when it is 2 or more.
    pub badge: usize,
    /// The "+N" tile (`letter` is then "+N"). A click on it opens the group
    /// list panel with the collapsed groups ([`GroupListKind::Hidden`]).
    pub overflow: bool,
    /// Room for the title text in px (80 to 240); only the active tile has a title.
    pub title_max: f32,
    /// One uppercase letter: the first letter of the site, else of the title.
    pub letter: String,
    pub color: [u8; 3],
    /// The group's site icon; when set the tile shows it instead of the
    /// letter (`color` is then unused).
    pub favicon: Option<Favicon>,
    pub active: bool,
    /// Title shown next to the tile (only the active one shows it).
    pub title: String,
    /// Short domain shown instead of the title while the pointer is over it.
    pub domain: String,
    /// The tab that was muted in this tile (or pill icon) is muted: the
    /// speaker badge shows.
    pub muted: bool,
}

/// Which list the group list panel shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupListKind {
    /// The tabs of one site group (a click on its tile); `site` is the group's key.
    Tabs { site: String },
    /// The groups the "+N" tile collapsed (a click on that tile).
    Hidden,
}

/// One row of the group list panel.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupListRow {
    /// The tab a click on the row activates (a ✕ closes it for a closable row).
    pub tab: TabId,
    /// The tab's title, or the site name for a collapsed group.
    pub title: String,
    /// The tab's short domain (empty for a collapsed group).
    pub subtitle: String,
    /// The letter tile shown while the row has no icon.
    pub letter: String,
    pub color: [u8; 3],
    pub favicon: Option<Favicon>,
    /// The row is the window's active tab.
    pub active: bool,
    /// Tabs of the collapsed group (1 for a tab row).
    pub count: usize,
    /// The row has a ✕ (tab rows only).
    pub closable: bool,
}

/// The name of a site group: its registrable domain, or "Other" for tabs
/// without a host (the blank new tabs).
#[must_use]
pub fn group_name(site: &str) -> String {
    if site.is_empty() {
        "New tab".to_owned()
    } else {
        site.to_owned()
    }
}

/// One site group: its key and its tabs in tab order. The key is the site
/// (registrable domain, see `groups::site_of`; empty for tabs without a
/// host). Tabs shown in the pinned pill belong to no group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub site: String,
    pub tabs: Vec<TabId>,
}

/// The tile letter of a site: the first letter of its registrable domain.
pub(crate) fn site_letter(site: &str) -> String {
    site.chars()
        .find(|c| c.is_alphanumeric())
        .map_or_else(|| "•".to_owned(), |c| c.to_uppercase().collect())
}

/// The tile color of a site (FNV-1a), the same for every tab of the site.
pub(crate) fn color_of(key: &str) -> [u8; 3] {
    let hash = key.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    #[allow(clippy::cast_possible_truncation)]
    let i = (hash % TILE_COLORS.len() as u64) as usize;
    TILE_COLORS[i]
}

/// What the shell asks the application core to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    NewTab,
    /// Open `input` (an address or search words, the same rules as Enter in the
    /// address field) in a NEW tab right after the active one, and show it. The
    /// Launchpad's rows use it, so it never replaces the page you are on.
    OpenInNewTab(String),
    CloseTab(TabId),
    ActivateTab(TabId),
    Navigate {
        tab: TabId,
        input: String,
    },
    Back(TabId),
    Forward(TabId),
    Reload(TabId),
    Stop(TabId),
    /// Search the tab's page (see `BrowserHandle::find`).
    Find {
        tab: TabId,
        text: String,
        forward: bool,
        find_next: bool,
    },
    /// End the tab's search.
    StopFinding(TabId),
    /// Print the tab's page (system print dialog).
    Print(TabId),
    /// Toggle the developer tools of the tab's page (a protected tab does
    /// nothing, decided by the core).
    ToggleDevTools(TabId),
    /// Reopen the most recently closed tab (in this window).
    ReopenClosed,
    /// Reopen that exact closed tab (an entry id of `BrowserHandle::closed_tabs`) in this
    /// window; the new tab page's "Recently closed" rows send it.
    ReopenClosedEntry(u64),
    /// Open a new window (⌘N), or a private one (⌘⇧N).
    NewWindow {
        private: bool,
    },
    /// Close this window with all its tabs (⌘⇧W). The application decides
    /// what that means for the last window (it quits).
    CloseWindow,
    /// Open the settings panel in this window (the dots menu's "All settings…"), on the given
    /// section (the shield popover's "Privacy settings…" asks for [`Section::Privacy`]) or, with
    /// `None`, on the one it shows (the last used one). If the panel is open it switches and takes
    /// the keyboard; from another window it moves here. Handled by the application's window code,
    /// never sent to the core.
    ShowSettings(Option<Section>),
    /// ⌘,: like `ShowSettings(None)`, but closes the panel when it is open in this window
    /// ([`crate::panels::settings_step`]). Never sent to the core.
    ToggleSettings,
    /// Quit the app (the dots menu's "Quit Tower Browser"): the same way as closing the last window
    /// (`quit_app` in `main.rs`: the event loop stops, then the core saves the session and is
    /// joined). Handled by the application's window code, never sent to the core.
    Quit,
    /// Move the tab to this place in the strip.
    MoveTab {
        tab: TabId,
        index: usize,
    },
    /// Pin or unpin the tab.
    SetPinned {
        tab: TabId,
        pinned: bool,
    },
    /// Make the tab's page leave full screen (the window left full screen).
    ExitFullscreen(TabId),
    /// Mute or unmute the tab.
    SetMuted {
        tab: TabId,
        muted: bool,
    },
    /// The star (⌘D): bookmark the tab's page, or remove its bookmark.
    ToggleBookmark(TabId),
    /// "Save" in the save prompt: store the login the tab offered.
    SaveLoginOffer(TabId),
    /// "Not now" in the save prompt: drop the login the tab offered.
    DismissLoginOffer(TabId),
    /// Answer the tab's permission prompt: `allow` grants what the page asked
    /// for, `remember` keeps the decision for the site (see
    /// `BrowserHandle::answer_permission`).
    AnswerPermission {
        tab: TabId,
        allow: bool,
        remember: bool,
    },
    /// Fill saved login `login_id` into the tab's page (the user picked it
    /// from the key button's list).
    FillLogin {
        tab: TabId,
        login_id: i64,
    },
    /// Change the zoom of the tab's site.
    Zoom {
        tab: TabId,
        action: ZoomAction,
    },
}

/// What the application core tells the shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    /// A tab appeared; `activate` makes it the active one.
    TabOpened {
        tab: TabView,
        activate: bool,
    },
    TabClosed(TabId),
    /// Title, url, loading flag, load progress or history flags changed.
    TabChanged(TabView),
    TabActivated(TabId),
    /// The tabs are in another order now (a drag, a pin, a reopened tab);
    /// every tab id, in strip order.
    TabsReordered(Vec<TabId>),
}

/// What the island's tab menu (right-click on a tile) offers: a row of
/// buttons that replaces the island while it is open, so it stays in the band.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TabMenu {
    pub tab: TabId,
    pub pinned: bool,
    pub muted: bool,
}

#[derive(Debug, Default)]
pub struct ViewModel {
    tabs: Vec<TabView>,
    active: Option<TabId>,
    address: String,
    /// True while the user has typed in the address bar and not yet submitted
    /// or switched tab; updates then do not overwrite the text.
    address_edited: bool,
    /// The island shows the address field (click on the title, Cmd+L,
    /// bookmarks shortcut). While it does, updates never replace the text.
    editing: bool,
    /// Fixed order of the site groups (see `groups::sync_order`).
    group_order: Vec<String>,
    /// Tabs by recency of activation, most recent last (a collapsed group's pick activates its last active tab).
    recent: Vec<TabId>,
    /// The find-in-page bar.
    find: FindBar,
    /// The tab the island's menu is open for.
    menu: Option<TabId>,
    /// Commands caused by updates (a tab switch ends a search); the shell sends them.
    pending: Vec<Command>,
}

impl ViewModel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn tabs(&self) -> &[TabView] {
        &self.tabs
    }

    pub fn active_id(&self) -> Option<TabId> {
        self.active
    }

    /// The tab whose page is in full screen, if any (only an active tab can be).
    pub fn fullscreen_tab(&self) -> Option<TabId> {
        self.active_tab().filter(|t| t.fullscreen).map(|t| t.id)
    }

    pub fn active_tab(&self) -> Option<&TabView> {
        let id = self.active?;
        self.tabs.iter().find(|t| t.id == id)
    }

    pub fn address(&self) -> &str {
        &self.address
    }

    /// Whether the island shows the address field.
    pub fn is_editing(&self) -> bool {
        self.editing
    }

    /// The site groups in their fixed order: each with its tabs in tab order.
    pub fn groups(&self) -> Vec<Group> {
        self.group_order
            .iter()
            .map(|site| Group {
                site: site.clone(),
                tabs: self
                    .tabs
                    .iter()
                    .filter(|t| !self.in_pill(t.id) && groups::site_of(&t.url) == *site)
                    .map(|t| t.id)
                    .collect(),
            })
            .collect()
    }

    /// The pinned tabs shown in the pinned pill, in tab order: the first
    /// `groups::PINNED_CAP` pinned tabs.
    pub fn pill_tabs(&self) -> Vec<&TabView> {
        self.tabs
            .iter()
            .filter(|t| t.pinned)
            .take(groups::PINNED_CAP)
            .collect()
    }

    fn in_pill(&self, id: TabId) -> bool {
        self.pill_tabs().iter().any(|t| t.id == id)
    }

    /// One icon of the pinned pill per pinned tab (the pill is absent when
    /// the list is empty). `group` is the icon's index in the pill.
    pub fn pill_tiles(&self) -> Vec<IslandTile> {
        self.pill_tabs()
            .into_iter()
            .enumerate()
            .map(|(i, t)| {
                let mut tile = t.tile(Some(t.id) == self.active);
                let site = groups::site_of(&t.url);
                if !site.is_empty() {
                    tile.letter = site_letter(&site);
                    tile.color = color_of(&site);
                }
                tile.title = String::new();
                tile.domain = String::new();
                tile.muted = t.muted;
                tile.group = i;
                tile
            })
            .collect()
    }

    /// Click on icon `index` of the pinned pill: its tab becomes active.
    pub fn click_pill(&mut self, index: usize) -> Vec<Command> {
        match self.pill_tabs().get(index).map(|t| t.id) {
            Some(id) => self.activate_tab(id),
            None => Vec::new(),
        }
    }

    /// Right-click on icon `index` of the pinned pill: the tab menu.
    pub fn open_pill_menu(&mut self, index: usize) {
        let Some(tab) = self.pill_tabs().get(index).map(|t| t.id) else {
            return;
        };
        self.open_menu_for(tab);
    }

    /// Click on the speaker badge of pill icon `index`: unmutes the tab.
    pub fn pill_unmute(&mut self, index: usize) -> Vec<Command> {
        match self.pill_tabs().get(index) {
            Some(t) if t.muted => vec![Command::SetMuted {
                tab: t.id,
                muted: false,
            }],
            _ => Vec::new(),
        }
    }

    /// The island's tiles for an island whose row has `available` px: one per
    /// site group in fixed order (switching tabs never moves one), the
    /// groups that do not fit as one "+N" tile at the end. The active group's
    /// tile carries the active tab's title.
    pub fn island_tiles(&self, available: f32) -> Vec<IslandTile> {
        let all = self.groups();
        let active_group = self
            .active
            .and_then(|id| all.iter().position(|g| g.tabs.contains(&id)));
        let fit = groups::fit_groups(all.len(), active_group, available);
        let mut tiles: Vec<IslandTile> = fit
            .visible
            .iter()
            .map(|&i| {
                let g = &all[i];
                let is_active = active_group == Some(i);
                let rep = if is_active {
                    self.active_tab()
                } else {
                    self.tabs.iter().find(|t| g.tabs.first() == Some(&t.id))
                };
                let mut tile = rep
                    .map(|t| t.tile(is_active))
                    .unwrap_or_else(|| TabView::blank(0).tile(false));
                let site = rep.map_or_else(String::new, |t| groups::site_of(&t.url));
                if !site.is_empty() {
                    tile.letter = site_letter(&site);
                    tile.color = color_of(&site);
                }
                if let Some(t) = self.muted_tab(g) {
                    tile.muted = t.muted;
                }
                // The active tab's icon when it has one, else the first tab of
                // the group that has one.
                let first_icon = || {
                    g.tabs
                        .iter()
                        .filter_map(|id| self.tabs.iter().find(|t| t.id == *id))
                        .find_map(|t| t.favicon.clone())
                };
                tile.favicon = rep
                    .filter(|_| is_active)
                    .and_then(|t| t.favicon.clone())
                    .or_else(first_icon);
                tile.group = i;
                tile.badge = if g.tabs.len() >= 2 { g.tabs.len() } else { 0 };
                tile.title_max = fit.title_max;
                tile
            })
            .collect();
        if fit.hidden > 0 {
            tiles.push(IslandTile {
                group: usize::MAX,
                badge: 0,
                overflow: true,
                title_max: TITLE_MIN,
                letter: format!("+{}", fit.hidden),
                color: [0, 0, 0],
                favicon: None,
                active: false,
                title: String::new(),
                domain: String::new(),
                muted: false,
            });
        }
        tiles
    }

    /// The tab of a group the speaker badge speaks for: the active tab when
    /// it is muted, else the first muted tab of the group.
    fn muted_tab(&self, g: &Group) -> Option<&TabView> {
        let in_group = || {
            g.tabs
                .iter()
                .filter_map(|id| self.tabs.iter().find(|t| t.id == *id))
        };
        in_group()
            .find(|t| Some(t.id) == self.active && t.muted)
            .or_else(|| in_group().find(|t| t.muted))
    }

    /// The tab a click or menu on group `group` is about: the active tab when
    /// it is in the group, else the one active last, else the first.
    fn group_tab(&self, group: usize) -> Option<TabId> {
        let all = self.groups();
        let g = all.get(group)?;
        self.active
            .filter(|a| g.tabs.contains(a))
            .or_else(|| {
                self.recent
                    .iter()
                    .rev()
                    .find(|id| g.tabs.contains(id))
                    .copied()
            })
            .or_else(|| g.tabs.first().copied())
    }

    /// A pick of group `group` in the "+N" list, or a click on the tile of a
    /// one-tab group ([`ViewModel::group_is_single`]): activates the group's
    /// tab that was active last (else its first tab). Nothing for an unknown
    /// group or when that tab is already the active one. A click on the tile
    /// of a group with two or more tabs does not come here: it opens the
    /// group's tab list ([`ViewModel::group_list_rows`]).
    pub fn click_group(&mut self, group: usize) -> Vec<Command> {
        match self.group_tab(group) {
            Some(id) if Some(id) != self.active => self.activate_tab(id),
            _ => Vec::new(),
        }
    }

    /// Whether group `group` exists and holds exactly one tab. Such a tile
    /// activates its tab directly instead of opening a list.
    pub fn group_is_single(&self, group: usize) -> bool {
        self.groups().get(group).is_some_and(|g| g.tabs.len() == 1)
    }

    /// The site key of group `group`, if it exists.
    pub fn group_site(&self, group: usize) -> Option<String> {
        self.groups().get(group).map(|g| g.site.clone())
    }

    /// The groups the "+N" tile of an island with `available` px collapsed,
    /// as group indexes in group order.
    pub fn hidden_groups(&self, available: f32) -> Vec<usize> {
        let all = self.groups();
        let active_group = self
            .active
            .and_then(|id| all.iter().position(|g| g.tabs.contains(&id)));
        let fit = groups::fit_groups(all.len(), active_group, available);
        (0..all.len())
            .filter(|i| !fit.visible.contains(i))
            .collect()
    }

    /// The rows of the group list panel. `available` is the island's row
    /// width (it decides which groups the "+N" tile holds).
    /// - [`GroupListKind::Tabs`]: the group's tabs in tab order, the active
    ///   one flagged, every row closable. A site without tabs gives no rows.
    /// - [`GroupListKind::Hidden`]: one row per collapsed group (site name,
    ///   tab count), `tab` being the tab a pick activates; not closable.
    pub fn group_list_rows(&self, kind: &GroupListKind, available: f32) -> Vec<GroupListRow> {
        match kind {
            GroupListKind::Tabs { site } => self
                .groups()
                .into_iter()
                .find(|g| g.site == *site)
                .map(|g| {
                    g.tabs
                        .iter()
                        .filter_map(|id| self.tabs.iter().find(|t| t.id == *id))
                        .map(|t| {
                            let tile = t.tile(false);
                            GroupListRow {
                                tab: t.id,
                                title: t.display_title(),
                                subtitle: short_domain(&t.url),
                                letter: tile.letter,
                                color: tile.color,
                                favicon: t.favicon.clone(),
                                active: Some(t.id) == self.active,
                                count: 1,
                                closable: true,
                            }
                        })
                        .collect()
                })
                .unwrap_or_default(),
            GroupListKind::Hidden => {
                let all = self.groups();
                self.hidden_groups(available)
                    .into_iter()
                    .filter_map(|i| {
                        let g = all.get(i)?;
                        let tab = self.group_tab(i)?;
                        let icon = g
                            .tabs
                            .iter()
                            .filter_map(|id| self.tabs.iter().find(|t| t.id == *id))
                            .find_map(|t| t.favicon.clone());
                        Some(GroupListRow {
                            tab,
                            title: group_name(&g.site),
                            subtitle: String::new(),
                            letter: site_letter(&g.site),
                            color: color_of(&g.site),
                            favicon: icon,
                            active: false,
                            count: g.tabs.len(),
                            closable: false,
                        })
                    })
                    .collect()
            }
        }
    }

    pub fn can_go_back(&self) -> bool {
        self.active_tab().is_some_and(|t| t.can_go_back)
    }

    pub fn can_go_forward(&self) -> bool {
        self.active_tab().is_some_and(|t| t.can_go_forward)
    }

    // ---- actions (user input) ----

    pub fn new_tab(&mut self) -> Vec<Command> {
        vec![Command::NewTab]
    }

    /// A row of the search panel (a page, a bookmark, a history entry, the
    /// "go to / search" row or a web suggestion): opens `text` in a new tab after
    /// the active one. Empty text, or a window without a tab, does nothing.
    pub fn open_in_new_tab(&mut self, text: &str) -> Vec<Command> {
        let input = text.trim();
        if input.is_empty() || self.active.is_none() {
            return Vec::new();
        }
        vec![Command::OpenInNewTab(input.to_owned())]
    }

    /// ⌘N (`private` false) or ⌘⇧N: a new window.
    pub fn new_window(&mut self, private: bool) -> Vec<Command> {
        vec![Command::NewWindow { private }]
    }

    /// ⌘⇧W: close this window.
    pub fn close_window(&mut self) -> Vec<Command> {
        vec![Command::CloseWindow]
    }

    /// Closing the last tab also asks for a new blank one, so the window
    /// never shows an empty strip (common browser behaviour).
    pub fn close_tab(&mut self, id: TabId) -> Vec<Command> {
        if !self.tabs.iter().any(|t| t.id == id) {
            return Vec::new();
        }
        let mut cmds = vec![Command::CloseTab(id)];
        if self.tabs.len() == 1 {
            cmds.push(Command::NewTab);
        }
        cmds
    }

    pub fn close_active_tab(&mut self) -> Vec<Command> {
        match self.active {
            Some(id) => self.close_tab(id),
            None => Vec::new(),
        }
    }

    /// ⌘⇧T: reopen the most recently closed tab.
    pub fn reopen_closed(&mut self) -> Vec<Command> {
        vec![Command::ReopenClosed]
    }

    /// A click on the speaker badge of group `group` (shown only while a tab
    /// of the group is muted): unmute that tab.
    pub fn toggle_group_mute(&mut self, group: usize) -> Vec<Command> {
        let all = self.groups();
        let Some(g) = all.get(group) else {
            return Vec::new();
        };
        match self.muted_tab(g) {
            Some(t) => vec![Command::SetMuted {
                tab: t.id,
                muted: false,
            }],
            None => Vec::new(),
        }
    }

    /// A drag of the tile of group `group` by `steps` tiles (negative: to the
    /// left). The group order changes at once; the tabs follow in the core
    /// (the returned moves) so the order survives a restart. The tabs of the
    /// pinned pill stay first.
    pub fn move_group(&mut self, group: usize, steps: i32) -> Vec<Command> {
        let len = self.group_order.len();
        if group >= len || steps == 0 {
            return Vec::new();
        }
        let target = i64::try_from(group).unwrap_or(0) + i64::from(steps);
        let target = usize::try_from(target.max(0)).unwrap_or(0).min(len - 1);
        if target == group {
            return Vec::new();
        }
        let key = self.group_order.remove(group);
        self.group_order.insert(target, key);
        // The tab order that matches the groups: each group's tabs together.
        let mut wanted: Vec<TabId> = self.pill_tabs().iter().map(|t| t.id).collect();
        wanted.extend(self.groups().into_iter().flat_map(|g| g.tabs));
        let mut current: Vec<TabId> = self.tabs.iter().map(|t| t.id).collect();
        let mut cmds = Vec::new();
        for (index, id) in wanted.iter().enumerate() {
            if current.get(index) == Some(id) {
                continue;
            }
            if let Some(from) = current.iter().position(|t| t == id) {
                current.remove(from);
                current.insert(index, *id);
                cmds.push(Command::MoveTab { tab: *id, index });
            }
        }
        let by_id: Vec<TabView> = current
            .iter()
            .filter_map(|id| self.tabs.iter().find(|t| t.id == *id).cloned())
            .collect();
        self.tabs = by_id;
        cmds
    }

    /// Pins the tab at `index` of the strip (a test option uses it).
    pub fn pin_tab_at(&mut self, index: usize) -> Vec<Command> {
        match self.tabs.get(index) {
            Some(t) if !t.pinned => vec![Command::SetPinned {
                tab: t.id,
                pinned: true,
            }],
            _ => Vec::new(),
        }
    }

    // ---- the island's tab menu ----

    /// Right-click on the tile of group `group`: the menu opens for that
    /// group's tab (it replaces the island's row, like the find bar).
    pub fn open_menu(&mut self, group: usize) {
        if let Some(tab) = self.group_tab(group) {
            self.open_menu_for(tab);
        }
    }

    fn open_menu_for(&mut self, tab: TabId) {
        self.end_edit();
        let closed = self.find.close();
        self.pending.extend(closed);
        self.menu = Some(tab);
    }

    pub fn close_menu(&mut self) {
        self.menu = None;
    }

    /// The open menu and the state of its tab.
    pub fn menu(&self) -> Option<TabMenu> {
        let tab = self.tabs.iter().find(|t| Some(t.id) == self.menu)?;
        Some(TabMenu {
            tab: tab.id,
            pinned: tab.pinned,
            muted: tab.muted,
        })
    }

    /// "Pin tab" / "Unpin tab" in the menu.
    pub fn menu_pin(&mut self) -> Vec<Command> {
        let menu = self.menu();
        self.menu = None;
        menu.map_or_else(Vec::new, |m| {
            vec![Command::SetPinned {
                tab: m.tab,
                pinned: !m.pinned,
            }]
        })
    }

    /// "Mute tab" / "Unmute tab" in the menu.
    pub fn menu_mute(&mut self) -> Vec<Command> {
        let menu = self.menu();
        self.menu = None;
        menu.map_or_else(Vec::new, |m| {
            vec![Command::SetMuted {
                tab: m.tab,
                muted: !m.muted,
            }]
        })
    }

    /// "Close tab" in the menu.
    pub fn menu_close(&mut self) -> Vec<Command> {
        let tab = self.menu().map(|m| m.tab);
        self.menu = None;
        tab.map_or_else(Vec::new, |id| self.close_tab(id))
    }

    pub fn activate_tab(&mut self, id: TabId) -> Vec<Command> {
        if self.active == Some(id) || !self.tabs.iter().any(|t| t.id == id) {
            return Vec::new();
        }
        vec![Command::ActivateTab(id)]
    }

    /// Opens the address field with the full address of the active tab (the
    /// field selects all of it). Does nothing without a tab.
    pub fn begin_edit(&mut self) {
        let Some(url) = self.active_tab().map(|t| t.url.clone()) else {
            return;
        };
        // The island shows either the address field or the find bar.
        let closed = self.find.close();
        self.pending.extend(closed);
        self.menu = None;
        self.editing = true;
        self.address_edited = false;
        self.address = url;
    }

    /// Back to the title (Esc or focus loss): the typed text is dropped and
    /// the address shows the page again.
    pub fn end_edit(&mut self) {
        if !self.editing {
            return;
        }
        self.editing = false;
        self.address_edited = false;
        self.address = self.active_tab().map(|t| t.url.clone()).unwrap_or_default();
    }

    /// The user typed in the address bar.
    pub fn edit_address(&mut self, text: &str) {
        self.address = text.to_owned();
        self.address_edited = true;
    }

    /// Enter in the address bar. Empty input does nothing.
    pub fn submit_address(&mut self, text: &str) -> Vec<Command> {
        let input = text.trim();
        let Some(tab) = self.active else {
            return Vec::new();
        };
        if input.is_empty() {
            return Vec::new();
        }
        self.address = text.to_owned();
        self.address_edited = false;
        self.editing = false;
        vec![Command::Navigate {
            tab,
            input: input.to_owned(),
        }]
    }

    // ---- find in page ----

    /// ⌘F: the bar opens for the active tab (it replaces the address field).
    pub fn open_find(&mut self) -> Vec<Command> {
        let Some(tab) = self.active else {
            return Vec::new();
        };
        self.end_edit();
        self.find.open(tab)
    }

    /// The user typed in the bar.
    pub fn edit_find(&mut self, text: &str) -> Vec<Command> {
        self.find.edit(text)
    }

    /// Enter / ⌘G, or with `forward` false Shift+Enter / ⇧⌘G.
    pub fn find_step(&mut self, forward: bool) -> Vec<Command> {
        self.find.step(forward)
    }

    /// Esc or ✕.
    pub fn close_find(&mut self) -> Vec<Command> {
        self.find.close()
    }

    pub fn is_finding(&self) -> bool {
        self.find.is_open()
    }

    pub fn find_text(&self) -> &str {
        self.find.text()
    }

    /// "3 of 12", "No results" or empty for the active tab's search.
    pub fn find_status(&self) -> String {
        find::status_text(self.find.text(), self.active_tab().and_then(|t| t.find))
    }

    // ---- print ----

    /// ⌘P: print the active tab.
    pub fn print(&mut self) -> Vec<Command> {
        match self.active {
            Some(tab) => vec![Command::Print(tab)],
            None => Vec::new(),
        }
    }

    // ---- developer tools ----

    /// ⌘⌥I, ⌘⌥J or the dots menu's "Developer tools": toggle the developer tools of the
    /// active tab. A protected tab is refused by the core (and the menu row is disabled there).
    pub fn toggle_dev_tools(&mut self) -> Vec<Command> {
        match self.active {
            Some(tab) => vec![Command::ToggleDevTools(tab)],
            None => Vec::new(),
        }
    }

    // ---- bookmarks ----

    /// ⌘D or a click on the star: bookmarks the active page, or removes its
    /// bookmark. Nothing for a page that cannot be bookmarked.
    pub fn toggle_bookmark(&mut self) -> Vec<Command> {
        match self.active_tab() {
            Some(tab) if tab.can_bookmark() => vec![Command::ToggleBookmark(tab.id)],
            _ => Vec::new(),
        }
    }

    /// Whether the active page is bookmarked (the star is filled).
    pub fn is_bookmarked(&self) -> bool {
        self.active_tab().is_some_and(|t| t.bookmarked)
    }

    /// Whether the star of the active page is usable.
    pub fn can_bookmark(&self) -> bool {
        self.active_tab().is_some_and(TabView::can_bookmark)
    }

    // ---- saved logins ----

    /// Whether the key button shows in the address field: the active page has
    /// a login form and saved logins (see `panels::key_button_visible`).
    pub fn login_key_visible(&self) -> bool {
        self.active_tab()
            .is_some_and(|t| crate::panels::key_button_visible(t.logins_available, t.protected))
    }

    /// The active tab and the login it offers to save, if any.
    pub fn login_offer(&self) -> Option<(TabId, &LoginOfferView)> {
        self.active_tab()
            .and_then(|t| t.login_offer.as_ref().map(|o| (t.id, o)))
    }

    /// The active tab and the permission prompt it shows, if any.
    pub fn permission_prompt(&self) -> Option<(TabId, &PermissionPromptView)> {
        self.active_tab()
            .and_then(|t| t.permission_prompt.as_ref().map(|p| (t.id, p)))
    }

    /// The active tab and its address, when the key button may list logins.
    pub fn login_list_target(&self) -> Option<(TabId, String)> {
        self.active_tab()
            .filter(|t| crate::panels::key_button_visible(t.logins_available, t.protected))
            .map(|t| (t.id, t.url.clone()))
    }

    // ---- zoom ----

    pub fn zoom(&mut self, action: ZoomAction) -> Vec<Command> {
        match self.active {
            Some(tab) => vec![Command::Zoom { tab, action }],
            None => Vec::new(),
        }
    }

    /// Zoom of the active tab's site in percent (100 without a tab).
    pub fn zoom_percent(&self) -> u16 {
        self.active_tab().map_or(100, |t| t.zoom)
    }

    /// Commands that updates caused since the last call.
    pub fn take_pending(&mut self) -> Vec<Command> {
        std::mem::take(&mut self.pending)
    }

    pub fn back(&mut self) -> Vec<Command> {
        match self.active_tab() {
            Some(t) if t.can_go_back => vec![Command::Back(t.id)],
            _ => Vec::new(),
        }
    }

    pub fn forward(&mut self) -> Vec<Command> {
        match self.active_tab() {
            Some(t) if t.can_go_forward => vec![Command::Forward(t.id)],
            _ => Vec::new(),
        }
    }

    pub fn reload(&mut self) -> Vec<Command> {
        match self.active {
            Some(id) => vec![Command::Reload(id)],
            None => Vec::new(),
        }
    }

    /// Whether the active tab is loading (the reload button shows "stop").
    pub fn is_loading(&self) -> bool {
        self.active_tab().is_some_and(|t| t.loading)
    }

    /// The active tab's load progress from 0 to 100 (0 without an active tab).
    pub fn load_progress(&self) -> u8 {
        self.active_tab().map_or(0, |t| t.progress)
    }

    /// Whether the page-load bar may show: the active tab has a page (not a
    /// blank tab) and is not in full screen.
    pub fn load_bar_on(&self) -> bool {
        self.active_tab()
            .is_some_and(|t| !t.url.is_empty() && !t.fullscreen)
    }

    /// Stops the active tab's load; does nothing when it is not loading.
    pub fn stop(&mut self) -> Vec<Command> {
        match self.active_tab() {
            Some(t) if t.loading => vec![Command::Stop(t.id)],
            _ => Vec::new(),
        }
    }

    /// The reload button: stop while the page loads, else reload.
    pub fn reload_or_stop(&mut self) -> Vec<Command> {
        if self.is_loading() {
            self.stop()
        } else {
            self.reload()
        }
    }

    // ---- updates (from the core) ----

    pub fn apply(&mut self, update: Update) {
        self.apply_update(update);
        let sites: Vec<String> = self
            .tabs
            .iter()
            .filter(|t| !self.in_pill(t.id))
            .map(|t| groups::site_of(&t.url))
            .collect();
        groups::sync_order(&mut self.group_order, &sites);
    }

    fn apply_update(&mut self, update: Update) {
        match update {
            Update::TabOpened { tab, activate } => {
                let id = tab.id;
                match self.tabs.iter_mut().find(|t| t.id == id) {
                    Some(existing) => *existing = tab,
                    None => self.tabs.push(tab),
                }
                if activate || self.active.is_none() {
                    self.set_active(id);
                }
            }
            Update::TabClosed(id) => {
                let Some(pos) = self.tabs.iter().position(|t| t.id == id) else {
                    return;
                };
                self.tabs.remove(pos);
                self.recent.retain(|t| *t != id);
                if self.find.tab() == Some(id) {
                    let _ = self.find.close();
                }
                if self.active == Some(id) {
                    // Prefer the tab that took the closed one's place, else the last.
                    let next = self.tabs.get(pos).or(self.tabs.last()).map(|t| t.id);
                    match next {
                        Some(n) => self.set_active(n),
                        None => {
                            self.active = None;
                            self.address.clear();
                            self.address_edited = false;
                            self.editing = false;
                        }
                    }
                }
            }
            Update::TabChanged(tab) => {
                let id = tab.id;
                if let Some(existing) = self.tabs.iter_mut().find(|t| t.id == id) {
                    // Navigating the searched page ends the search.
                    if self.find.tab() == Some(id)
                        && without_fragment(&existing.url) != without_fragment(&tab.url)
                    {
                        let closed = self.find.close();
                        self.pending.extend(closed);
                    }
                    *existing = tab;
                    if self.active == Some(id) && !self.address_edited && !self.editing {
                        self.address = existing.url.clone();
                    }
                }
            }
            Update::TabActivated(id) => {
                if self.tabs.iter().any(|t| t.id == id) {
                    self.set_active(id);
                }
            }
            Update::TabsReordered(order) => {
                let mut old = std::mem::take(&mut self.tabs);
                for id in order {
                    if let Some(pos) = old.iter().position(|t| t.id == id) {
                        self.tabs.push(old.remove(pos));
                    }
                }
                // A tab the core did not list yet stays, at the end.
                self.tabs.extend(old);
            }
        }
        if self.menu.is_some() && self.menu().is_none() {
            self.menu = None;
        }
    }

    fn set_active(&mut self, id: TabId) {
        let changed = self.active != Some(id);
        self.active = Some(id);
        self.recent.retain(|t| *t != id);
        self.recent.push(id);
        if changed {
            // A tab switch closes the bar and ends that tab's search.
            let closed = self.find.close();
            self.pending.extend(closed);
            self.editing = false;
            self.address_edited = false;
            self.menu = None;
            self.address = self.active_tab().map(|t| t.url.clone()).unwrap_or_default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(id: TabId, url: &str) -> TabView {
        TabView {
            url: url.into(),
            ..TabView::blank(id)
        }
    }

    fn open(vm: &mut ViewModel, id: TabId, url: &str, activate: bool) {
        vm.apply(Update::TabOpened {
            tab: tab(id, url),
            activate,
        });
    }

    #[test]
    fn first_tab_becomes_active_and_fills_address() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.test/", false);
        assert_eq!(vm.active_id(), Some(1));
        assert_eq!(vm.address(), "https://a.test/");
    }

    #[test]
    fn opened_tab_activates_only_when_asked() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.test/", true);
        open(&mut vm, 2, "https://b.test/", false);
        assert_eq!(vm.active_id(), Some(1));
        open(&mut vm, 3, "https://c.test/", true);
        assert_eq!(vm.active_id(), Some(3));
        assert_eq!(vm.address(), "https://c.test/");
        assert_eq!(vm.tabs().len(), 3);
    }

    #[test]
    fn open_in_new_tab_needs_text_and_a_tab() {
        let mut vm = ViewModel::new();
        assert!(vm.open_in_new_tab("rust").is_empty(), "no tab: nothing");
        open(&mut vm, 1, "https://a.test/", true);
        assert!(vm.open_in_new_tab("  ").is_empty());
        assert_eq!(
            vm.open_in_new_tab("  rust lang "),
            vec![Command::OpenInNewTab("rust lang".to_owned())]
        );
        // The current tab and its address are left alone.
        assert_eq!(vm.active_id(), Some(1));
        assert_eq!(vm.address(), "https://a.test/");
    }

    #[test]
    fn new_tab_emits_command_without_changing_state() {
        let mut vm = ViewModel::new();
        assert_eq!(vm.new_tab(), vec![Command::NewTab]);
        assert!(vm.tabs().is_empty());
    }

    #[test]
    fn closing_one_of_many_emits_only_close() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "", true);
        open(&mut vm, 2, "", false);
        assert_eq!(vm.close_tab(2), vec![Command::CloseTab(2)]);
        assert_eq!(vm.close_active_tab(), vec![Command::CloseTab(1)]);
    }

    #[test]
    fn closing_last_tab_also_requests_a_new_one() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "", true);
        assert_eq!(vm.close_tab(1), vec![Command::CloseTab(1), Command::NewTab]);
    }

    #[test]
    fn closing_unknown_tab_or_with_no_tabs_is_a_noop() {
        let mut vm = ViewModel::new();
        assert!(vm.close_tab(9).is_empty());
        assert!(vm.close_active_tab().is_empty());
        open(&mut vm, 1, "", true);
        assert!(vm.close_tab(9).is_empty());
    }

    #[test]
    fn tab_closed_activates_neighbour() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.test/", true);
        open(&mut vm, 2, "https://b.test/", false);
        open(&mut vm, 3, "https://c.test/", false);
        vm.apply(Update::TabActivated(2));
        vm.apply(Update::TabClosed(2));
        assert_eq!(vm.active_id(), Some(3));
        vm.apply(Update::TabClosed(3));
        assert_eq!(vm.active_id(), Some(1));
        assert_eq!(vm.address(), "https://a.test/");
    }

    #[test]
    fn closing_inactive_tab_keeps_active_and_address() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.test/", true);
        open(&mut vm, 2, "https://b.test/", false);
        vm.apply(Update::TabClosed(2));
        assert_eq!(vm.active_id(), Some(1));
        assert_eq!(vm.address(), "https://a.test/");
    }

    #[test]
    fn closing_all_tabs_clears_active_and_address() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.test/", true);
        vm.apply(Update::TabClosed(1));
        assert_eq!(vm.active_id(), None);
        assert_eq!(vm.address(), "");
        assert!(!vm.can_go_back());
    }

    #[test]
    fn activate_emits_command_only_for_other_known_tab() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "", true);
        open(&mut vm, 2, "", false);
        assert!(vm.activate_tab(1).is_empty());
        assert!(vm.activate_tab(9).is_empty());
        assert_eq!(vm.activate_tab(2), vec![Command::ActivateTab(2)]);
    }

    #[test]
    fn submit_navigates_active_tab_with_trimmed_input() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.test/", true);
        vm.edit_address("  rust lang ");
        assert_eq!(
            vm.submit_address("  rust lang "),
            vec![Command::Navigate {
                tab: 1,
                input: "rust lang".into()
            }]
        );
    }

    #[test]
    fn submit_empty_or_without_tab_does_nothing() {
        let mut vm = ViewModel::new();
        assert!(vm.submit_address("x").is_empty());
        open(&mut vm, 1, "", true);
        assert!(vm.submit_address("   ").is_empty());
    }

    #[test]
    fn typing_is_not_overwritten_by_updates_until_submit() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.test/", true);
        vm.edit_address("https://typed");
        let mut t = tab(1, "https://a.test/next");
        t.loading = true;
        vm.apply(Update::TabChanged(t.clone()));
        assert_eq!(vm.address(), "https://typed");
        vm.submit_address("https://typed");
        t.url = "https://typed/".into();
        vm.apply(Update::TabChanged(t));
        assert_eq!(vm.address(), "https://typed/");
    }

    #[test]
    fn switching_tab_resets_edited_address() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.test/", true);
        open(&mut vm, 2, "https://b.test/", false);
        vm.edit_address("half typed");
        vm.apply(Update::TabActivated(2));
        assert_eq!(vm.address(), "https://b.test/");
    }

    #[test]
    fn back_forward_follow_flags_of_active_tab() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "", true);
        assert!(!vm.can_go_back() && !vm.can_go_forward());
        assert!(vm.back().is_empty() && vm.forward().is_empty());
        let mut t = tab(1, "https://a.test/");
        t.can_go_back = true;
        vm.apply(Update::TabChanged(t.clone()));
        assert!(vm.can_go_back());
        assert_eq!(vm.back(), vec![Command::Back(1)]);
        assert!(vm.forward().is_empty());
        t.can_go_forward = true;
        vm.apply(Update::TabChanged(t));
        assert_eq!(vm.forward(), vec![Command::Forward(1)]);
    }

    #[test]
    fn flags_of_inactive_tab_do_not_enable_buttons() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "", true);
        let mut t = tab(2, "");
        t.can_go_back = true;
        vm.apply(Update::TabOpened {
            tab: t,
            activate: false,
        });
        assert!(!vm.can_go_back());
    }

    #[test]
    fn reload_targets_active_tab() {
        let mut vm = ViewModel::new();
        assert!(vm.reload().is_empty());
        open(&mut vm, 4, "", true);
        assert_eq!(vm.reload(), vec![Command::Reload(4)]);
    }

    #[test]
    fn load_progress_follows_the_active_tab() {
        let mut vm = ViewModel::new();
        assert_eq!(vm.load_progress(), 0);
        assert!(!vm.load_bar_on());
        open(&mut vm, 4, "https://a.test/", true);
        let mut a = tab(4, "https://a.test/");
        a.loading = true;
        a.progress = 40;
        vm.apply(Update::TabChanged(a));
        assert_eq!(vm.load_progress(), 40);
        assert!(vm.load_bar_on());
        // Another tab loading in the background does not touch the bar.
        let mut b = tab(5, "https://b.test/");
        b.loading = true;
        b.progress = 90;
        vm.apply(Update::TabOpened {
            tab: b,
            activate: false,
        });
        assert_eq!(vm.load_progress(), 40);
        // Switching shows that tab's progress at once.
        vm.apply(Update::TabActivated(5));
        assert_eq!(vm.load_progress(), 90);
        vm.apply(Update::TabActivated(4));
        assert_eq!(vm.load_progress(), 40);
    }

    #[test]
    fn load_bar_is_off_for_blank_and_full_screen_tabs() {
        let mut vm = ViewModel::new();
        open(&mut vm, 4, "", true);
        assert!(!vm.load_bar_on());
        let mut t = tab(4, "https://a.test/");
        vm.apply(Update::TabChanged(t.clone()));
        assert!(vm.load_bar_on());
        t.fullscreen = true;
        vm.apply(Update::TabChanged(t));
        assert!(!vm.load_bar_on());
    }

    #[test]
    fn reload_button_is_stop_while_the_page_loads() {
        let mut vm = ViewModel::new();
        assert!(!vm.is_loading() && vm.stop().is_empty() && vm.reload_or_stop().is_empty());
        open(&mut vm, 4, "https://a.test/", true);
        // Idle: the button reloads, stop does nothing.
        assert!(!vm.is_loading());
        assert!(vm.stop().is_empty());
        assert_eq!(vm.reload_or_stop(), vec![Command::Reload(4)]);
        // Loading: the same button stops.
        let mut t = tab(4, "https://a.test/");
        t.loading = true;
        vm.apply(Update::TabChanged(t.clone()));
        assert!(vm.is_loading());
        assert_eq!(vm.reload_or_stop(), vec![Command::Stop(4)]);
        // The shortcut path (plain reload) is unchanged.
        assert_eq!(vm.reload(), vec![Command::Reload(4)]);
        // Only the ACTIVE tab counts.
        t.loading = false;
        vm.apply(Update::TabChanged(t));
        let mut other = tab(5, "https://b.test/");
        other.loading = true;
        vm.apply(Update::TabOpened {
            tab: other,
            activate: false,
        });
        assert!(!vm.is_loading());
    }

    #[test]
    fn failed_site_keeps_its_address_and_shows_the_site() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://old.test/", true);
        // The core reports a failed load: failed URL, host as the title.
        let mut t = tab(1, "https://does-not-exist.invalid/");
        t.title = "does-not-exist.invalid".into();
        vm.apply(Update::TabChanged(t));
        vm.begin_edit();
        assert_eq!(vm.address(), "https://does-not-exist.invalid/");
        vm.end_edit();
        let tiles = vm.island_tiles(400.0);
        let tile = tiles.iter().find(|t| t.active).unwrap();
        assert_eq!(tile.title, "does-not-exist.invalid");
        assert_eq!(tile.domain, "does-not-exist.invalid");
        assert!(!tile.domain.starts_with("data"));
    }

    #[test]
    fn changes_for_unknown_tab_are_ignored() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.test/", true);
        vm.apply(Update::TabChanged(tab(9, "https://x.test/")));
        vm.apply(Update::TabActivated(9));
        vm.apply(Update::TabClosed(9));
        assert_eq!(vm.tabs().len(), 1);
        assert_eq!(vm.active_id(), Some(1));
    }

    #[test]
    fn short_domain_strips_scheme_www_port_and_path() {
        assert_eq!(
            short_domain("https://www.youtube.com/watch?v=1"),
            "youtube.com"
        );
        assert_eq!(short_domain("http://Example.COM:8080/a#b"), "example.com");
        assert_eq!(short_domain("https://user:pw@docs.rs/x"), "docs.rs");
        assert_eq!(short_domain("https://www.rust-lang.org"), "rust-lang.org");
        assert_eq!(
            short_domain("https://m.www.example.com/"),
            "m.www.example.com"
        );
        assert_eq!(short_domain("https://example.com./"), "example.com");
        assert_eq!(short_domain("http://127.0.0.1:3000/x"), "127.0.0.1");
        assert_eq!(short_domain("http://[::1]:80/"), "[::1]");
    }

    #[test]
    fn short_domain_is_empty_without_a_host() {
        for url in [
            "",
            "   ",
            "about:blank",
            "data:text/plain,hi",
            "not a url",
            "://x",
        ] {
            assert_eq!(short_domain(url), "", "{url:?}");
        }
    }

    #[test]
    fn display_title_rules() {
        let mut t = tab(1, "https://www.youtube.com/");
        t.title = "  YouTube \n – Ana\tsayfa ".into();
        assert_eq!(t.display_title(), "YouTube – Ana sayfa");
        t.title = "   ".into();
        assert_eq!(t.display_title(), "youtube.com");
        let mut blank = TabView::blank(2);
        blank.title = String::new();
        assert_eq!(blank.display_title(), "New tab");
    }

    const WIDE: f32 = 443.0;

    fn open_titled(vm: &mut ViewModel, id: TabId, url: &str, title: &str, activate: bool) {
        let mut t = tab(id, url);
        t.title = title.into();
        vm.apply(Update::TabOpened { tab: t, activate });
    }

    fn letters(tiles: &[IslandTile]) -> Vec<&str> {
        tiles.iter().map(|t| t.letter.as_str()).collect()
    }

    #[test]
    fn tiles_follow_group_order_and_only_the_active_one_has_a_title() {
        let mut vm = ViewModel::new();
        open_titled(&mut vm, 1, "https://www.youtube.com/", "YouTube", false);
        open_titled(&mut vm, 2, "https://github.com/x", "GitHub", true);
        open_titled(&mut vm, 3, "https://example.com/", "Example Domain", false);
        let tiles = vm.island_tiles(WIDE);
        assert_eq!(letters(&tiles), ["Y", "G", "E"]);
        assert_eq!(tiles.iter().map(|t| t.group).collect::<Vec<_>>(), [0, 1, 2]);
        assert_eq!(
            tiles.iter().map(|t| t.active).collect::<Vec<_>>(),
            [false, true, false]
        );
        assert_eq!(tiles[1].title, "GitHub");
        assert_eq!(tiles[1].domain, "github.com");
        assert!(tiles[0].title.is_empty() && tiles[2].domain.is_empty());
        // Switching the tab changes who has the title, not the order.
        vm.apply(Update::TabActivated(3));
        let tiles = vm.island_tiles(WIDE);
        assert_eq!(letters(&tiles), ["Y", "G", "E"]);
        assert_eq!(tiles[2].title, "Example Domain");
        assert!(tiles[1].title.is_empty());
        // The same site always gets the same color.
        assert_eq!(
            tab(9, "https://github.com/y").tile(false).color,
            tiles[1].color
        );
    }

    #[test]
    fn tabs_of_one_site_form_one_group_with_a_badge_from_two() {
        let mut vm = ViewModel::new();
        open_titled(&mut vm, 1, "https://en.wikipedia.org/wiki/A", "A", false);
        open_titled(&mut vm, 2, "https://www.rust-lang.org/", "Rust", false);
        open_titled(&mut vm, 3, "https://tr.wikipedia.org/wiki/B", "B", true);
        open_titled(&mut vm, 4, "https://de.wikipedia.org/wiki/C", "C", false);
        open_titled(&mut vm, 5, "https://example.com/", "Example", false);
        let tiles = vm.island_tiles(WIDE);
        assert_eq!(letters(&tiles), ["W", "R", "E"]);
        assert_eq!(
            tiles.iter().map(|t| t.badge).collect::<Vec<_>>(),
            [3, 0, 0],
            "a single tab is a group without a badge"
        );
        // The active group's tile carries the active tab's title.
        assert!(tiles[0].active && tiles[0].title == "B");
        assert!(tiles[1].title.is_empty() && tiles[2].title.is_empty());
        assert_eq!(vm.groups()[0].tabs, [1, 3, 4]);
        // Same site, same color for every tab of the group.
        assert_eq!(tiles[0].color, color_of("wikipedia.org"));
    }

    #[test]
    fn one_tab_group_is_single_and_click_activates_its_tab() {
        let mut vm = ViewModel::new();
        open_titled(&mut vm, 1, "https://en.wikipedia.org/wiki/A", "A", true);
        open_titled(&mut vm, 2, "https://www.rust-lang.org/", "Rust", false);
        assert!(vm.group_is_single(1));
        assert_eq!(vm.click_group(1), vec![Command::ActivateTab(2)]);
        assert!(!vm.group_is_single(9), "an unknown group is not single");
    }

    #[test]
    fn two_tab_group_is_not_single() {
        let mut vm = ViewModel::new();
        open_titled(&mut vm, 1, "https://en.wikipedia.org/wiki/A", "A", true);
        open_titled(&mut vm, 2, "https://tr.wikipedia.org/wiki/B", "B", false);
        assert!(!vm.group_is_single(0));
    }

    fn icon(n: u8) -> Favicon {
        Favicon::new(1, 1, vec![n, n, n, 255]).unwrap()
    }

    fn with_icon(id: TabId, url: &str, n: u8) -> TabView {
        TabView {
            favicon: Some(icon(n)),
            ..tab(id, url)
        }
    }

    #[test]
    fn a_group_tile_shows_the_favicon_of_the_active_tab_else_the_first_that_has_one() {
        let mut vm = ViewModel::new();
        open_titled(&mut vm, 1, "https://en.wikipedia.org/", "a", true);
        open_titled(&mut vm, 2, "https://de.wikipedia.org/", "b", false);
        open_titled(&mut vm, 3, "https://github.com/", "c", false);
        // No icon anywhere: letter tiles, as before.
        assert!(vm.island_tiles(WIDE).iter().all(|t| t.favicon.is_none()));
        // Only the second tab of the group has one: the group shows it, even
        // while the first tab is active.
        vm.apply(Update::TabChanged(with_icon(
            2,
            "https://de.wikipedia.org/",
            2,
        )));
        let tiles = vm.island_tiles(WIDE);
        assert_eq!(tiles[0].favicon, Some(icon(2)));
        assert_eq!(tiles[1].favicon, None);
        // The active tab's own icon wins over the other tab's.
        vm.apply(Update::TabChanged(with_icon(
            1,
            "https://en.wikipedia.org/",
            1,
        )));
        assert_eq!(vm.island_tiles(WIDE)[0].favicon, Some(icon(1)));
        // Not active: the first tab in the group order that has one.
        vm.apply(Update::TabActivated(3));
        assert_eq!(vm.island_tiles(WIDE)[0].favicon, Some(icon(1)));
        // The "+N" tile never has an icon.
        let narrow = vm.island_tiles(60.0);
        assert!(
            narrow
                .last()
                .is_some_and(|t| t.overflow && t.favicon.is_none())
        );
    }

    #[test]
    fn group_order_is_fixed_and_navigation_moves_a_tab_between_groups() {
        let mut vm = ViewModel::new();
        open_titled(&mut vm, 1, "https://a.com/", "a", true);
        open_titled(&mut vm, 2, "https://b.com/", "b", false);
        open_titled(&mut vm, 3, "https://c.com/", "c", false);
        let sites = |vm: &ViewModel| vm.groups().into_iter().map(|g| g.site).collect::<Vec<_>>();
        assert_eq!(sites(&vm), ["a.com", "b.com", "c.com"]);
        for id in [3, 2, 3, 1] {
            vm.apply(Update::TabActivated(id));
            assert_eq!(sites(&vm), ["a.com", "b.com", "c.com"]);
        }
        // Tab 1 navigates to the site of tab 3: its group goes away, tab 3's
        // group keeps its place with two tabs.
        vm.apply(Update::TabChanged(tab(1, "https://www.c.com/x")));
        assert_eq!(sites(&vm), ["b.com", "c.com"]);
        assert_eq!(vm.groups()[1].tabs, [1, 3]);
        // Navigating to a new site adds a group at the end.
        vm.apply(Update::TabChanged(tab(2, "https://d.org/")));
        assert_eq!(sites(&vm), ["c.com", "d.org"]);
        vm.apply(Update::TabChanged(tab(3, "https://b.com/")));
        assert_eq!(sites(&vm), ["c.com", "d.org", "b.com"]);
    }

    #[test]
    fn blank_tabs_share_a_new_tab_group() {
        let mut vm = ViewModel::new();
        vm.apply(Update::TabOpened {
            tab: TabView::blank(1),
            activate: true,
        });
        vm.apply(Update::TabOpened {
            tab: TabView::blank(2),
            activate: false,
        });
        let tiles = vm.island_tiles(WIDE);
        assert_eq!(tiles.len(), 1);
        assert_eq!((tiles[0].letter.as_str(), tiles[0].badge), ("N", 2));
        assert_eq!(tiles[0].title, "New tab");
    }

    #[test]
    fn clicking_a_collapsed_group_activates_its_last_active_tab() {
        let mut vm = ViewModel::new();
        open_titled(&mut vm, 1, "https://a.com/1", "a1", true);
        open_titled(&mut vm, 2, "https://b.com/1", "b1", false);
        open_titled(&mut vm, 3, "https://b.com/2", "b2", false);
        // Another group: its first tab when none was active before.
        assert_eq!(vm.click_group(1), vec![Command::ActivateTab(2)]);
        // Leave the group while tab 3 was its last active one.
        vm.apply(Update::TabActivated(3));
        vm.apply(Update::TabActivated(1));
        assert_eq!(vm.click_group(1), vec![Command::ActivateTab(3)]);
        // The active tab: nothing to switch to.
        assert!(vm.click_group(0).is_empty());
        // Unknown group (the "+N" tile): nothing.
        assert!(vm.click_group(usize::MAX).is_empty());
        assert!(vm.click_group(9).is_empty());
    }

    fn tabs_kind(site: &str) -> GroupListKind {
        GroupListKind::Tabs { site: site.into() }
    }

    #[test]
    fn group_list_rows_follow_tab_order_and_flag_the_active_tab() {
        let mut vm = ViewModel::new();
        open_titled(&mut vm, 1, "https://a.com/1", "a1", true);
        open_titled(&mut vm, 2, "https://b.com/1", "b1", false);
        open_titled(&mut vm, 3, "https://a.com/2", "a2", false);
        open_titled(&mut vm, 4, "https://b.com/2", "b2", false);
        vm.apply(Update::TabActivated(3));
        let rows = vm.group_list_rows(&tabs_kind("a.com"), WIDE);
        assert_eq!(rows.iter().map(|r| r.tab).collect::<Vec<_>>(), vec![1, 3]);
        assert_eq!(
            rows.iter().map(|r| r.active).collect::<Vec<_>>(),
            vec![false, true]
        );
        assert_eq!(rows[0].title, "a1");
        assert_eq!(rows[0].subtitle, "a.com");
        assert!(rows.iter().all(|r| r.closable && r.count == 1));
        let other = vm.group_list_rows(&tabs_kind("b.com"), WIDE);
        assert_eq!(other.iter().map(|r| r.tab).collect::<Vec<_>>(), vec![2, 4]);
        assert!(other.iter().all(|r| !r.active));
        assert!(vm.group_list_rows(&tabs_kind("nope.com"), WIDE).is_empty());
    }

    #[test]
    fn group_list_rows_of_a_group_vanish_with_its_last_tab() {
        let mut vm = ViewModel::new();
        open_titled(&mut vm, 1, "https://a.com/1", "a1", true);
        open_titled(&mut vm, 2, "https://b.com/1", "b1", false);
        open_titled(&mut vm, 3, "https://b.com/2", "b2", false);
        // ✕ on a row closes that tab; the list updates once the core confirms.
        assert_eq!(vm.close_tab(2), vec![Command::CloseTab(2)]);
        vm.apply(Update::TabClosed(2));
        let rows = vm.group_list_rows(&tabs_kind("b.com"), WIDE);
        assert_eq!(rows.iter().map(|r| r.tab).collect::<Vec<_>>(), vec![3]);
        vm.apply(Update::TabClosed(3));
        assert!(vm.group_list_rows(&tabs_kind("b.com"), WIDE).is_empty());
    }

    #[test]
    fn plus_n_rows_list_the_collapsed_groups() {
        let mut vm = ViewModel::new();
        for i in 0..12_u64 {
            open_titled(&mut vm, i + 1, &format!("https://site{i}.com/"), "t", false);
        }
        vm.apply(Update::TabActivated(11));
        let hidden = vm.hidden_groups(WIDE);
        // A second tab in the first collapsed group: its row counts 2 tabs.
        let first = hidden[0];
        open_titled(
            &mut vm,
            20,
            &format!("https://site{first}.com/x"),
            "t",
            false,
        );
        let tiles = vm.island_tiles(WIDE);
        assert_eq!(tiles.last().unwrap().letter, format!("+{}", hidden.len()));
        let rows = vm.group_list_rows(&GroupListKind::Hidden, WIDE);
        assert_eq!(rows.len(), hidden.len());
        assert!(rows.iter().all(|r| !r.closable && !r.active));
        assert_eq!(rows[0].title, format!("site{first}.com"));
        assert_eq!(rows[0].count, 2);
        assert_eq!(rows[1].count, 1);
        // The collapsed groups are never the active one.
        assert!(!hidden.contains(&10));
        // A pick of a row activates the group's tab; a wide island hides nothing.
        let group = hidden[0];
        assert_eq!(
            vm.click_group(group),
            vec![Command::ActivateTab(rows[0].tab)]
        );
        assert!(
            vm.group_list_rows(&GroupListKind::Hidden, 2000.0)
                .is_empty()
        );
    }

    #[test]
    fn crowded_island_collapses_groups_into_plus_n_and_keeps_the_active_one() {
        let mut vm = ViewModel::new();
        for i in 0..12_u64 {
            open_titled(&mut vm, i + 1, &format!("https://site{i}.com/"), "t", false);
        }
        vm.apply(Update::TabActivated(11));
        let tiles = vm.island_tiles(WIDE);
        let last = tiles.last().unwrap();
        assert!(last.overflow && last.group == usize::MAX);
        let shown = tiles.len() - 1;
        assert_eq!(last.letter, format!("+{}", 12 - shown));
        assert!(tiles.iter().any(|t| t.active && t.group == 10));
        assert!(tiles.iter().filter(|t| t.active).count() == 1);
        // Everything fits in a wide island: no "+N".
        assert!(!vm.island_tiles(2000.0).iter().any(|t| t.overflow));
    }

    #[test]
    fn long_titles_keep_their_first_characters() {
        // The title slot is never narrower than 80 px (about 10 characters
        // at 13 px) so an elided title still shows its start, not "…" alone.
        let mut vm = ViewModel::new();
        for i in 0..12_u64 {
            open_titled(
                &mut vm,
                i + 1,
                &format!("https://site{i}.com/"),
                "t",
                i == 0,
            );
        }
        for width in [10.0, 150.0, 443.0] {
            for t in vm.island_tiles(width) {
                assert!(t.title_max >= TITLE_MIN && t.title_max <= groups::TITLE_MAX);
            }
        }
    }

    #[test]
    fn tile_letter_falls_back_to_title_then_dot() {
        let mut t = TabView::blank(1);
        assert_eq!(t.tile(true).letter, "N");
        t.title = "…".into();
        assert_eq!(t.tile(true).letter, "•");
        t.title = "élan".into();
        assert_eq!(t.tile(true).letter, "É");
    }

    #[test]
    fn begin_edit_shows_full_address_and_blocks_overwrites() {
        let mut vm = ViewModel::new();
        vm.begin_edit();
        assert!(!vm.is_editing(), "no tab, nothing to edit");
        open(&mut vm, 1, "https://a.test/page?x=1", true);
        vm.begin_edit();
        assert!(vm.is_editing());
        assert_eq!(vm.address(), "https://a.test/page?x=1");
        // A page update while the field is open (nothing typed yet) keeps the text.
        vm.apply(Update::TabChanged(tab(1, "https://a.test/redirected")));
        assert_eq!(vm.address(), "https://a.test/page?x=1");
        // Typed text is kept too.
        vm.edit_address("typed");
        vm.apply(Update::TabChanged(tab(1, "https://a.test/again")));
        assert_eq!(vm.address(), "typed");
    }

    #[test]
    fn end_edit_returns_to_the_page_address() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.test/", true);
        vm.begin_edit();
        vm.edit_address("half typed");
        vm.apply(Update::TabChanged(tab(1, "https://a.test/next")));
        vm.end_edit();
        assert!(!vm.is_editing());
        assert_eq!(vm.address(), "https://a.test/next");
        // Updates flow again afterwards.
        vm.apply(Update::TabChanged(tab(1, "https://a.test/last")));
        assert_eq!(vm.address(), "https://a.test/last");
        // Ending twice is harmless.
        vm.end_edit();
        assert_eq!(vm.address(), "https://a.test/last");
    }

    #[test]
    fn submit_switch_and_close_end_the_edit() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.test/", true);
        open(&mut vm, 2, "https://b.test/", false);
        vm.begin_edit();
        let cmds = vm.submit_address("https://c.test/");
        assert_eq!(cmds.len(), 1);
        assert!(!vm.is_editing());
        vm.begin_edit();
        vm.apply(Update::TabActivated(2));
        assert!(!vm.is_editing());
        assert_eq!(vm.address(), "https://b.test/");
        vm.begin_edit();
        vm.apply(Update::TabClosed(2));
        assert!(!vm.is_editing());
        vm.apply(Update::TabClosed(1));
        assert!(!vm.is_editing() && vm.address().is_empty());
    }

    #[test]
    fn submit_with_empty_input_keeps_the_field_open() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.test/", true);
        vm.begin_edit();
        assert!(vm.submit_address("  ").is_empty());
        assert!(vm.is_editing());
    }

    fn finding_vm() -> ViewModel {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.example/x", true);
        open(&mut vm, 2, "https://b.example/", false);
        vm
    }

    #[test]
    fn find_bar_opens_for_the_active_tab_and_searches_as_you_type() {
        let mut vm = finding_vm();
        assert!(vm.open_find().is_empty());
        assert!(vm.is_finding());
        assert_eq!(
            vm.edit_find("wiki"),
            vec![Command::Find {
                tab: 1,
                text: "wiki".into(),
                forward: true,
                find_next: false
            }]
        );
        assert_eq!(vm.find_status(), "");
        // The engine's answer arrives with the tab.
        vm.apply(Update::TabChanged(TabView {
            find: Some((12, 3)),
            ..tab(1, "https://a.example/x")
        }));
        assert_eq!(vm.find_status(), "3 of 12");
        assert_eq!(vm.close_find(), vec![Command::StopFinding(1)]);
        assert!(!vm.is_finding());
    }

    #[test]
    fn switching_tab_or_navigating_closes_the_bar_and_ends_the_search() {
        let mut vm = finding_vm();
        vm.open_find();
        vm.apply(Update::TabActivated(2));
        assert!(!vm.is_finding());
        assert_eq!(vm.take_pending(), vec![Command::StopFinding(1)]);
        assert!(vm.take_pending().is_empty());

        vm.open_find();
        // A jump inside the page is not a navigation.
        vm.apply(Update::TabChanged(tab(2, "https://b.example/#part")));
        assert!(vm.is_finding());
        vm.apply(Update::TabChanged(tab(2, "https://b.example/next")));
        assert!(!vm.is_finding());
        assert_eq!(vm.take_pending(), vec![Command::StopFinding(2)]);
        // The text stays for the next time.
        let mut vm = finding_vm();
        vm.open_find();
        vm.edit_find("keep");
        vm.close_find();
        assert_eq!(vm.find_text(), "keep");
    }

    #[test]
    fn the_address_field_and_the_find_bar_exclude_each_other() {
        let mut vm = finding_vm();
        vm.open_find();
        vm.begin_edit();
        assert!(vm.is_editing() && !vm.is_finding());
        assert_eq!(vm.take_pending(), vec![Command::StopFinding(1)]);
        vm.open_find();
        assert!(vm.is_finding() && !vm.is_editing());
    }

    #[test]
    fn closing_the_searched_tab_closes_the_bar_without_a_command() {
        let mut vm = finding_vm();
        vm.open_find();
        vm.apply(Update::TabClosed(1));
        assert!(!vm.is_finding());
        assert!(vm.take_pending().is_empty());
    }

    #[test]
    fn dev_tools_target_the_active_tab() {
        let mut vm = ViewModel::new();
        assert!(vm.toggle_dev_tools().is_empty());
        open(&mut vm, 4, "https://a.example/", true);
        assert_eq!(vm.toggle_dev_tools(), vec![Command::ToggleDevTools(4)]);
    }

    #[test]
    fn print_targets_the_active_tab() {
        let mut vm = ViewModel::new();
        assert!(vm.print().is_empty());
        open(&mut vm, 4, "https://a.example/", true);
        assert_eq!(vm.print(), vec![Command::Print(4)]);
    }

    #[test]
    fn zoom_commands_target_the_active_tab_and_the_badge_reads_its_level() {
        let mut vm = ViewModel::new();
        assert!(vm.zoom(ZoomAction::In).is_empty());
        assert_eq!(vm.zoom_percent(), 100);
        open(&mut vm, 1, "https://a.example/", true);
        assert_eq!(
            vm.zoom(ZoomAction::Out),
            vec![Command::Zoom {
                tab: 1,
                action: ZoomAction::Out
            }]
        );
        vm.apply(Update::TabChanged(TabView {
            zoom: 150,
            ..tab(1, "https://a.example/")
        }));
        assert_eq!(vm.zoom_percent(), 150);
    }

    #[test]
    fn the_key_and_the_save_prompt_follow_the_active_tab() {
        let mut vm = ViewModel::new();
        assert!(!vm.login_key_visible() && vm.login_offer().is_none());
        assert!(vm.login_list_target().is_none());
        open(&mut vm, 1, "https://a.example/login", true);
        open(&mut vm, 2, "https://b.example/", false);
        let offer = LoginOfferView {
            origin: "https://a.example".into(),
            username: "ann".into(),
            update: false,
        };
        vm.apply(Update::TabChanged(TabView {
            logins_available: true,
            login_offer: Some(offer.clone()),
            ..tab(1, "https://a.example/login")
        }));
        assert!(vm.login_key_visible());
        assert_eq!(vm.login_offer(), Some((1, &offer)));
        assert_eq!(
            vm.login_list_target(),
            Some((1, "https://a.example/login".to_owned()))
        );
        // A protected window never shows the key, whatever the tab says.
        vm.apply(Update::TabChanged(TabView {
            logins_available: true,
            protected: true,
            ..tab(1, "https://a.example/login")
        }));
        assert!(!vm.login_key_visible() && vm.login_list_target().is_none());
        // Only the active tab counts: the other tab has nothing.
        vm.apply(Update::TabActivated(2));
        assert!(!vm.login_key_visible() && vm.login_offer().is_none());
    }

    #[test]
    fn the_star_follows_the_active_page_and_only_web_pages_can_use_it() {
        let mut vm = ViewModel::new();
        assert!(vm.toggle_bookmark().is_empty());
        assert!(!vm.can_bookmark() && !vm.is_bookmarked());
        open(&mut vm, 1, "about:blank", true);
        assert!(!vm.can_bookmark());
        assert!(vm.toggle_bookmark().is_empty());
        vm.apply(Update::TabChanged(TabView {
            bookmarked: true,
            ..tab(1, "https://a.example/")
        }));
        assert!(vm.can_bookmark() && vm.is_bookmarked());
        assert_eq!(vm.toggle_bookmark(), vec![Command::ToggleBookmark(1)]);
        // A protected window saves nothing: the star is inert there.
        vm.apply(Update::TabChanged(TabView {
            protected: true,
            ..tab(1, "https://a.example/")
        }));
        assert!(!vm.can_bookmark());
        assert!(vm.toggle_bookmark().is_empty());
        vm.apply(Update::TabChanged(tab(1, "data:text/html,warning")));
        assert!(!vm.can_bookmark());
    }

    // ---- B9: pin, mute, move, reopen, menu ----

    fn muted(id: TabId, url: &str) -> TabView {
        TabView {
            muted: true,
            ..tab(id, url)
        }
    }

    #[test]
    fn pinned_tabs_leave_the_island_and_fill_the_pill_in_order() {
        let mut vm = ViewModel::new();
        open_titled(&mut vm, 1, "https://a.test/", "A", true);
        open_titled(&mut vm, 2, "https://b.test/", "B", false);
        open_titled(&mut vm, 3, "https://b.test/x", "B2", false);
        open_titled(&mut vm, 4, "https://c.test/", "C", false);
        assert!(vm.pill_tiles().is_empty());
        assert_eq!(
            vm.pin_tab_at(2),
            vec![Command::SetPinned {
                tab: 3,
                pinned: true
            }]
        );
        vm.apply(Update::TabChanged(TabView {
            pinned: true,
            ..tab(3, "https://b.test/x")
        }));
        vm.apply(Update::TabChanged(TabView {
            pinned: true,
            ..tab(1, "https://a.test/")
        }));
        vm.apply(Update::TabsReordered(vec![3, 1, 2, 4]));
        // The pill lists them in tab order; the island has the others only.
        let pill = vm.pill_tiles();
        assert_eq!(pill.len(), 2);
        assert_eq!((pill[0].group, pill[1].group), (0, 1));
        assert_eq!(pill[0].letter, "B");
        assert_eq!(pill[1].letter, "A");
        assert!(pill.iter().all(|t| t.title.is_empty()));
        assert!(!pill[0].active && pill[1].active);
        let groups = vm.groups();
        assert_eq!(
            groups.iter().map(|g| g.site.as_str()).collect::<Vec<_>>(),
            ["b.test", "c.test"]
        );
        assert_eq!(groups[0].tabs, [2]);
        assert_eq!(vm.island_tiles(WIDE).len(), 2);
        // A click activates the tab; the active pinned icon is marked, and
        // no island tile is active then.
        assert_eq!(vm.click_pill(0), vec![Command::ActivateTab(3)]);
        vm.apply(Update::TabActivated(3));
        assert!(vm.pill_tiles()[0].active && !vm.pill_tiles()[1].active);
        assert!(vm.island_tiles(WIDE).iter().all(|t| !t.active));
        assert!(vm.click_pill(0).is_empty());
        assert!(vm.click_pill(9).is_empty());
        // Right-click opens the tab menu of that tab.
        vm.open_pill_menu(1);
        assert_eq!(vm.menu().map(|m| (m.tab, m.pinned)), Some((1, true)));
        // Unpinning puts the tab back in its site group.
        vm.apply(Update::TabChanged(tab(1, "https://a.test/")));
        assert_eq!(vm.pill_tiles().len(), 1);
        assert_eq!(vm.groups().len(), 3);
    }

    #[test]
    fn pinned_tabs_beyond_the_cap_stay_in_the_island() {
        let mut vm = ViewModel::new();
        let n = groups::PINNED_CAP + 2;
        for i in 0..n {
            let id = TabId::try_from(i + 1).unwrap();
            let url = format!("https://s{i}.test/");
            vm.apply(Update::TabOpened {
                tab: TabView {
                    pinned: true,
                    ..tab(id, &url)
                },
                activate: i == 0,
            });
        }
        assert_eq!(vm.pill_tiles().len(), groups::PINNED_CAP);
        assert_eq!(vm.groups().len(), 2);
    }

    #[test]
    fn dragging_a_tile_reorders_groups_and_tabs_but_pinned_tabs_stay_first() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.test/", true);
        open(&mut vm, 2, "https://b.test/", false);
        open(&mut vm, 3, "https://c.test/", false);
        let sites = |vm: &ViewModel| vm.groups().into_iter().map(|g| g.site).collect::<Vec<_>>();
        assert_eq!(
            vm.move_group(2, -2),
            vec![Command::MoveTab { tab: 3, index: 0 }]
        );
        assert_eq!(sites(&vm), ["c.test", "a.test", "b.test"]);
        assert_eq!(
            vm.tabs().iter().map(|t| t.id).collect::<Vec<_>>(),
            [3, 1, 2]
        );
        // Too far: stops at the end; no move at all gives no command.
        assert_eq!(
            vm.move_group(0, 9),
            vec![
                Command::MoveTab { tab: 1, index: 0 },
                Command::MoveTab { tab: 2, index: 1 },
            ]
        );
        assert_eq!(sites(&vm), ["a.test", "b.test", "c.test"]);
        assert!(vm.move_group(2, 3).is_empty());
        assert!(vm.move_group(9, 1).is_empty());
        assert!(vm.move_group(1, 0).is_empty());
        // A pinned tab leaves the island; the tabs left reorder behind it.
        vm.apply(Update::TabChanged(TabView {
            pinned: true,
            ..tab(1, "https://a.test/")
        }));
        assert_eq!(sites(&vm), ["b.test", "c.test"]);
        assert_eq!(
            vm.move_group(0, 1),
            vec![Command::MoveTab { tab: 3, index: 1 }]
        );
        assert_eq!(sites(&vm), ["c.test", "b.test"]);
        assert_eq!(vm.tabs()[0].id, 1);
    }

    #[test]
    fn reorder_update_follows_the_core_order() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.test/", true);
        open(&mut vm, 2, "https://b.test/", false);
        vm.apply(Update::TabsReordered(vec![2, 1, 7]));
        assert_eq!(vm.tabs().iter().map(|t| t.id).collect::<Vec<_>>(), [2, 1]);
    }

    #[test]
    fn the_speaker_badge_shows_only_on_muted_tabs_and_unmutes() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.test/", true);
        open(&mut vm, 2, "https://b.test/", false);
        assert!(vm.island_tiles(WIDE).iter().all(|t| !t.muted));
        assert!(vm.toggle_group_mute(1).is_empty());
        vm.apply(Update::TabChanged(muted(2, "https://b.test/")));
        let tiles = vm.island_tiles(WIDE);
        assert!(!tiles[0].muted && tiles[1].muted);
        assert_eq!(
            vm.toggle_group_mute(1),
            vec![Command::SetMuted {
                tab: 2,
                muted: false
            }]
        );
        // The same in the pinned pill.
        vm.apply(Update::TabChanged(TabView {
            pinned: true,
            ..muted(2, "https://b.test/")
        }));
        assert!(vm.pill_tiles()[0].muted);
        assert_eq!(
            vm.pill_unmute(0),
            vec![Command::SetMuted {
                tab: 2,
                muted: false
            }]
        );
    }

    #[test]
    fn reopen_is_one_command() {
        assert_eq!(
            ViewModel::new().reopen_closed(),
            vec![Command::ReopenClosed]
        );
    }

    #[test]
    fn the_tab_menu_pins_mutes_closes_and_ends_on_a_switch() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.test/", true);
        open(&mut vm, 2, "https://b.test/", false);
        assert_eq!(vm.menu(), None);
        // Right-click on the second tile: the menu is about its tab.
        vm.open_menu(1);
        assert_eq!(
            vm.menu(),
            Some(TabMenu {
                tab: 2,
                pinned: false,
                muted: false
            })
        );
        assert_eq!(
            vm.menu_pin(),
            vec![Command::SetPinned {
                tab: 2,
                pinned: true
            }]
        );
        assert_eq!(vm.menu(), None);
        vm.open_menu(0);
        assert_eq!(
            vm.menu_mute(),
            vec![Command::SetMuted {
                tab: 1,
                muted: true
            }]
        );
        vm.open_menu(0);
        assert_eq!(vm.menu_close(), vec![Command::CloseTab(1)]);
        // A tab switch, the address field and a closed tab end the menu.
        vm.open_menu(1);
        vm.apply(Update::TabActivated(2));
        assert_eq!(vm.menu(), None);
        vm.apply(Update::TabActivated(1));
        vm.open_menu(0);
        vm.begin_edit();
        assert_eq!(vm.menu(), None);
        vm.end_edit();
        vm.open_menu(1);
        vm.apply(Update::TabClosed(2));
        assert_eq!(vm.menu(), None);
        vm.open_menu(7);
        assert_eq!(vm.menu(), None);
        // Unpinning offers "Unpin".
        vm.apply(Update::TabChanged(TabView {
            pinned: true,
            muted: true,
            ..tab(1, "https://a.test/")
        }));
        // A pinned tab is in the pill: its menu opens from there.
        vm.open_pill_menu(0);
        assert_eq!(
            vm.menu(),
            Some(TabMenu {
                tab: 1,
                pinned: true,
                muted: true
            })
        );
        assert_eq!(
            vm.menu_pin(),
            vec![Command::SetPinned {
                tab: 1,
                pinned: false
            }]
        );
    }
}
