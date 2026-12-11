//! Slint glue: renders a [`ViewModel`] and forwards user input to it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use app_core::ZoomAction;
use engine_api::Favicon;

use crate::launchpad::{self, Expanded, Section as LpSection, Seen, WindowKind};
use crate::panels::{self, HistoryView, ItemKind, PopFade, PopMode, PopMotion, PopOpen, Ring};
use crate::settings_logic::Section;
use crate::suggest::{
    Choice, Local, Panel, Reply, Request, Row, RowKind, RowsMotion, SearchAction,
};
use crate::swipe::{PageScale, PageState, Pinch};
use crate::theme::{ModeChoice, Palette, Rgba};
use crate::update_notice::UpdateNotice;
use crate::view_model::{
    Command, GroupListKind, GroupListRow, LoginOfferView, PermissionPromptView, TabId, TabView,
    ViewModel, short_domain,
};

slint::include_modules!();

/// Room the "Private" marker takes in the left area, in logical px: its width
/// (70) plus the gap (6); mirrored by `marker-w` and `marker-gap` in
/// `ui/shell.slint`. A private window's navigation pill starts this much
/// further right.
pub const PRIVATE_MARKER_SPACE: f64 = 76.0;

/// [`panels::POP_IN_DELAY_MS`] as a duration (the pop panels and the suggestion panel).
const POP_IN_DELAY: std::time::Duration = std::time::Duration::from_millis(panels::POP_IN_DELAY_MS);

/// The Launchpad's search sequence numbers start this far above the window's base
/// (see [`Panel::with_seq_base`]): the address field's panel counts up from the
/// base and never gets near it, so the worker's answers are never taken by the
/// wrong panel.
const SEARCH_SEQ_OFFSET: u64 = 1 << 31;

/// How long a closed tab's tile lingers (shrinking out) before it leaves the island model:
/// `Theme.close-ms` (160 ms) plus a little room.
const CLOSE_LINGER: std::time::Duration = std::time::Duration::from_millis(200);

/// Handle to the shell: owns the window, the suggestion panel's window, the
/// history / downloads panel's window and the view-model.
pub struct Shell {
    pub window: ShellWindow,
    /// The suggestion panel's own window (see `chrome_native` for its native part).
    pub panel_window: SuggestWindow,
    /// The history and downloads panel's own window (see `chrome_native::pop_install`).
    pub pop_window: PopWindow,
    vm: Rc<RefCell<ViewModel>>,
    tiles: Rc<VecModel<TileItem>>,
    icons: Rc<RefCell<IconCache>>,
    panel: Rc<RefCell<Panel>>,
    suggest: Suggest,
    pop: Pop,
    /// The active tab as of the last update (a switch closes the panels).
    last_active: Cell<Option<TabId>>,
    /// The estimated pinch zoom of the active page (the swipe gesture).
    page_scale: RefCell<PageScale>,
    ctx: Ctx,
    /// Whether the active tab's page is in full screen, as last told to
    /// `fullscreen_host`.
    fullscreen: Cell<bool>,
    /// The native host of full screen: called with the new state whenever the
    /// active page enters or leaves full screen.
    fullscreen_host: RefCell<Option<FullscreenHost>>,
    /// The blank tab (no page; the Launchpad opens over it).
    blank: BlankTab,
    /// The "restart to update" notice of this window (hidden until `update_ready`).
    notice: Rc<RefCell<UpdateNotice>>,
    /// What "Restart" does besides hiding the notice (set by the application, see
    /// [`Shell::set_update_restart`]).
    update_restart: RestartSlot,
}

type Sink = Rc<dyn Fn(Command)>;

/// The handler of the update notice's "Restart" button, when the application set one.
type RestartSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

/// What the native host of the panel is told: the row count (0 hides).
type PanelHost = Rc<dyn Fn(usize)>;

/// What the native host of full screen is told: the new state.
type FullscreenHost = Rc<dyn Fn(bool)>;

/// What the native host of the history / downloads panel is told: the panel
/// to show and how many downloads it lists (`None` hides it).
type PopHost = Rc<dyn Fn(Option<(PopMode, usize)>, bool)>;
/// Fades a panel's native window ([`Shell::set_pop_fader`], [`Shell::set_panel_fader`]).
type Fader = Rc<dyn Fn(PopFade)>;

fn fade(fader: &RefCell<Option<Fader>>, step: PopFade) {
    let fader = fader.borrow().clone();
    if let Some(fader) = fader {
        fader(step);
    }
}

/// A `Theme` duration token (milliseconds).
fn token(ms: i64) -> std::time::Duration {
    std::time::Duration::from_millis(u64::try_from(ms).unwrap_or(0))
}
/// Where the pointer is ([`Shell::set_pop_pointer`]).
type PointerProbe = Rc<dyn Fn() -> panels::PopPointer>;
/// How often the right pill's hover delays are checked.
const HOVER_TICK: std::time::Duration = std::time::Duration::from_millis(30);

/// What the history / downloads panel shows, and what it asks the worker for.
struct PopState {
    /// The open panel.
    mode: Option<PopMode>,
    history: HistoryView,
    downloads: Vec<app_core::DownloadInfo>,
    /// Private and protected windows list nothing.
    private: bool,
    /// The window is a protected room (no developer tools).
    protected: bool,
    /// The window has a tab (the dots menu's Find, Print, Privacy and Developer tools need one,
    /// like their shortcuts).
    has_tab: bool,
    /// The login the save prompt shows (no password), while it is open.
    offer: Option<LoginOfferView>,
    /// The tab the save prompt or the saved logins list belongs to.
    login_tab: Option<TabId>,
    /// The rows of the saved logins list, and whether they were read yet.
    login_rows: Vec<panels::LoginRow>,
    logins_loaded: bool,
    /// A tab whose offer the user just answered: the prompt does not open
    /// again for it until the core has dropped the offer.
    suppressed: Option<TabId>,
    /// The dots menu: the browsers found and the import status.
    menu: panels::ImportMenu,
    /// What the dots menu's quick settings show: the default blocking mode is not `off`,
    /// the theme mode and the active tab's zoom percent.
    blocking: bool,
    mode_choice: ModeChoice,
    zoom: u16,
    /// The permission prompt shown, and the tab it belongs to.
    permission: Option<(TabId, PermissionPromptView)>,
    /// The request the user just answered (by its engine id): its prompt does
    /// not open again while the core still lists it.
    answered_request: Option<u64>,
    /// The group list: which list is open and the selected row. Set while
    /// `mode` is [`PopMode::Groups`].
    groups: Option<panels::GroupsPanel>,
    /// The rows the group list shows now (a pick or ✕ resolves a row index here).
    group_rows: Vec<GroupListRow>,
    /// The shield popover: the tab it shows and what the worker last said.
    /// Set while `mode` is [`PopMode::Shield`].
    shield: Option<ShieldState>,
    /// The open panel is a right-pill menu opened by hover and not clicked since: it closes
    /// when the pointer leaves, and it does not take the keyboard.
    by_hover: bool,
    /// What the Launchpad's search field holds (empty while it is closed or untouched). The
    /// Launchpad's field uses the same text and rows.
    search_text: String,
    /// What the Launchpad shows (see `launchpad`).
    launchpad: LaunchpadState,
}

/// The Launchpad's state: what the worker read, the sections as drawn now (a tile's index
/// resolves here), which sections are grown, and the `newtab.show_sponsored` setting.
struct LaunchpadState {
    data: launchpad::LaunchpadData,
    sections: Vec<LpSection>,
    expanded: Expanded,
    sponsored: bool,
}

/// What the shield popover knows.
struct ShieldState {
    tab: TabId,
    /// `None` until the worker answered.
    info: Option<app_core::ShieldInfo>,
    /// A mode was picked in this popover (the hint says the page reloaded).
    changed: bool,
}

/// Opens a native file chooser for a password CSV file; `None` when the user
/// cancels. Set by the application ([`Shell::set_file_picker`]).
type FilePicker = Rc<dyn Fn() -> Option<std::path::PathBuf>>;

/// The history, downloads and saved-login panels (see `panels`): one overlay
/// window, one panel at a time. Cheap to clone.
#[derive(Clone)]
struct Pop {
    window: slint::Weak<PopWindow>,
    main: slint::Weak<ShellWindow>,
    state: Rc<RefCell<PopState>>,
    history_rows: Rc<VecModel<HistoryRowItem>>,
    download_rows: Rc<VecModel<DownloadRowItem>>,
    login_rows: Rc<VecModel<LoginRowItem>>,
    menu_rows: Rc<VecModel<MenuRowItem>>,
    group_rows: Rc<VecModel<GroupRowItem>>,
    shield_domains: Rc<VecModel<ShieldDomainItem>>,
    shield_modes: Rc<VecModel<ShieldModeItem>>,
    /// The Launchpad's search rows: a second [`Panel`] (its sequence numbers differ from the
    /// address field's), so `suggest` ranks, merges and drops stale answers for both.
    search: Rc<RefCell<Panel>>,
    search_rows: Rc<VecModel<SuggestRow>>,
    /// The Launchpad's sections.
    launchpad_rows: Rc<VecModel<LaunchpadSection>>,
    /// Asks the suggestion worker for answers about the search text (the same worker
    /// the address field uses).
    search_ask: Rc<dyn Fn(Request)>,
    /// The native CSV file chooser.
    picker: Rc<RefCell<Option<FilePicker>>>,
    icons: Rc<RefCell<IconCache>>,
    /// Sends a request to the panel worker (the window is added by the caller).
    ask: Rc<dyn Fn(panels::Request)>,
    host: Rc<RefCell<Option<PopHost>>>,
    fader: Rc<RefCell<Option<Fader>>>,
    motion: Rc<RefCell<PopMotion>>,
    /// The right pill's hover timing, whether its next tick is scheduled, and the
    /// native pointer position.
    hover: Rc<RefCell<panels::PillHover>>,
    hover_scheduled: Rc<Cell<bool>>,
    pointer: Rc<RefCell<Option<PointerProbe>>>,
    /// The local time zone's offset from UTC in ms.
    offset: Rc<Cell<fn() -> i64>>,
}

impl Pop {
    fn utc_offset(&self) -> i64 {
        (self.offset.get())()
    }

    fn is_open(&self) -> bool {
        self.state.borrow().mode.is_some()
    }

    /// A click or shortcut on a menu that hover opened keeps it open: from now on it has the
    /// keyboard and closes only when dismissed. False when `mode` is not such a menu.
    fn pin(&self, mode: PopMode, tabs: &[TabView]) -> bool {
        {
            let mut st = self.state.borrow_mut();
            if st.mode != Some(mode) || !st.by_hover {
                return false;
            }
            st.by_hover = false;
        }
        self.render(tabs);
        true
    }

    /// ⌘Y or ⌘⌥L / the download button: opens the panel, or closes it when it is the open one.
    fn toggle(&self, mode: PopMode, tabs: &[TabView]) {
        if self.pin(mode, tabs) {
            return;
        }
        if self.state.borrow().mode == Some(mode) {
            self.close();
        } else {
            self.open(mode, tabs);
        }
    }

    fn open(&self, mode: PopMode, tabs: &[TabView]) {
        self.open_as(mode, tabs, false);
    }

    /// [`Pop::open`]; `by_hover` for a right-pill menu the pointer opened.
    fn open_as(&self, mode: PopMode, tabs: &[TabView], by_hover: bool) {
        let was_open = self.is_open();
        let mut stop_shield = false;
        let first = {
            let mut st = self.state.borrow_mut();
            st.mode = Some(mode);
            st.by_hover = by_hover;
            if mode != PopMode::Groups {
                st.groups = None;
                st.group_rows.clear();
            }
            // Another panel replaces the shield: its data is not watched any more.
            let left_shield = mode != PopMode::Shield && st.shield.take().is_some();
            if left_shield {
                stop_shield = true;
            }
            match mode {
                PopMode::Shield => st
                    .shield
                    .as_ref()
                    .map(|s| panels::Request::Shield(Some(s.tab))),
                PopMode::History if panels::history_available(st.private) => {
                    Some(panels::Request::History(st.history.open()))
                }
                PopMode::Downloads if panels::downloads_available(st.private) => {
                    Some(panels::Request::Downloads)
                }
                PopMode::Menu => {
                    st.menu.reset();
                    Some(panels::Request::ImportSources)
                }
                PopMode::Launchpad => {
                    st.launchpad.data = launchpad::LaunchpadData::default();
                    st.launchpad.sections.clear();
                    st.launchpad.expanded = [false; 4];
                    let kind = WindowKind::of(st.private, st.protected);
                    Some(panels::Request::Launchpad {
                        full: launchpad::wants_data(kind),
                    })
                }
                _ => None,
            }
        };
        let step = self.motion.borrow_mut().open(mode);
        // Any panel starts with a fresh search (nothing typed, no rows, answers
        // still on their way dropped).
        self.reset_search();
        if let Some(window) = self.window.upgrade() {
            window.set_query(SharedString::default());
            window.set_clear_step(0);
            window.set_search_query(SharedString::default());
        }
        if stop_shield {
            (self.ask)(panels::Request::Shield(None));
        }
        if let Some(first) = first {
            (self.ask)(first);
        }
        if !was_open {
            (self.ask)(panels::Request::Visible(true));
        }
        self.apply_motion();
        self.render(tabs);
        if let Some(window) = self.window.upgrade() {
            if mode == PopMode::History && panels::history_available(self.state.borrow().private) {
                window.invoke_focus_search();
            } else if mode == PopMode::Launchpad {
                window.invoke_focus_launchpad();
            } else {
                window.invoke_focus_panel();
            }
        }
        self.set_main_open(true);
        if let PopOpen::Replay {
            ticket,
            from_hidden,
        } = step
        {
            // The group list and the Launchpad open as they always did: their window is
            // not faded.
            if from_hidden && !matches!(mode, PopMode::Groups | PopMode::Launchpad) {
                fade(&self.fader, PopFade::Clear);
            }
            // The pop window is shown natively inside `render` above, so the fade/scale-in
            // starts one tick later, from 0.
            let pop = self.clone();
            slint::Timer::single_shot(POP_IN_DELAY, move || {
                if !pop.motion.borrow_mut().open_due(ticket) {
                    return;
                }
                pop.apply_motion();
                if let Some(window) = pop.window.upgrade() {
                    let theme = window.global::<Theme>();
                    let ms = match mode {
                        PopMode::Launchpad => theme.get_launchpad_ms(),
                        PopMode::Groups => theme.get_groups_ms(),
                        _ => theme.get_pop_ms(),
                    };
                    fade(&pop.fader, PopFade::In(token(ms)));
                }
            });
        }
    }

    /// Copies the open/close flags into the panel window.
    fn apply_motion(&self) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let (is_in, closing) = {
            let motion = self.motion.borrow();
            (motion.is_in(), motion.is_closing())
        };
        window.set_pop_closing(closing);
        window.set_pop_in(is_in);
    }

    /// Forgets the Launchpad's search text and rows; answers for the old text are dropped.
    fn reset_search(&self) {
        self.search.borrow_mut().close();
        self.state.borrow_mut().search_text.clear();
    }

    /// The search field changed: the panel rebuilds its rows at once from the open tabs
    /// (history, bookmarks and the web follow from the worker). Empty text shows the hint.
    fn search_edited(&self, text: &str, vm: &ViewModel) {
        if !self.search_active() {
            return;
        }
        self.state.borrow_mut().search_text = text.to_owned();
        let request = self
            .search
            .borrow_mut()
            .type_text(text, vm.tabs(), vm.active_id(), now_ms());
        if let Some(request) = request {
            (self.search_ask)(request);
        }
        self.render(vm.tabs());
    }

    /// The tabs changed (titles, icons, closed tabs): the open Launchpad's search rows follow them.
    fn sync_search(&self, vm: &ViewModel) {
        if !self.search_active() {
            // The Launchpad's tiles (open tabs) follow the tabs too.
            if self.state.borrow().mode == Some(PopMode::Launchpad) {
                self.render(vm.tabs());
            }
            return;
        }
        self.search
            .borrow_mut()
            .refresh(vm.tabs(), vm.active_id(), now_ms());
        self.render(vm.tabs());
    }

    /// An answer of the suggestion worker for the Launchpad's search; false when it is for
    /// older text or not for this panel.
    fn search_reply(&self, reply: Reply, vm: &ViewModel) -> bool {
        let (tabs, active) = (vm.tabs(), vm.active_id());
        let changed = match reply {
            Reply::History {
                seq,
                entries,
                bookmarks,
                engine,
            } => self.search.borrow_mut().on_history(
                seq,
                Local {
                    entries,
                    bookmarks,
                    engine,
                },
                tabs,
                active,
                now_ms(),
            ),
            Reply::Web { seq, items } => {
                self.search
                    .borrow_mut()
                    .on_web(seq, items, tabs, active, now_ms())
            }
        };
        if changed && self.search_active() {
            self.render(tabs);
        }
        changed
    }

    /// Whether the open panel is the one with the search field and result list: the Launchpad.
    fn search_active(&self) -> bool {
        matches!(self.state.borrow().mode, Some(PopMode::Launchpad))
    }

    /// The Launchpad button or ⌘T: opens it (the caller checked [`launchpad::launchpad_toggle`]
    /// and closed the address field). It works without a tab.
    fn open_launchpad(&self, tabs: &[TabView]) {
        self.open(PopMode::Launchpad, tabs);
    }

    /// The worker's data for the Launchpad (ignored when it is not open).
    fn on_launchpad(&self, data: launchpad::LaunchpadData, tabs: &[TabView]) {
        {
            let mut st = self.state.borrow_mut();
            if st.mode != Some(PopMode::Launchpad) {
                return;
            }
            st.launchpad.data = data;
        }
        self.render(tabs);
    }

    /// The `newtab.show_sponsored` setting changed: the Launchpad's "Sponsorlu" section follows.
    fn set_sponsored(&self, on: bool, tabs: &[TabView]) {
        let open = {
            let mut st = self.state.borrow_mut();
            st.launchpad.sponsored = on;
            st.mode == Some(PopMode::Launchpad)
        };
        if open {
            self.render(tabs);
        }
    }

    /// The theme mode or the blocking setting changed: the dots menu's quick settings follow.
    fn set_quick(&self, mode: ModeChoice, blocking: bool, tabs: &[TabView]) {
        let open = {
            let mut st = self.state.borrow_mut();
            st.mode_choice = mode;
            st.blocking = blocking;
            st.mode == Some(PopMode::Menu)
        };
        if open {
            self.render(tabs);
        }
    }

    /// Keeps the active tab's zoom for the dots menu's quick zoom, also in an open menu.
    fn sync_menu(&self, vm: &ViewModel) {
        let zoom = vm.zoom_percent();
        let changed = {
            let mut st = self.state.borrow_mut();
            let changed = st.zoom != zoom && st.mode == Some(PopMode::Menu);
            st.zoom = zoom;
            changed
        };
        if changed {
            self.render(vm.tabs());
        }
    }

    /// Closes the panel (also when it is already closed: harmless). It counts as closed at
    /// once; its window fades out and is hidden `Theme.pop-close-ms` later, unless a panel
    /// opens before that.
    fn close(&self) {
        self.reset_search();
        let was_open = {
            let mut st = self.state.borrow_mut();
            st.groups = None;
            st.group_rows.clear();
            st.launchpad.data = launchpad::LaunchpadData::default();
            st.launchpad.sections.clear();
            if st.shield.take().is_some() {
                (self.ask)(panels::Request::Shield(None));
            }
            st.mode.take().is_some()
        };
        if !was_open {
            return;
        }
        self.hover.borrow_mut().closed();
        let ticket = self.motion.borrow_mut().close();
        self.apply_motion();
        self.set_main_open(false);
        if let (Some(ticket), Some(window)) = (ticket, self.window.upgrade()) {
            let after = token(window.global::<Theme>().get_pop_close_ms());
            fade(&self.fader, PopFade::Out(after));
            let pop = self.clone();
            slint::Timer::single_shot(after, move || {
                if !pop.motion.borrow_mut().hide_due(ticket) {
                    return;
                }
                let host = pop.host.borrow().clone();
                if let Some(host) = host {
                    host(None, false);
                }
                pop.apply_motion();
            });
        }
        (self.ask)(panels::Request::Visible(false));
    }

    fn set_main_open(&self, open: bool) {
        if let Some(main) = self.main.upgrade() {
            main.set_pop_open(open);
        }
    }

    /// A click on a group tile (`kind` is its list): opens that list under
    /// the island, or closes it when it is the one open. Nothing opens for an
    /// empty list.
    fn toggle_groups(&self, kind: GroupListKind, vm: &ViewModel) {
        let next = {
            let st = self.state.borrow();
            let current = (st.mode == Some(PopMode::Groups))
                .then_some(st.groups.as_ref())
                .flatten();
            panels::GroupsPanel::toggled(current, kind)
        };
        let Some(panel) = next else {
            self.close();
            return;
        };
        let rows = vm.group_list_rows(&panel.kind, self.row_available());
        if !panels::groups_stay_open(rows.len()) {
            return;
        }
        {
            let mut st = self.state.borrow_mut();
            st.groups = Some(panel);
            st.group_rows = rows;
        }
        self.open(PopMode::Groups, vm.tabs());
    }

    /// A click on the shield: opens the shield popover of `tab`, or closes it
    /// when it is the open panel. The data arrives with [`Pop::on_shield`].
    fn toggle_shield(&self, tab: TabId, tabs: &[TabView]) {
        if self.pin(PopMode::Shield, tabs) {
            return;
        }
        if self.state.borrow().mode == Some(PopMode::Shield) {
            self.close();
            return;
        }
        self.state.borrow_mut().shield = Some(ShieldState {
            tab,
            info: None,
            changed: false,
        });
        self.open(PopMode::Shield, tabs);
    }

    /// The worker's shield data for `tab` (ignored when the popover is not
    /// open for that tab any more).
    fn on_shield(&self, tab: TabId, info: app_core::ShieldInfo, tabs: &[TabView]) {
        {
            let mut st = self.state.borrow_mut();
            if st.mode != Some(PopMode::Shield) {
                return;
            }
            let Some(shield) = st.shield.as_mut().filter(|s| s.tab == tab) else {
                return;
            };
            shield.info = Some(info);
        }
        self.render(tabs);
    }

    /// The island row's width in px (decides which groups the "+N" tile holds).
    fn row_available(&self) -> f32 {
        self.main.upgrade().map_or(0.0, |m| m.get_row_available())
    }

    /// The tabs changed: the open group list follows them (rows, active row,
    /// selection) and closes when it has no rows left.
    fn sync_groups(&self, vm: &ViewModel) {
        let kind = {
            let st = self.state.borrow();
            if st.mode != Some(PopMode::Groups) {
                return;
            }
            let Some(panel) = &st.groups else {
                return;
            };
            panel.kind.clone()
        };
        let rows = vm.group_list_rows(&kind, self.row_available());
        if !panels::groups_stay_open(rows.len()) {
            self.close();
            return;
        }
        let changed = {
            let mut st = self.state.borrow_mut();
            if let Some(panel) = st.groups.as_mut() {
                panel.clamp(rows.len());
            }
            let changed = st.group_rows != rows;
            st.group_rows = rows;
            changed
        };
        if changed {
            self.render(vm.tabs());
        }
    }

    /// Opens the save prompt for the login `tab` offers (it shows the user
    /// name and dots, never the password).
    fn open_save_prompt(&self, tab: TabId, offer: LoginOfferView, tabs: &[TabView]) {
        {
            let mut st = self.state.borrow_mut();
            st.offer = Some(offer);
            st.login_tab = Some(tab);
        }
        self.open(PopMode::SaveLogin, tabs);
    }

    /// Opens the permission prompt for `tab`; "remember" starts as the window
    /// kind says ([`panels::remember_default`]).
    fn open_permission_prompt(&self, tab: TabId, prompt: PermissionPromptView, tabs: &[TabView]) {
        let private = {
            let mut st = self.state.borrow_mut();
            st.permission = Some((tab, prompt));
            st.private
        };
        if let Some(window) = self.window.upgrade() {
            window.set_perm_remember(panels::remember_default(private));
        }
        self.open(PopMode::Permission, tabs);
    }

    /// Opens, refreshes or closes the permission prompt to match the active
    /// tab's. Like the save prompt it never interrupts another panel, and
    /// never opens while the address field is open or in full screen. A
    /// prompt that was answered does not open again until the core drops it.
    fn sync_permission_prompt(&self, vm: &ViewModel) {
        let prompt = vm.permission_prompt().map(|(tab, p)| (tab, p.clone()));
        let mode = self.state.borrow().mode;
        let Some((tab, prompt)) = prompt else {
            {
                let mut st = self.state.borrow_mut();
                st.answered_request = None;
                st.permission = None;
            }
            if mode == Some(PopMode::Permission) {
                self.close();
            }
            return;
        };
        if self.state.borrow().answered_request == Some(prompt.request_id) {
            return;
        }
        match mode {
            None if !vm.is_editing() && vm.fullscreen_tab().is_none() => {
                self.open_permission_prompt(tab, prompt, vm.tabs());
            }
            Some(PopMode::Permission) => {
                let changed = {
                    let mut st = self.state.borrow_mut();
                    let new = Some((tab, prompt));
                    let changed = st.permission != new;
                    st.permission = new;
                    changed
                };
                if changed {
                    self.render(vm.tabs());
                }
            }
            _ => {}
        }
    }

    /// Opens the key button's list for `tab`; the rows come with
    /// [`Pop::on_logins`].
    fn open_logins(&self, tab: TabId, tabs: &[TabView]) {
        {
            let mut st = self.state.borrow_mut();
            st.login_tab = Some(tab);
            st.login_rows.clear();
            st.logins_loaded = false;
        }
        self.open(PopMode::Logins, tabs);
    }

    /// The saved logins the worker read for `tab`.
    fn on_logins(&self, tab: u64, entries: &[app_core::LoginEntry], tabs: &[TabView]) {
        {
            let mut st = self.state.borrow_mut();
            if st.mode != Some(PopMode::Logins) || st.login_tab != Some(tab) {
                return;
            }
            st.login_rows = panels::login_rows(entries);
            st.logins_loaded = true;
        }
        self.render(tabs);
    }

    /// The browsers the worker found (the dots menu).
    fn on_import_sources(&self, sources: Vec<app_core::ImportSource>, tabs: &[TabView]) {
        {
            let mut st = self.state.borrow_mut();
            if st.mode != Some(PopMode::Menu) {
                return;
            }
            st.menu.sources = sources;
        }
        self.render(tabs);
    }

    /// An import ended: shows its result in the dots menu (when it is open).
    fn on_import(&self, csv: bool, outcome: &panels::ImportOutcome, tabs: &[TabView]) {
        {
            let mut st = self.state.borrow_mut();
            st.menu.status = panels::import_status(csv, outcome);
            if st.mode != Some(PopMode::Menu) {
                return;
            }
        }
        self.render(tabs);
    }

    /// Opens, refreshes or closes the save prompt to match the active tab's
    /// offer. It never interrupts another panel, never opens while the
    /// address field is open or the page is in full screen, and does not open
    /// again for an offer the user just answered.
    fn sync_login_prompt(&self, vm: &ViewModel) {
        let offer = vm.login_offer().map(|(tab, o)| (tab, o.clone()));
        let mode = self.state.borrow().mode;
        let Some((tab, offer)) = offer else {
            self.state.borrow_mut().suppressed = None;
            if mode == Some(PopMode::SaveLogin) {
                self.close();
            }
            return;
        };
        if self.state.borrow().suppressed == Some(tab) {
            return;
        }
        match mode {
            None if !vm.is_editing() && vm.fullscreen_tab().is_none() => {
                self.open_save_prompt(tab, offer, vm.tabs());
            }
            Some(PopMode::SaveLogin) => {
                let changed = {
                    let mut st = self.state.borrow_mut();
                    let changed = st.offer.as_ref() != Some(&offer) || st.login_tab != Some(tab);
                    st.offer = Some(offer);
                    st.login_tab = Some(tab);
                    changed
                };
                if changed {
                    self.render(vm.tabs());
                }
            }
            _ => {}
        }
    }

    /// Copies the open panel's state into its window and tells the host.
    fn render(&self, tabs: &[TabView]) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        // A protected window's tabs say so; the dots menu disables developer tools by it.
        {
            let mut st = self.state.borrow_mut();
            st.protected = tabs.iter().any(|t| t.protected);
            st.has_tab = !tabs.is_empty();
        }
        {
            let mut st = self.state.borrow_mut();
            if st.mode == Some(PopMode::Launchpad) {
                let kind = WindowKind::of(st.private, st.protected);
                let sections = launchpad::sections(
                    kind,
                    &st.launchpad.data,
                    tabs,
                    st.launchpad.sponsored,
                    crate::sponsored::shipped(),
                );
                // A section that is gone (or has no more than a row) is not "grown" any more.
                for s in &sections {
                    if !s.can_expand() {
                        st.launchpad.expanded[s.kind.index()] = false;
                    }
                }
                st.launchpad.sections = sections;
            }
        }
        let st = self.state.borrow();
        let Some(mode) = st.mode else {
            return;
        };
        let now = now_ms();
        let offset = self.utc_offset();
        let mut rows_for_host = 0;
        match mode {
            PopMode::History => {
                window.set_mode(0);
                let available = panels::history_available(st.private);
                window.set_note(SharedString::from(if available {
                    ""
                } else {
                    panels::PRIVATE_HISTORY_NOTE
                }));
                window.set_history_loaded(st.history.is_loaded());
                window.set_empty_text(SharedString::from(
                    if st.history.query().trim().is_empty() {
                        "No history"
                    } else {
                        "No results"
                    },
                ));
                let mut cache = self.icons.borrow_mut();
                let mut used = Vec::new();
                let items = if available {
                    st.history.items(now, offset)
                } else {
                    Vec::new()
                };
                let rows: Vec<HistoryRowItem> = items
                    .into_iter()
                    .map(|item| {
                        let icon = (item.kind == ItemKind::Page)
                            .then(|| favicon_for(tabs, &item.domain))
                            .flatten();
                        HistoryRowItem {
                            kind: match item.kind {
                                ItemKind::Day => 0,
                                ItemKind::Page => 1,
                                ItemKind::More => 2,
                            },
                            title: SharedString::from(item.title.as_str()),
                            subtitle: SharedString::from(item.domain.as_str()),
                            time: SharedString::from(item.time.as_str()),
                            url: SharedString::from(item.url.as_str()),
                            icon: icon.as_ref().map_or_else(slint::Image::default, |f| {
                                used.push(f.rgba.as_ptr() as usize);
                                cache.image(f)
                            }),
                            has_icon: icon.is_some(),
                        }
                    })
                    .collect();
                cache.images.retain(|k, _| used.contains(k));
                drop(cache);
                set_model(&self.history_rows, rows);
            }
            PopMode::Downloads => {
                window.set_mode(1);
                let available = panels::downloads_available(st.private);
                window.set_note(SharedString::from(if available {
                    ""
                } else {
                    panels::PRIVATE_DOWNLOADS_NOTE
                }));
                let rows: Vec<DownloadRowItem> = if available {
                    st.downloads.iter().map(download_row).collect()
                } else {
                    Vec::new()
                };
                rows_for_host = rows.len();
                set_model(&self.download_rows, rows);
            }
            PopMode::SaveLogin => {
                window.set_mode(2);
                window.set_note(SharedString::default());
                if let Some(offer) = &st.offer {
                    window.set_save_title(SharedString::from(panels::save_prompt_title(
                        &offer.origin,
                        offer.update,
                    )));
                    window.set_save_username(SharedString::from(offer.username.as_str()));
                }
                window.set_save_dots(SharedString::from(panels::PASSWORD_DOTS));
            }
            PopMode::Permission => {
                window.set_mode(5);
                window.set_note(SharedString::default());
                if let Some((_, prompt)) = &st.permission {
                    let lines = panels::permission_lines(&prompt.kinds);
                    window.set_perm_title(SharedString::from(panels::permission_title(
                        &prompt.origin,
                    )));
                    window.set_perm_lines(SharedString::from(lines.join("\n")));
                    rows_for_host = lines.len();
                }
                window.set_perm_remember_label(SharedString::from(panels::remember_label(
                    st.private,
                )));
            }
            PopMode::Logins => {
                window.set_mode(3);
                window.set_note(SharedString::default());
                window.set_logins_loaded(st.logins_loaded);
                window.set_logins_empty_text(SharedString::from(panels::NO_LOGINS_NOTE));
                let rows: Vec<LoginRowItem> = st
                    .login_rows
                    .iter()
                    .map(|r| LoginRowItem {
                        id: i32::try_from(r.id).unwrap_or(i32::MAX),
                        label: SharedString::from(r.label.as_str()),
                    })
                    .collect();
                rows_for_host = rows.len();
                set_model(&self.login_rows, rows);
            }
            PopMode::Groups => {
                window.set_mode(6);
                window.set_note(SharedString::default());
                if let Some(panel) = &st.groups {
                    window.set_groups_title(SharedString::from(panels::groups_title(&panel.kind)));
                    window.set_groups_selected(i32::try_from(panel.selected).unwrap_or(0));
                }
                let mut cache = self.icons.borrow_mut();
                let mut used = Vec::new();
                let rows: Vec<GroupRowItem> = st
                    .group_rows
                    .iter()
                    .map(|r| group_row_item(r, &mut cache, &mut used))
                    .collect();
                cache.images.retain(|k, _| used.contains(k));
                drop(cache);
                rows_for_host = rows.len();
                set_model(&self.group_rows, rows);
            }
            PopMode::Shield => {
                window.set_mode(7);
                window.set_note(SharedString::default());
                let (info, changed) = st
                    .shield
                    .as_ref()
                    .map_or((None, false), |s| (s.info.as_ref(), s.changed));
                let view = panels::shield_view(info, changed);
                window.set_shield_title(SharedString::from(view.title.as_str()));
                window.set_shield_page(SharedString::from(view.page_line.as_str()));
                window.set_shield_total(SharedString::from(view.total_line.as_str()));
                window.set_shield_empty(SharedString::from(if info.is_some() {
                    view.empty_text.as_str()
                } else {
                    ""
                }));
                window.set_shield_note(SharedString::from(view.note.as_str()));
                rows_for_host = view.domains.len();
                let domains: Vec<ShieldDomainItem> = view
                    .domains
                    .iter()
                    .map(|d| ShieldDomainItem {
                        domain: SharedString::from(d.domain.as_str()),
                        count: SharedString::from(d.count.as_str()),
                    })
                    .collect();
                set_model(&self.shield_domains, domains);
                let modes: Vec<ShieldModeItem> = view
                    .modes
                    .iter()
                    .map(|m| ShieldModeItem {
                        label: SharedString::from(m.label),
                        selected: m.selected,
                        enabled: m.enabled,
                    })
                    .collect();
                set_model(&self.shield_modes, modes);
            }
            PopMode::Launchpad => {
                window.set_mode(9);
                window.set_note(SharedString::default());
                let typed = launchpad::is_typed(&st.search_text);
                let search = self.search.borrow();
                window.set_launchpad_placeholder(SharedString::from(launchpad::PLACEHOLDER));
                window.set_launchpad_dark(self.main.upgrade().is_some_and(|m| m.get_app_dark()));
                window.set_launchpad_sponsored(st.launchpad.sponsored);
                window.set_search_hint(SharedString::from(launchpad::HINT));
                window.set_search_selected(i32::try_from(search.selected()).unwrap_or(0));
                let mut cache = self.icons.borrow_mut();
                let mut used = Vec::new();
                let rows: Vec<SuggestRow> = if typed {
                    search
                        .rows()
                        .iter()
                        .map(|r| suggest_row(r, &mut cache, &mut used))
                        .collect()
                } else {
                    Vec::new()
                };
                let sections: Vec<LaunchpadSection> = st
                    .launchpad
                    .sections
                    .iter()
                    .map(|s| {
                        let expanded = st.launchpad.expanded[s.kind.index()];
                        let tiles: Vec<LaunchpadTile> = s
                            .shown(expanded)
                            .iter()
                            .map(|t| LaunchpadTile {
                                label: SharedString::from(t.label.as_str()),
                                sub: SharedString::from(t.sub),
                                letter: SharedString::from(t.letter.as_str()),
                                fill: slint::Color::from_rgb_u8(t.color[0], t.color[1], t.color[2]),
                                icon: t.favicon.as_ref().map_or_else(slint::Image::default, |f| {
                                    used.push(f.rgba.as_ptr() as usize);
                                    cache.image(f)
                                }),
                                has_icon: t.favicon.is_some(),
                            })
                            .collect();
                        LaunchpadSection {
                            title: SharedString::from(s.kind.title()),
                            tiles: ModelRc::new(VecModel::from(tiles)),
                            can_more: s.can_expand(),
                            expanded,
                            link: SharedString::from(if expanded {
                                launchpad::LESS
                            } else {
                                launchpad::MORE
                            }),
                        }
                    })
                    .collect();
                cache.images.retain(|k, _| used.contains(k));
                drop(cache);
                let content = if typed {
                    launchpad::results_height(rows.len())
                } else {
                    launchpad::sections_height(&st.launchpad.sections, &st.launchpad.expanded)
                };
                #[allow(clippy::cast_possible_truncation)]
                window.set_launchpad_content_h(content as f32);
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                {
                    rows_for_host = content.max(0.0).round() as usize;
                }
                set_model(&self.search_rows, rows);
                // Replacing the sections' rows always (their tiles are models of their own).
                self.launchpad_rows.set_vec(sections);
            }
            PopMode::Menu => {
                window.set_mode(4);
                window.set_note(SharedString::default());
                let menu_rows = st.menu.rows(st.private, st.protected, st.has_tab);
                let selected = st.menu.selected_index(&menu_rows);
                window
                    .set_menu_selected(selected.and_then(|i| i32::try_from(i).ok()).unwrap_or(-1));
                #[allow(clippy::cast_possible_truncation)]
                window.set_menu_selected_y(panels::menu_selected_top(&menu_rows, selected) as f32);
                window.set_menu_blocking(st.blocking);
                window.set_menu_mode(
                    i32::try_from(panels::quick_mode_index(st.mode_choice)).unwrap_or(0),
                );
                let (zoom, zoom_enabled) = panels::quick_zoom(st.zoom, st.has_tab);
                window.set_menu_zoom(SharedString::from(zoom));
                window.set_menu_zoom_enabled(zoom_enabled);
                let rows: Vec<MenuRowItem> = menu_rows
                    .iter()
                    .map(|r| MenuRowItem {
                        label: SharedString::from(r.label.as_str()),
                        shortcut: SharedString::from(r.shortcut),
                        enabled: r.enabled,
                        separator: r.is_separator(),
                    })
                    .collect();
                window.set_menu_status(SharedString::from(st.menu.status_text(st.private)));
                window.set_menu_hint(SharedString::from(st.menu.hint_text(st.private)));
                window.set_menu_settings(st.menu.shows_settings_button(st.private));
                window.set_menu_status_units(
                    i32::try_from(st.menu.status_units(st.private)).unwrap_or(0),
                );
                rows_for_host = st.menu.host_height(st.private, st.protected, st.has_tab);
                set_model(&self.menu_rows, rows);
            }
        }
        let keyboard = !st.by_hover;
        drop(st);
        if let Some(host) = self.host.borrow().as_ref() {
            host(Some((mode, rows_for_host)), keyboard);
        }
    }

    /// The answer of the worker to a history request.
    fn on_history(
        &self,
        reply: (u64, usize, usize, Vec<app_core::HistoryEntry>),
        tabs: &[TabView],
    ) {
        let (seq, limit, offset, entries) = reply;
        let accepted = self
            .state
            .borrow_mut()
            .history
            .on_reply(seq, limit, offset, entries);
        if accepted {
            self.render(tabs);
        }
    }

    /// New download list: the panel (when it shows downloads) and the ring.
    fn on_downloads(&self, list: Vec<app_core::DownloadInfo>, tabs: &[TabView]) {
        let (ring, show) = {
            let mut st = self.state.borrow_mut();
            st.downloads = list;
            let ring = if panels::downloads_available(st.private) {
                panels::ring_state(&st.downloads)
            } else {
                Ring::Hidden
            };
            (ring, st.mode == Some(PopMode::Downloads))
        };
        if let Some(main) = self.main.upgrade() {
            match ring {
                Ring::Hidden => main.set_download_ring(0),
                Ring::Unknown => main.set_download_ring(2),
                Ring::Known(fraction) => {
                    main.set_download_path(SharedString::from(panels::ring_path(fraction)));
                    main.set_download_ring(1);
                }
            }
        }
        if show {
            self.render(tabs);
        }
    }

    /// The download behind a row id of the panel, if it still is in the list.
    fn download(&self, row: i32) -> Option<app_core::DownloadInfo> {
        self.state
            .borrow()
            .downloads
            .iter()
            .find(|d| d.row_id == i64::from(row))
            .cloned()
    }

    /// Show in Finder (`open -R <path>`), for a saved download's own path.
    fn reveal(&self, row: i32) {
        let Some(info) = self.download(row) else {
            return;
        };
        if !panels::row_actions(&info).reveal {
            return;
        }
        if let Some(args) = info.path.as_deref().and_then(panels::reveal_args)
            && let Err(err) = panels::run_open(&args)
        {
            eprintln!("tower: show in Finder failed: {err}");
        }
    }

    /// Opens a saved download's file; programs and scripts are shown in Finder instead.
    fn open_file(&self, row: i32) {
        let Some(info) = self.download(row) else {
            return;
        };
        if !panels::row_actions(&info).open {
            return;
        }
        if let Some(args) = info.path.as_deref().and_then(panels::open_or_reveal_args)
            && let Err(err) = panels::run_open(&args)
        {
            eprintln!("tower: opening a download failed: {err}");
        }
    }
}

/// The favicon of a tab on `domain`, if one is open (history keeps no icons).
fn favicon_for(tabs: &[TabView], domain: &str) -> Option<Favicon> {
    if domain.is_empty() {
        return None;
    }
    tabs.iter()
        .filter(|t| t.favicon.is_some() && short_domain(&t.url) == domain)
        .find_map(|t| t.favicon.clone())
}

/// One row of the group list.
fn group_row_item(
    row: &GroupListRow,
    cache: &mut IconCache,
    used: &mut Vec<usize>,
) -> GroupRowItem {
    GroupRowItem {
        title: SharedString::from(row.title.as_str()),
        subtitle: SharedString::from(row.subtitle.as_str()),
        letter: SharedString::from(row.letter.as_str()),
        tile_color: slint::Color::from_rgb_u8(row.color[0], row.color[1], row.color[2]),
        icon: row
            .favicon
            .as_ref()
            .map_or_else(slint::Image::default, |f| {
                used.push(f.rgba.as_ptr() as usize);
                cache.image(f)
            }),
        has_icon: row.favicon.is_some(),
        active: row.active,
        count: i32::try_from(row.count).unwrap_or(i32::MAX),
        closable: row.closable,
    }
}

/// One row of the downloads panel.
fn download_row(info: &app_core::DownloadInfo) -> DownloadRowItem {
    use app_core::DownloadState;
    let actions = panels::row_actions(info);
    let live = matches!(
        info.state,
        DownloadState::InProgress | DownloadState::Paused
    ) && info.live;
    let fraction = panels::progress_fraction(info);
    #[allow(clippy::cast_possible_truncation)]
    DownloadRowItem {
        row_id: i32::try_from(info.row_id).unwrap_or(i32::MAX),
        name: SharedString::from(info.file_name.as_str()),
        badge: SharedString::from(panels::extension_badge(&info.file_name)),
        status: SharedString::from(panels::download_status(info)),
        show_progress: live,
        progress: fraction.unwrap_or(0.0) as f32,
        indeterminate: live && fraction.is_none(),
        paused: info.state == DownloadState::Paused,
        failed: info.state == DownloadState::Failed,
        can_pause: actions.pause,
        can_resume: actions.resume,
        can_cancel: actions.cancel,
        can_reveal: actions.reveal,
        can_open: actions.open,
    }
}

/// Replaces a model's rows when they differ.
fn set_model<T: Clone + PartialEq + 'static>(model: &VecModel<T>, rows: Vec<T>) {
    if model.iter().ne(rows.iter().cloned()) {
        model.set_vec(rows);
    }
}

/// Everything the suggestion panel needs besides the view-model.
#[derive(Clone)]
struct Suggest {
    window: slint::Weak<SuggestWindow>,
    panel: Rc<RefCell<Panel>>,
    rows: Rc<VecModel<SuggestRow>>,
    icons: Rc<RefCell<IconCache>>,
    /// Asks the worker for answers about new text.
    ask: Rc<dyn Fn(Request)>,
    /// Tells the native host how many rows show (0 hides the panel).
    host: Rc<RefCell<Option<PanelHost>>>,
    fader: Rc<RefCell<Option<Fader>>>,
    motion: Rc<RefCell<RowsMotion>>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Slint images made from favicons, so one icon is converted once and a tile
/// whose icon did not change compares equal (its element keeps running).
/// Keyed by the address of the icon's shared pixels; the entry also holds the
/// icon, which keeps that address from being reused while the entry lives.
#[derive(Default)]
pub struct IconCache {
    images: HashMap<usize, (Favicon, slint::Image)>,
}

impl IconCache {
    /// The Slint image of `icon`, converted on first use.
    fn image(&mut self, icon: &Favicon) -> slint::Image {
        let key = icon.rgba.as_ptr() as usize;
        self.images
            .entry(key)
            .or_insert_with(|| {
                let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
                    &icon.rgba,
                    icon.width,
                    icon.height,
                );
                (icon.clone(), slint::Image::from_rgba8(buf))
            })
            .1
            .clone()
    }
}

/// What the native host of the blank tab is told: whether the page area is blank (the window's
/// native page view is hidden while it is).
type BlankHost = Rc<dyn Fn(bool)>;

/// Writes one setting (`key`, `value`); set by the application ([`Shell::set_settings_writer`]).
type SettingWriter = Rc<dyn Fn(&str, &str)>;

/// The blank tab: it shows no page (the page area stays empty, the window's plain background
/// shows) and the Launchpad opens over it (see `launchpad::auto_open`). Cheap to clone.
#[derive(Clone)]
struct BlankTab {
    window: slint::Weak<ShellWindow>,
    /// What the last update saw, to decide about opening the Launchpad.
    seen: Rc<Cell<Seen>>,
    host: Rc<RefCell<Option<BlankHost>>>,
    /// Stores a setting (the sponsored switch of the Launchpad's menu).
    writer: Rc<RefCell<Option<SettingWriter>>>,
}

impl BlankTab {
    /// An update of the window's tabs: shows or hides the blank page area, tells the native
    /// host when that changed, and returns whether the Launchpad should open now and whether
    /// the one opened over this blank tab should close (the tab got a page).
    fn sync(&self, vm: &ViewModel, fullscreen: bool) -> (bool, bool) {
        let now = Seen {
            blank: launchpad::blank_shown(vm.active_tab(), fullscreen),
            tab: vm.active_id(),
        };
        let before = self.seen.replace(now);
        if let Some(window) = self.window.upgrade() {
            window.set_blank_visible(now.blank);
        }
        if before.blank != now.blank {
            let host = self.host.borrow().clone();
            if let Some(host) = host {
                host(now.blank);
            }
        }
        (
            launchpad::auto_open(before, now),
            launchpad::auto_close(before, now),
        )
    }

    /// Stores a setting through the application (nothing happens without a writer).
    fn write(&self, key: &str, value: &str) {
        let writer = self.writer.borrow().clone();
        if let Some(writer) = writer {
            writer(key, value);
        }
    }
}

/// What every input callback needs.
#[derive(Clone)]
struct Ctx {
    window: slint::Weak<ShellWindow>,
    vm: Rc<RefCell<ViewModel>>,
    sink: Sink,
    tiles: Rc<VecModel<TileItem>>,
    icons: Rc<RefCell<IconCache>>,
    suggest: Suggest,
    pop: Pop,
    blank: BlankTab,
}

impl Ctx {
    /// Runs `f` on the view-model, sends its commands, then refreshes the UI.
    /// The suggestion panel closes as soon as the address field is not open.
    fn act(&self, f: impl FnOnce(&mut ViewModel) -> Vec<Command>) {
        let cmds = f(&mut self.vm.borrow_mut());
        for c in cmds {
            (self.sink)(c);
        }
        if !self.vm.borrow().is_editing() {
            self.suggest.panel.borrow_mut().close();
        } else {
            // Opening the address field closes the history / downloads panel.
            self.pop.close();
        }
        if let Some(ui) = self.window.upgrade() {
            render(&ui, &self.vm.borrow(), &self.tiles, &self.icons);
        }
        self.suggest.render();
        self.pop.sync_permission_prompt(&self.vm.borrow());
        self.pop.sync_login_prompt(&self.vm.borrow());
        self.pop.sync_groups(&self.vm.borrow());
        self.pop.sync_search(&self.vm.borrow());
        self.pop.sync_menu(&self.vm.borrow());
    }

    /// Enter or a click on a typed result row of the Launchpad (`index`, or the selected row for
    /// `None`): the panel closes, then an open tab is switched to and every other row
    /// opens in a new tab after the active one ([`crate::suggest::search_action`]).
    fn search_choose(&self, index: Option<usize>) {
        let choice = {
            let panel = self.pop.search.borrow();
            let text = self.pop.state.borrow().search_text.clone();
            if !self.pop.search_active() {
                return;
            }
            panel.choose_row(index.unwrap_or_else(|| panel.selected()), &text)
        };
        let action = crate::suggest::search_action(choice);
        match action {
            SearchAction::Nothing => {}
            SearchAction::Switch(id) => {
                self.pop.close();
                self.act(|m| m.activate_tab(id));
            }
            SearchAction::NewTab(text) => {
                self.pop.close();
                self.act(|m| m.open_in_new_tab(&text));
            }
        }
    }

    /// ↑ (`-1`) / ↓ (`1`) in the Launchpad's results: the suggestion panel's own step (wraps).
    fn search_step(&self, delta: i32) {
        if !self.pop.search_active() {
            return;
        }
        let _ = self.pop.search.borrow_mut().step(delta);
        self.pop.render(self.vm.borrow().tabs());
    }

    /// The new-tab button, ⌘T or ⌘K: opens the Launchpad over the current page, or closes it when
    /// it is the open one ([`launchpad::launchpad_toggle`]). Opening ends address editing and
    /// replaces any other panel: one at a time. It needs no tab and writes nothing.
    fn toggle_launchpad(&self) {
        let open = self.pop.state.borrow().mode;
        match launchpad::launchpad_toggle(open) {
            launchpad::LaunchpadToggle::Close => self.pop.close(),
            launchpad::LaunchpadToggle::Open => {
                self.leave_editing();
                self.pop.open_launchpad(self.vm.borrow().tabs());
            }
        }
    }

    /// A click on tile `tile` of section `section` of the Launchpad: the panel closes, then an
    /// open tab is switched to and every other tile opens in a new tab after the active one
    /// ([`launchpad::tile_action`]); the page under the panel is never navigated.
    fn launchpad_tile(&self, section: i32, tile: i32) {
        let action = {
            let st = self.pop.state.borrow();
            if st.mode != Some(PopMode::Launchpad) {
                return;
            }
            let (Ok(si), Ok(ti)) = (usize::try_from(section), usize::try_from(tile)) else {
                return;
            };
            let Some(s) = st.launchpad.sections.get(si) else {
                return;
            };
            let Some(t) = s.shown(st.launchpad.expanded[s.kind.index()]).get(ti) else {
                return;
            };
            launchpad::tile_action(t)
        };
        match action {
            SearchAction::Nothing => {}
            SearchAction::Switch(id) => {
                self.pop.close();
                self.act(|m| m.activate_tab(id));
            }
            SearchAction::NewTab(text) => {
                self.pop.close();
                self.act(|m| m.open_in_new_tab(&text));
            }
        }
    }

    /// "Daha fazla" / "Daha az" of section `section`: grows or shrinks it in place.
    fn launchpad_more(&self, section: i32) {
        {
            let mut st = self.pop.state.borrow_mut();
            if st.mode != Some(PopMode::Launchpad) {
                return;
            }
            let Some(kind) = usize::try_from(section)
                .ok()
                .and_then(|i| st.launchpad.sections.get(i))
                .filter(|s| s.can_expand())
                .map(|s| s.kind.index())
            else {
                return;
            };
            st.launchpad.expanded[kind] = !st.launchpad.expanded[kind];
        }
        self.pop.render(self.vm.borrow().tabs());
    }

    /// The dots menu's "Sponsorlu kısayollar" switch: the `newtab.show_sponsored` setting (the
    /// Settings panel has the same switch), stored through the settings worker.
    fn launchpad_toggle_sponsored(&self) {
        if self.pop.state.borrow().mode != Some(PopMode::Launchpad) {
            return;
        }
        let on = !self.pop.state.borrow().launchpad.sponsored;
        self.blank.write(
            app_core::NEWTAB_SPONSORED_KEY,
            if on { "on" } else { "off" },
        );
        self.pop.set_sponsored(on, self.vm.borrow().tabs());
    }

    /// A click on a quick setting: the dots menu stays open, and one that hover opened is
    /// kept open from now on (as any click in it). False when the menu is not open.
    fn quick_click(&self) -> bool {
        if self.pop.state.borrow().mode != Some(PopMode::Menu) {
            return false;
        }
        self.pop.pin(PopMode::Menu, self.vm.borrow().tabs());
        true
    }

    /// The quick "Ad blocking" switch.
    fn quick_blocking(&self) {
        if !self.quick_click() {
            return;
        }
        let (mode, on) = {
            let st = self.pop.state.borrow();
            (st.mode_choice, !st.blocking)
        };
        self.blank
            .write(panels::MENU_BLOCKING_KEY, panels::quick_blocking_value(on));
        self.pop.set_quick(mode, on, self.vm.borrow().tabs());
    }

    /// A segment of the quick theme mode.
    fn quick_mode(&self, index: i32) {
        if !self.quick_click() {
            return;
        }
        let Some((value, mode)) = panels::quick_mode_at(index) else {
            return;
        };
        let blocking = self.pop.state.borrow().blocking;
        self.blank.write(app_core::MODE_KEY, value);
        self.pop.set_quick(mode, blocking, self.vm.borrow().tabs());
    }

    /// The quick zoom: "−" (-1), the percent (0, back to 100 %) and "+" (1).
    fn quick_zoom(&self, step: i32) {
        if !self.quick_click() {
            return;
        }
        let action = match step {
            -1 => ZoomAction::Out,
            1 => ZoomAction::In,
            _ => ZoomAction::Reset,
        };
        self.act(|m| m.zoom(action));
    }

    /// The dots menu's "Ayarlar…": closes the panel and opens the settings panel (⌘,).
    fn launchpad_settings(&self) {
        self.pop.close();
        (self.sink)(Command::ShowSettings(None));
    }

    /// A click on a group tile (`group` is its index, -1 for the "+N" tile):
    /// a site with one tab is no group, so its tile just activates that tab
    /// (any open list closes); a group of two or more tabs and the "+N" tile
    /// open the list, or close it on a second click.
    fn show_group_list(&self, group: i32) {
        self.leave_editing();
        if let Ok(g) = usize::try_from(group) {
            let single = self.vm.borrow().group_is_single(g);
            if single {
                self.pop.close();
                self.act(|m| m.click_group(g));
                return;
            }
        }
        let vm = self.vm.borrow();
        let kind = match usize::try_from(group) {
            Ok(g) => match vm.group_site(g) {
                Some(site) => GroupListKind::Tabs { site },
                None => return,
            },
            Err(_) => GroupListKind::Hidden,
        };
        self.pop.toggle_groups(kind, &vm);
    }

    /// The tab of row `index` of the open group list, and whether it has a ✕.
    fn group_row(&self, index: i32) -> Option<(TabId, bool)> {
        let st = self.pop.state.borrow();
        if st.mode != Some(PopMode::Groups) {
            return None;
        }
        let row = st.group_rows.get(usize::try_from(index).ok()?)?;
        Some((row.tab, row.closable))
    }

    /// A click on row `index` (or Enter on the selected one): the list
    /// closes and the row's tab (or the collapsed group's last active tab) opens.
    fn groups_pick(&self, index: i32) {
        let Some((tab, _)) = self.group_row(index) else {
            return;
        };
        self.pop.close();
        self.act(|m| m.activate_tab(tab));
    }

    /// The ✕ of row `index`: closes that tab. The list stays open and
    /// follows the tabs ([`Pop::sync_groups`]), and closes with the group's last tab.
    fn groups_close_row(&self, index: i32) {
        let Some((tab, true)) = self.group_row(index) else {
            return;
        };
        self.act(|m| m.close_tab(tab));
    }

    /// ↑ / ↓ in the group list.
    fn groups_step(&self, delta: i32) {
        {
            let mut st = self.pop.state.borrow_mut();
            let len = st.group_rows.len();
            let Some(panel) = st.groups.as_mut() else {
                return;
            };
            panel.step(delta, len);
        }
        self.pop.render(self.vm.borrow().tabs());
    }

    /// Enter in the group list: picks the selected row.
    fn groups_enter(&self) {
        let selected = self.pop.state.borrow().groups.as_ref().map(|p| p.selected);
        if let Some(i) = selected.and_then(|i| i32::try_from(i).ok()) {
            self.groups_pick(i);
        }
    }

    /// A click on the shield in the right pill: opens (or closes) the shield
    /// popover of the active page.
    fn toggle_shield(&self) {
        self.leave_editing();
        let vm = self.vm.borrow();
        if let Some(tab) = vm.active_id() {
            self.pop.toggle_shield(tab, vm.tabs());
        }
    }

    /// The pointer came onto (`inside`) or left the right pill's button `which`
    /// (0 shield, 1 downloads, 2 dots menu).
    fn pill_hover(&self, which: i32, inside: bool) {
        let mode = match which {
            0 => PopMode::Shield,
            1 => PopMode::Downloads,
            2 => PopMode::Menu,
            _ => return,
        };
        if inside {
            self.pop.hover.borrow_mut().enter(mode);
        } else {
            self.pop.hover.borrow_mut().leave(mode);
        }
        self.pill_tick();
    }

    /// What is open, for the hover rules. A pill menu may replace the Launchpad (as a click
    /// does) while nothing is typed in it; never another panel, never while the address
    /// field is open.
    fn pill_surface(&self) -> panels::PillSurface {
        let editing = self.vm.borrow().is_editing();
        let st = self.pop.state.borrow();
        match st.mode {
            Some(mode @ (PopMode::Downloads | PopMode::Menu | PopMode::Shield)) => {
                panels::PillSurface::Menu {
                    mode,
                    by_hover: st.by_hover,
                }
            }
            None if !editing => panels::PillSurface::Nothing,
            Some(PopMode::Launchpad) if !editing && st.search_text.is_empty() => {
                panels::PillSurface::Nothing
            }
            _ => panels::PillSurface::Other,
        }
    }

    /// Runs the hover rules once and, while a delay is running, schedules the next run.
    fn pill_tick(&self) {
        let probe = self.pop.pointer.borrow().clone();
        let pointer = probe.map_or_else(Default::default, |p| p());
        let surface = self.pill_surface();
        let step = self.pop.hover.borrow_mut().tick(now_ms(), pointer, surface);
        match step {
            panels::HoverStep::Stay => {}
            panels::HoverStep::Open(mode) => self.pill_open(mode, surface),
            panels::HoverStep::Close => self.pop.close(),
        }
        let waiting = self.pop.hover.borrow().waiting(self.pill_surface());
        if waiting && !self.pop.hover_scheduled.replace(true) {
            let ctx = self.clone();
            slint::Timer::single_shot(HOVER_TICK, move || {
                ctx.pop.hover_scheduled.set(false);
                ctx.pill_tick();
            });
        }
    }

    /// Opens the pill menu `mode` for the pointer. A switch from a clicked menu stays
    /// clicked: it does not start to close by itself.
    fn pill_open(&self, mode: PopMode, from: panels::PillSurface) {
        let by_hover = !matches!(
            from,
            panels::PillSurface::Menu {
                by_hover: false,
                ..
            }
        );
        let vm = self.vm.borrow();
        if mode == PopMode::Shield {
            let Some(tab) = vm.active_id() else {
                return;
            };
            self.pop.state.borrow_mut().shield = Some(ShieldState {
                tab,
                info: None,
                changed: false,
            });
        }
        self.pop.open_as(mode, vm.tabs(), by_hover);
    }

    /// A pick of segment `index` (0 Strict, 1 Balanced, 2 Off) of the shield's
    /// mode picker. The worker stores it and reloads the page
    /// ([`panels::Request::SetSiteMode`]); nothing runs here.
    fn shield_pick(&self, index: i32) {
        let picked = match index {
            0 => app_core::PrivacyMode::Strict,
            1 => app_core::PrivacyMode::Balanced,
            2 => app_core::PrivacyMode::Off,
            _ => return,
        };
        let request = {
            let mut st = self.pop.state.borrow_mut();
            if st.mode != Some(PopMode::Shield) {
                return;
            }
            let Some(shield) = st.shield.as_mut() else {
                return;
            };
            let Some(info) = shield.info.as_ref() else {
                return;
            };
            let (Some(host), Some(action)) = (info.host.clone(), panels::mode_action(info, picked))
            else {
                return;
            };
            shield.changed = true;
            panels::Request::SetSiteMode {
                tab: shield.tab,
                host,
                action,
            }
        };
        (self.pop.ask)(request);
        self.pop.render(self.vm.borrow().tabs());
    }

    /// "Privacy settings…": closes the popover and opens the settings panel on its Privacy
    /// section (also when the window is open already).
    fn shield_settings(&self) {
        self.pop.close();
        (self.sink)(Command::ShowSettings(Some(Section::Privacy)));
    }

    /// Esc, a click outside or "Not now": closes the open panel; the save
    /// prompt also drops the login it offered.
    fn cancel_pop(&self) {
        let tab = {
            let mut st = self.pop.state.borrow_mut();
            let tab = (st.mode == Some(PopMode::SaveLogin))
                .then_some(st.login_tab)
                .flatten();
            st.suppressed = tab.or(st.suppressed);
            tab
        };
        if let Some(tab) = tab {
            (self.sink)(Command::DismissLoginOffer(tab));
        }
        // Esc or a click outside on the permission prompt: block this time only.
        self.answer_permission(false, false);
        self.pop.close();
    }

    /// "Allow" or "Block" in the permission prompt (also Esc: block, no
    /// remember). Does nothing when that prompt is not open.
    fn answer_permission(&self, allow: bool, remember: bool) {
        let answered = {
            let mut st = self.pop.state.borrow_mut();
            if st.mode != Some(PopMode::Permission) {
                return;
            }
            let answered = st.permission.take();
            st.answered_request = answered.as_ref().map(|(_, p)| p.request_id);
            answered
        };
        if let Some((tab, _)) = answered {
            (self.sink)(Command::AnswerPermission {
                tab,
                allow,
                remember,
            });
        }
    }

    /// The prompt's buttons: answers, then closes the panel.
    fn answer_permission_and_close(&self, allow: bool, remember: bool) {
        self.answer_permission(allow, remember);
        self.pop.close();
    }

    /// "Save" in the save prompt.
    fn save_offered_login(&self) {
        let tab = {
            let mut st = self.pop.state.borrow_mut();
            let tab = (st.mode == Some(PopMode::SaveLogin))
                .then_some(st.login_tab)
                .flatten();
            st.suppressed = tab.or(st.suppressed);
            tab
        };
        if let Some(tab) = tab {
            (self.sink)(Command::SaveLoginOffer(tab));
        }
        self.pop.close();
    }

    /// The key button: lists the saved logins of the active page.
    fn open_logins(&self) {
        let target = self.vm.borrow().login_list_target();
        let Some((tab, url)) = target else {
            return;
        };
        self.leave_editing();
        (self.pop.ask)(panels::Request::Logins { tab, url });
        self.pop.open_logins(tab, self.vm.borrow().tabs());
    }

    /// A pick in the saved logins list: fills it into the page.
    fn fill_login(&self, login_id: i32) {
        let tab = {
            let st = self.pop.state.borrow();
            (st.mode == Some(PopMode::Logins))
                .then_some(st.login_tab)
                .flatten()
        };
        if let Some(tab) = tab {
            (self.sink)(Command::FillLogin {
                tab,
                login_id: i64::from(login_id),
            });
        }
        self.pop.close();
    }

    /// The right pill's dots button: opens (or closes) the dots menu.
    fn toggle_menu(&self) {
        self.leave_editing();
        let vm = self.vm.borrow();
        self.pop.toggle(PopMode::Menu, vm.tabs());
    }

    /// A click (or Enter) on row `index` of the dots menu. Nothing happens for a separator, a
    /// disabled row, or an import while another import runs. A row that runs an action closes
    /// the menu first and then runs it; a row that opens a panel (History, Downloads, Privacy)
    /// replaces the menu (one panel at a time). A browser imports bookmarks and history; the CSV
    /// row asks for a file first and imports its passwords.
    fn menu_pick(&self, index: i32) {
        let row = {
            let st = self.pop.state.borrow();
            if st.mode != Some(PopMode::Menu) {
                return;
            }
            let rows = st.menu.rows(st.private, st.protected, st.has_tab);
            let Some(row) = usize::try_from(index)
                .ok()
                .and_then(|i| rows.get(i).cloned())
            else {
                return;
            };
            if !st.menu.can_start(&row) {
                return;
            }
            row
        };
        match row.action {
            panels::MenuAction::Separator => return,
            panels::MenuAction::NewTab => {
                // "New tab" opens the Launchpad (replacing the menu), like the button and ⌘T.
                self.toggle_launchpad();
                return;
            }
            panels::MenuAction::NewWindow => {
                self.pop.close();
                self.act(|m| m.new_window(false));
                return;
            }
            panels::MenuAction::NewPrivateWindow => {
                self.pop.close();
                self.act(|m| m.new_window(true));
                return;
            }
            panels::MenuAction::History => {
                let vm = self.vm.borrow();
                self.pop.open(PopMode::History, vm.tabs());
                return;
            }
            panels::MenuAction::Downloads => {
                let vm = self.vm.borrow();
                self.pop.open(PopMode::Downloads, vm.tabs());
                return;
            }
            panels::MenuAction::Bookmarks => {
                self.pop.close();
                match self.window.upgrade() {
                    Some(ui) => ui.invoke_start_bookmarks(),
                    None => self.show_bookmarks(),
                }
                return;
            }
            panels::MenuAction::Privacy => {
                self.toggle_shield();
                return;
            }
            panels::MenuAction::Find => {
                self.pop.close();
                match self.window.upgrade() {
                    Some(ui) => ui.invoke_start_find(),
                    None => self.act(ViewModel::open_find),
                }
                return;
            }
            panels::MenuAction::Print => {
                self.pop.close();
                self.act(ViewModel::print);
                return;
            }
            panels::MenuAction::Settings => {
                self.pop.close();
                (self.sink)(Command::ShowSettings(None));
                return;
            }
            panels::MenuAction::DevTools => {
                self.pop.close();
                self.act(ViewModel::toggle_dev_tools);
                return;
            }
            panels::MenuAction::Quit => {
                self.pop.close();
                (self.sink)(Command::Quit);
                return;
            }
            panels::MenuAction::Browser(_) | panels::MenuAction::Csv => {}
        }
        let tab = self.vm.borrow().active_id();
        let Some(tab) = tab else {
            self.pop.state.borrow_mut().menu.status = panels::MenuStatus::Message {
                text: "Open a page first".to_owned(),
                hint: None,
            };
            self.pop.render(self.vm.borrow().tabs());
            return;
        };
        let (source, what) = match row.action {
            panels::MenuAction::Browser(source) => (
                source,
                app_core::ImportWhat {
                    bookmarks: true,
                    history: true,
                    passwords: false,
                },
            ),
            panels::MenuAction::Csv => {
                let picker = self.pop.picker.borrow().clone();
                let Some(path) = picker.and_then(|pick| pick()) else {
                    return;
                };
                (
                    app_core::ImportSource::PasswordCsv(path),
                    app_core::ImportWhat {
                        bookmarks: false,
                        history: false,
                        passwords: true,
                    },
                )
            }
            // Every other action returned above.
            _ => return,
        };
        self.pop.state.borrow_mut().menu.status = panels::MenuStatus::Importing;
        (self.pop.ask)(panels::Request::Import { tab, source, what });
        self.pop.render(self.vm.borrow().tabs());
    }

    /// The "Open System Settings" button: shows the Full Disk Access pane.
    fn open_full_disk_settings(&self) {
        if let Err(err) = panels::run_open(&panels::settings_args()) {
            eprintln!("tower: cannot open System Settings: {err}");
        }
    }

    /// ↑ (`delta` -1) / ↓ (1) in the dots menu: moves the selection over the enabled rows.
    fn menu_step(&self, delta: i32) {
        {
            let mut st = self.pop.state.borrow_mut();
            if st.mode != Some(PopMode::Menu) {
                return;
            }
            let rows = st.menu.rows(st.private, st.protected, st.has_tab);
            st.menu.step(&rows, delta);
        }
        self.pop.render(self.vm.borrow().tabs());
    }

    /// Enter in the dots menu: runs the selected row (nothing when none is selected).
    fn menu_enter(&self) {
        let index = {
            let st = self.pop.state.borrow();
            if st.mode != Some(PopMode::Menu) {
                return;
            }
            let rows = st.menu.rows(st.private, st.protected, st.has_tab);
            st.menu.selected_index(&rows)
        };
        if let Some(i) = index.and_then(|i| i32::try_from(i).ok()) {
            self.menu_pick(i);
        }
    }

    /// Closes the address field (and so its suggestion panel) before the
    /// history / downloads panel opens: one overlay panel at a time.
    fn leave_editing(&self) {
        if self.vm.borrow().is_editing() {
            self.act(|m| {
                m.end_edit();
                Vec::new()
            });
            if let Some(ui) = self.window.upgrade() {
                ui.invoke_finish_edit();
            }
        }
    }

    /// ⌘⌥B: opens the address field empty, with the list of all bookmarks.
    fn show_bookmarks(&self) {
        self.act(|m| {
            m.begin_edit();
            m.edit_address("");
            Vec::new()
        });
        self.ask_list();
    }

    /// Shows the bookmark list in the panel and asks the worker for it.
    fn ask_list(&self) {
        let request = {
            let vm = self.vm.borrow();
            self.suggest
                .panel
                .borrow_mut()
                .show_all(vm.tabs(), vm.active_id(), now_ms())
        };
        (self.suggest.ask)(request);
        self.suggest.render();
    }

    /// Opens the chosen suggestion (Enter or a click) and closes the panel.
    fn open_choice(&self, choice: Choice) {
        self.suggest.panel.borrow_mut().close();
        match choice {
            Choice::Open(text) => self.act(|m| m.submit_address(&text)),
            Choice::Switch(id) => self.act(|m| {
                let commands = m.activate_tab(id);
                m.end_edit();
                commands
            }),
        }
    }
}

impl Suggest {
    /// Copies the panel's rows and selection into its window and tells the host.
    fn render(&self) {
        let panel = self.panel.borrow();
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let count = if panel.is_open() {
            panel.rows().len()
        } else {
            0
        };
        let mut cache = self.icons.borrow_mut();
        let mut used = Vec::new();
        let rows: Vec<SuggestRow> = panel
            .rows()
            .iter()
            .map(|r| suggest_row(r, &mut cache, &mut used))
            .collect();
        cache.images.retain(|k, _| used.contains(k));
        drop(cache);
        if self.rows.iter().ne(rows.iter().cloned()) {
            self.rows.set_vec(rows);
        }
        window.set_selected(i32::try_from(panel.selected()).unwrap_or(0));
        window.set_hovered(
            panel
                .hovered()
                .and_then(|h| i32::try_from(h).ok())
                .unwrap_or(-1),
        );
        drop(panel);
        let opening = self.motion.borrow_mut().rows(count);
        if count == 0 {
            window.set_panel_in(false);
        }
        if let Some(host) = self.host.borrow().as_ref() {
            host(count);
        }
        if let Some(ticket) = opening {
            fade(&self.fader, PopFade::Clear);
            let (motion, fader, weak) = (self.motion.clone(), self.fader.clone(), window.as_weak());
            slint::Timer::single_shot(POP_IN_DELAY, move || {
                if let Some(window) = weak.upgrade()
                    && motion.borrow().due(ticket)
                {
                    window.set_panel_in(true);
                    let ms = window.global::<Theme>().get_search_ms();
                    fade(&fader, PopFade::In(token(ms)));
                }
            });
        }
    }
}

fn suggest_row(row: &Row, cache: &mut IconCache, used: &mut Vec<usize>) -> SuggestRow {
    SuggestRow {
        kind: match row.kind {
            RowKind::Go => 0,
            RowKind::Search => 1,
            RowKind::Tab => 2,
            RowKind::History => 3,
            RowKind::Web => 4,
            RowKind::Bookmark => 5,
        },
        title: SharedString::from(row.title.as_str()),
        subtitle: SharedString::from(row.subtitle.as_str()),
        hint: SharedString::from(row.hint.as_str()),
        icon: row
            .favicon
            .as_ref()
            .map_or_else(slint::Image::default, |f| {
                used.push(f.rgba.as_ptr() as usize);
                cache.image(f)
            }),
        has_icon: row.favicon.is_some(),
    }
}

/// Connects the history / downloads panel's callbacks.
fn wire_pop(window: &PopWindow, ctx: &Ctx) {
    let c = ctx.clone();
    window.on_dismiss(move || c.cancel_pop());
    let c = ctx.clone();
    window.on_not_now(move || c.cancel_pop());
    let c = ctx.clone();
    window.on_save_login(move || c.save_offered_login());
    let c = ctx.clone();
    window.on_answer_permission(move |allow, remember| {
        c.answer_permission_and_close(allow, remember);
    });
    let c = ctx.clone();
    window.on_pick_login(move |id| c.fill_login(id));
    let c = ctx.clone();
    window.on_menu_pick(move |index| c.menu_pick(index));
    let c = ctx.clone();
    window.on_menu_step(move |delta| c.menu_step(delta));
    let c = ctx.clone();
    window.on_menu_enter(move || c.menu_enter());
    let c = ctx.clone();
    window.on_quick_blocking(move || c.quick_blocking());
    let c = ctx.clone();
    window.on_quick_mode(move |index| c.quick_mode(index));
    let c = ctx.clone();
    window.on_quick_zoom(move |step| c.quick_zoom(step));
    let c = ctx.clone();
    window.on_groups_pick(move |index| c.groups_pick(index));
    let c = ctx.clone();
    window.on_groups_close_row(move |index| c.groups_close_row(index));
    let c = ctx.clone();
    window.on_groups_step(move |delta| c.groups_step(delta));
    let c = ctx.clone();
    window.on_groups_enter(move || c.groups_enter());
    let c = ctx.clone();
    window.on_open_settings(move || c.open_full_disk_settings());
    let c = ctx.clone();
    window.on_shield_pick(move |index| c.shield_pick(index));
    let c = ctx.clone();
    window.on_shield_settings(move || c.shield_settings());
    let c = ctx.clone();
    window.on_search_edited(move |text| c.pop.search_edited(&text, &c.vm.borrow()));
    let c = ctx.clone();
    window.on_search_pick(move |index| c.search_choose(usize::try_from(index).ok()));
    let c = ctx.clone();
    window.on_search_step(move |delta| c.search_step(delta));
    let c = ctx.clone();
    window.on_search_enter(move || c.search_choose(None));
    let c = ctx.clone();
    window.on_launchpad_tile(move |section, tile| c.launchpad_tile(section, tile));
    let c = ctx.clone();
    window.on_launchpad_more(move |section| c.launchpad_more(section));
    let c = ctx.clone();
    window.on_launchpad_toggle_sponsored(move || c.launchpad_toggle_sponsored());
    let c = ctx.clone();
    window.on_launchpad_settings(move || c.launchpad_settings());
    let c = ctx.clone();
    window.on_toggle_launchpad(move || c.toggle_launchpad());
    let c = ctx.clone();
    window.on_toggle_history(move || {
        let vm = c.vm.borrow();
        c.pop.toggle(PopMode::History, vm.tabs());
    });
    let c = ctx.clone();
    window.on_toggle_downloads(move || {
        let vm = c.vm.borrow();
        c.pop.toggle(PopMode::Downloads, vm.tabs());
    });
    let c = ctx.clone();
    window.on_query_edited(move |text| {
        let ask = c.pop.state.borrow_mut().history.set_query(&text);
        (c.pop.ask)(panels::Request::History(ask));
    });
    let c = ctx.clone();
    window.on_open_url(move |url| {
        // The page opens in the current tab; the panel closes.
        c.pop.close();
        c.act(|m| m.submit_address(&url));
    });
    let c = ctx.clone();
    window.on_delete_url(move |url| {
        c.pop.state.borrow_mut().history.remove_url(&url);
        (c.pop.ask)(panels::Request::DeleteUrl(url.to_string()));
        c.pop.render(c.vm.borrow().tabs());
    });
    let c = ctx.clone();
    window.on_show_more(move || {
        let ask = c.pop.state.borrow_mut().history.show_more();
        if let Some(ask) = ask {
            (c.pop.ask)(panels::Request::History(ask));
        }
    });
    let c = ctx.clone();
    window.on_clear_confirmed(move |range| {
        let range = match range {
            0 => app_core::HistoryRange::LastHour,
            1 => app_core::HistoryRange::Today,
            _ => app_core::HistoryRange::All,
        };
        (c.pop.ask)(panels::Request::Clear {
            range,
            utc_offset_ms: c.pop.utc_offset(),
        });
        // The list is read again, after the clear (the worker keeps the order).
        let ask = c.pop.state.borrow_mut().history.restart();
        (c.pop.ask)(panels::Request::History(ask));
        c.pop.render(c.vm.borrow().tabs());
    });
    let c = ctx.clone();
    window.on_pause(move |row| (c.pop.ask)(panels::Request::Pause(i64::from(row))));
    let c = ctx.clone();
    window.on_resume(move |row| (c.pop.ask)(panels::Request::Resume(i64::from(row))));
    let c = ctx.clone();
    window.on_cancel(move |row| (c.pop.ask)(panels::Request::Cancel(i64::from(row))));
    let c = ctx.clone();
    window.on_reveal(move |row| c.pop.reveal(row));
    let c = ctx.clone();
    window.on_open_file(move |row| c.pop.open_file(row));
}

/// Copies the notice state into the shell window's properties.
fn apply_notice(window: &slint::Weak<ShellWindow>, notice: &UpdateNotice) {
    if let Some(w) = window.upgrade() {
        w.set_update_ready(notice.is_visible());
        w.set_update_version(SharedString::from(notice.version().unwrap_or_default()));
        w.set_update_text(SharedString::from(notice.text().unwrap_or_default()));
    }
}

impl Shell {
    /// Creates the window. `on_command` receives every command produced by
    /// user input (called on the UI thread).
    ///
    /// `seq_base` makes the panel's sequence numbers different from every other
    /// window's (see [`Panel::with_seq_base`]).
    pub fn new(
        seq_base: u64,
        on_command: impl Fn(Command) + 'static,
        on_suggest: impl Fn(Request) + 'static,
        on_panels: impl Fn(panels::Request) + 'static,
    ) -> Result<Self, slint::PlatformError> {
        let window = ShellWindow::new()?;
        window.set_product_name(engine_api::brand::PRODUCT_NAME.into());
        let panel_window = SuggestWindow::new()?;
        let pop_window = PopWindow::new()?;
        let history_rows = Rc::new(VecModel::<HistoryRowItem>::default());
        let download_rows = Rc::new(VecModel::<DownloadRowItem>::default());
        let login_rows = Rc::new(VecModel::<LoginRowItem>::default());
        let menu_rows = Rc::new(VecModel::<MenuRowItem>::default());
        let group_rows = Rc::new(VecModel::<GroupRowItem>::default());
        pop_window.set_group_rows(ModelRc::from(group_rows.clone()));
        let shield_domains = Rc::new(VecModel::<ShieldDomainItem>::default());
        let shield_modes = Rc::new(VecModel::<ShieldModeItem>::default());
        let search_rows = Rc::new(VecModel::<SuggestRow>::default());
        pop_window.set_search_rows(ModelRc::from(search_rows.clone()));
        let launchpad_rows = Rc::new(VecModel::<LaunchpadSection>::default());
        pop_window.set_launchpad_sections(ModelRc::from(launchpad_rows.clone()));
        let ask_suggest: Rc<dyn Fn(Request)> = Rc::new(on_suggest);
        pop_window.set_shield_domains(ModelRc::from(shield_domains.clone()));
        pop_window.set_shield_modes(ModelRc::from(shield_modes.clone()));
        pop_window.set_login_rows(ModelRc::from(login_rows.clone()));
        pop_window.set_menu_rows(ModelRc::from(menu_rows.clone()));
        let modes: Vec<SharedString> = crate::settings_logic::MODE_CHOICES
            .iter()
            .map(|(_, label)| SharedString::from(*label))
            .collect();
        pop_window.set_menu_modes(ModelRc::new(VecModel::from(modes)));
        pop_window.set_history_rows(ModelRc::from(history_rows.clone()));
        pop_window.set_download_rows(ModelRc::from(download_rows.clone()));
        let pop = Pop {
            window: pop_window.as_weak(),
            main: window.as_weak(),
            state: Rc::new(RefCell::new(PopState {
                mode: None,
                history: HistoryView::new(seq_base),
                downloads: Vec::new(),
                private: false,
                protected: false,
                has_tab: false,
                offer: None,
                login_tab: None,
                login_rows: Vec::new(),
                logins_loaded: false,
                suppressed: None,
                permission: None,
                answered_request: None,
                menu: panels::ImportMenu::default(),
                blocking: true,
                mode_choice: ModeChoice::default(),
                zoom: 100,
                groups: None,
                group_rows: Vec::new(),
                shield: None,
                by_hover: false,
                search_text: String::new(),
                launchpad: LaunchpadState {
                    data: launchpad::LaunchpadData::default(),
                    sections: Vec::new(),
                    expanded: [false; 4],
                    sponsored: true,
                },
            })),
            hover: Rc::default(),
            hover_scheduled: Rc::default(),
            pointer: Rc::default(),
            history_rows,
            download_rows,
            login_rows,
            menu_rows,
            group_rows,
            shield_domains,
            shield_modes,
            search: Rc::new(RefCell::new(Panel::with_seq_base(
                seq_base + SEARCH_SEQ_OFFSET,
            ))),
            search_rows,
            launchpad_rows,
            search_ask: ask_suggest.clone(),
            picker: Rc::new(RefCell::new(None)),
            icons: Rc::new(RefCell::new(IconCache::default())),
            ask: Rc::new(on_panels),
            host: Rc::new(RefCell::new(None)),
            fader: Rc::default(),
            motion: Rc::default(),
            offset: Rc::new(Cell::new(|| 0)),
        };
        let panel = Rc::new(RefCell::new(Panel::with_seq_base(seq_base)));
        let suggest_rows = Rc::new(VecModel::<SuggestRow>::default());
        panel_window.set_rows(ModelRc::from(suggest_rows.clone()));
        let suggest = Suggest {
            window: panel_window.as_weak(),
            panel: panel.clone(),
            rows: suggest_rows,
            icons: Rc::new(RefCell::new(IconCache::default())),
            ask: ask_suggest,
            host: Rc::new(RefCell::new(None)),
            fader: Rc::default(),
            motion: Rc::default(),
        };
        let vm = Rc::new(RefCell::new(ViewModel::new()));
        let tiles = Rc::new(VecModel::<TileItem>::default());
        window.set_tiles(ModelRc::from(tiles.clone()));
        window.set_pins(ModelRc::from(Rc::new(VecModel::<TileItem>::default())));
        let icons = Rc::new(RefCell::new(IconCache::default()));
        let blank = BlankTab {
            window: window.as_weak(),
            seen: Rc::new(Cell::new(Seen::default())),
            host: Rc::new(RefCell::new(None)),
            writer: Rc::new(RefCell::new(None)),
        };
        let ctx = Ctx {
            window: window.as_weak(),
            vm: vm.clone(),
            sink: Rc::new(on_command),
            tiles: tiles.clone(),
            icons: icons.clone(),
            suggest: suggest.clone(),
            pop: pop.clone(),
            blank: blank.clone(),
        };

        let c = ctx.clone();
        window.on_new_tab(move || c.toggle_launchpad());
        let c = ctx.clone();
        window.on_back(move || c.act(ViewModel::back));
        let c = ctx.clone();
        window.on_forward(move || c.act(ViewModel::forward));
        let c = ctx.clone();
        window.on_reload(move || c.act(ViewModel::reload));
        let c = ctx.clone();
        window.on_reload_or_stop(move || c.act(ViewModel::reload_or_stop));
        let c = ctx.clone();
        window.on_edit_begin(move || {
            c.act(|m| {
                m.begin_edit();
                Vec::new()
            });
        });
        let c = ctx.clone();
        window.on_edit_end(move || {
            c.act(|m| {
                m.end_edit();
                Vec::new()
            });
        });
        let c = ctx.clone();
        window.on_close_active(move || c.act(ViewModel::close_active_tab));
        let c = ctx.clone();
        window.on_activate_group(move |g| c.show_group_list(g));
        let c = ctx.clone();
        window.on_reopen_closed(move || c.act(ViewModel::reopen_closed));
        let c = ctx.clone();
        window.on_new_window(move || c.act(|m| m.new_window(false)));
        let c = ctx.clone();
        window.on_new_private_window(move || c.act(|m| m.new_window(true)));
        let c = ctx.clone();
        window.on_close_window(move || c.act(ViewModel::close_window));
        let c = ctx.clone();
        window.on_show_settings(move || c.act(|_| vec![Command::ToggleSettings]));
        let c = ctx.clone();
        window.on_tile_menu(move |g| {
            let group = usize::try_from(g).unwrap_or(usize::MAX);
            c.act(|m| {
                m.open_menu(group);
                Vec::new()
            });
        });
        let c = ctx.clone();
        window.on_tile_drag(move |g, dx| {
            let group = usize::try_from(g).unwrap_or(usize::MAX);
            c.act(|m| m.move_group(group, drag_steps(dx)));
        });
        let c = ctx.clone();
        window.on_tile_mute(move |g| {
            let group = usize::try_from(g).unwrap_or(usize::MAX);
            c.act(|m| m.toggle_group_mute(group));
        });
        let c = ctx.clone();
        window.on_pin_activate(move |i| {
            let index = usize::try_from(i).unwrap_or(usize::MAX);
            c.act(|m| m.click_pill(index));
        });
        let c = ctx.clone();
        window.on_pin_menu(move |i| {
            let index = usize::try_from(i).unwrap_or(usize::MAX);
            c.act(|m| {
                m.open_pill_menu(index);
                Vec::new()
            });
        });
        let c = ctx.clone();
        window.on_pin_unmute(move |i| {
            let index = usize::try_from(i).unwrap_or(usize::MAX);
            c.act(|m| m.pill_unmute(index));
        });
        let c = ctx.clone();
        window.on_menu_pin(move || c.act(ViewModel::menu_pin));
        let c = ctx.clone();
        window.on_menu_mute(move || c.act(ViewModel::menu_mute));
        let c = ctx.clone();
        window.on_menu_close(move || c.act(ViewModel::menu_close));
        let c = ctx.clone();
        window.on_menu_end(move || {
            c.act(|m| {
                m.close_menu();
                Vec::new()
            });
        });
        let c = ctx.clone();
        window.on_row_resized(move || c.act(|_| Vec::new()));
        let c = ctx.clone();
        window.on_submit_address(move |text| {
            // The selected suggestion decides; on the first row the field's own
            // text goes through the normal Enter rules.
            let choice = c.suggest.panel.borrow().choose(&text);
            c.open_choice(choice);
        });
        let c = ctx.clone();
        window.on_address_edited(move |text| {
            c.vm.borrow_mut().edit_address(&text);
            // The field emptied: the list of bookmarks, instead of nothing.
            if text.trim().is_empty() {
                c.ask_list();
                return;
            }
            let request = {
                let vm = c.vm.borrow();
                c.suggest
                    .panel
                    .borrow_mut()
                    .type_text(&text, vm.tabs(), vm.active_id(), now_ms())
            };
            if let Some(request) = request {
                (c.suggest.ask)(request);
            }
            c.suggest.render();
        });
        let c = ctx.clone();
        window.on_find_begin(move || c.act(ViewModel::open_find));
        let c = ctx.clone();
        window.on_find_edited(move |text| c.act(|m| m.edit_find(&text)));
        let c = ctx.clone();
        window.on_find_next(move || c.act(|m| m.find_step(true)));
        let c = ctx.clone();
        window.on_find_prev(move || c.act(|m| m.find_step(false)));
        let c = ctx.clone();
        window.on_find_end(move || c.act(ViewModel::close_find));
        let c = ctx.clone();
        window.on_print(move || c.act(ViewModel::print));
        let c = ctx.clone();
        window.on_toggle_dev_tools(move || c.act(ViewModel::toggle_dev_tools));
        let c = ctx.clone();
        window.on_toggle_bookmark(move || c.act(ViewModel::toggle_bookmark));
        let c = ctx.clone();
        window.on_show_bookmarks(move || c.show_bookmarks());
        let c = ctx.clone();
        window.on_show_history(move || {
            c.leave_editing();
            let vm = c.vm.borrow();
            c.pop.toggle(PopMode::History, vm.tabs());
        });
        let c = ctx.clone();
        window.on_toggle_downloads(move || {
            c.leave_editing();
            let vm = c.vm.borrow();
            c.pop.toggle(PopMode::Downloads, vm.tabs());
        });
        let c = ctx.clone();
        window.on_dismiss_pop(move || c.cancel_pop());
        let c = ctx.clone();
        window.on_show_logins(move || c.open_logins());
        let c = ctx.clone();
        window.on_show_launchpad(move || c.toggle_launchpad());
        let c = ctx.clone();
        window.on_show_import_menu(move || c.toggle_menu());
        let c = ctx.clone();
        window.on_show_shield(move || c.toggle_shield());
        let c = ctx.clone();
        window.on_pill_hover(move |which, inside| c.pill_hover(which, inside));
        wire_pop(&pop_window, &ctx);
        let c = ctx.clone();
        window.on_zoom_in(move || c.act(|m| m.zoom(ZoomAction::In)));
        let c = ctx.clone();
        window.on_zoom_out(move || c.act(|m| m.zoom(ZoomAction::Out)));
        let c = ctx.clone();
        window.on_zoom_reset(move || c.act(|m| m.zoom(ZoomAction::Reset)));
        let c = ctx.clone();
        window.on_suggest_step(move |delta| {
            let shown = c.suggest.panel.borrow_mut().step(delta);
            if let Some(text) = shown {
                c.act(|m| {
                    m.edit_address(&text);
                    Vec::new()
                });
            }
        });

        // The update notice: "Later" hides it until a newer version is ready. "Restart" hides it
        // and calls the handler the application set (`set_update_restart`: install the prepared
        // update and relaunch, off the UI thread); with no handler it only hides the notice.
        let update_restart: RestartSlot = Rc::new(RefCell::new(None));
        let notice = Rc::new(RefCell::new(UpdateNotice::new()));
        let (n, w) = (notice.clone(), window.as_weak());
        window.on_update_later(move || {
            n.borrow_mut().dismiss();
            apply_notice(&w, &n.borrow());
        });
        let (n, w) = (notice.clone(), window.as_weak());
        let handler = update_restart.clone();
        window.on_update_restart(move || {
            n.borrow_mut()
                .press(crate::update_notice::NoticeAction::Restart);
            apply_notice(&w, &n.borrow());
            let call = handler.borrow().clone();
            if let Some(call) = call {
                call();
            }
        });

        render(&window, &vm.borrow(), &tiles, &icons);
        Ok(Self {
            window,
            panel_window,
            pop_window,
            vm,
            tiles,
            icons,
            panel,
            suggest,
            pop,
            last_active: Cell::new(None),
            page_scale: RefCell::default(),
            ctx,
            fullscreen: Cell::new(false),
            fullscreen_host: RefCell::new(None),
            blank,
            notice,
            update_restart,
        })
    }

    /// A new version is ready to install: shows the "restart to update" notice in the top bar.
    /// Ignored in a protected window (a private window may show it), for a version text that is
    /// not `x.y.z`, and for a version the user already dismissed.
    pub fn update_ready(&self, version: &str) {
        if self.vm.borrow().tabs().iter().any(|t| t.protected) {
            return;
        }
        self.notice.borrow_mut().on_update_ready(version);
        apply_notice(&self.window.as_weak(), &self.notice.borrow());
    }

    /// What "Restart" in the update notice does (the application installs the prepared update
    /// and relaunches). Called on the UI thread after the notice was hidden; it must not block.
    pub fn set_update_restart(&self, handler: impl Fn() + 'static) {
        *self.update_restart.borrow_mut() = Some(Rc::new(handler));
    }

    /// The native host of the blank tab: called with `true` when the page area becomes blank
    /// (the active tab is blank and not in full screen) and with `false` when it stops, so the
    /// window's native page view can be hidden and shown. Not called for a state it already
    /// knows.
    pub fn set_blank_host(&self, host: impl Fn(bool) + 'static) {
        let host: BlankHost = Rc::new(host);
        *self.blank.host.borrow_mut() = Some(host.clone());
        // The page area may be blank already (the native views attach a little after the window).
        if self.blank.seen.get().blank {
            host(true);
        }
    }

    /// The app's light or dark look (the Launchpad card follows it).
    pub fn set_dark(&self, dark: bool) {
        self.window.set_app_dark(dark);
    }

    /// The `newtab.show_sponsored` setting changed (any window, the Settings panel, the CLI):
    /// the Launchpad's "Sponsorlu" section follows.
    pub fn set_show_sponsored(&self, on: bool) {
        self.pop.set_sponsored(on, self.vm.borrow().tabs());
    }

    /// The theme mode and whether the default blocking mode is on, as stored now: the dots
    /// menu's quick settings show them.
    pub fn set_quick_settings(&self, mode: ModeChoice, blocking: bool) {
        self.pop.set_quick(mode, blocking, self.vm.borrow().tabs());
    }

    /// How the Launchpad's menu and the dots menu's quick settings store a setting
    /// (`write(key, value)`, called on the UI thread).
    pub fn set_settings_writer(&self, write: impl Fn(&str, &str) + 'static) {
        *self.blank.writer.borrow_mut() = Some(Rc::new(write));
    }

    /// The native host of full screen (see `fullscreen`): called with `true`
    /// when the active tab's page enters full screen and with `false` when it
    /// leaves (also when the tab is switched or closed). Not called for a
    /// state it already knows.
    pub fn set_fullscreen_host(&self, host: impl Fn(bool) + 'static) {
        *self.fullscreen_host.borrow_mut() = Some(Rc::new(host));
    }

    /// The user left the window's full screen while a page is in full screen:
    /// ask the engine to make the page leave it too.
    pub fn request_exit_fullscreen(&self) {
        let tab = self.vm.borrow().fullscreen_tab();
        if let Some(tab) = tab {
            (self.ctx.sink)(Command::ExitFullscreen(tab));
        }
    }

    /// The native host of the suggestion panel: called with the number of rows
    /// whenever the panel changes (0 means hidden).
    pub fn set_panel_host(&self, host: impl Fn(usize) + 'static) {
        *self.suggest.host.borrow_mut() = Some(Rc::new(host));
        self.suggest.render();
    }

    /// Sets what fades the history / downloads panel's native window.
    pub fn set_pop_fader(&self, fader: impl Fn(PopFade) + 'static) {
        *self.pop.fader.borrow_mut() = Some(Rc::new(fader));
    }

    /// Sets what fades the suggestion panel's native window.
    pub fn set_panel_fader(&self, fader: impl Fn(PopFade) + 'static) {
        *self.suggest.fader.borrow_mut() = Some(Rc::new(fader));
    }

    /// The native host of the history / downloads panel: called with the panel
    /// to show and the number of downloads it lists, or `None` to hide it, and
    /// whether the panel takes the keyboard (not a menu opened by hover).
    pub fn set_pop_host(&self, host: impl Fn(Option<(PopMode, usize)>, bool) + 'static) {
        *self.pop.host.borrow_mut() = Some(Rc::new(host));
        self.pop.render(self.vm.borrow().tabs());
    }

    /// Where the pointer is, for the right pill's hover menus.
    pub fn set_pop_pointer(&self, probe: impl Fn() -> panels::PopPointer + 'static) {
        *self.pop.pointer.borrow_mut() = Some(Rc::new(probe));
    }

    /// The native chooser of the password CSV file (the dots menu's "Import
    /// passwords from CSV file…"): returns the chosen path, or `None` when the
    /// user cancels. Called on the UI thread when that row is clicked.
    pub fn set_file_picker(&self, picker: impl Fn() -> Option<std::path::PathBuf> + 'static) {
        *self.pop.picker.borrow_mut() = Some(Rc::new(picker));
    }

    /// Where the local time zone's offset from UTC (in ms) comes from; used to
    /// group the history by day and to clear "today". Default: UTC.
    pub fn set_utc_offset_source(&self, source: fn() -> i64) {
        self.pop.offset.set(source);
    }

    /// An answer of the panel worker. Downloads reach every window; a history
    /// answer reaches the window that asked, and one for an older request is dropped.
    pub fn panels_reply(&self, reply: panels::Reply) {
        let vm = self.vm.borrow();
        match reply {
            panels::Reply::History {
                seq,
                limit,
                offset,
                entries,
            } => self
                .pop
                .on_history((seq, limit, offset, entries), vm.tabs()),
            panels::Reply::Downloads(list) => self.pop.on_downloads(list, vm.tabs()),
            panels::Reply::Logins { tab, entries, .. } => {
                self.pop.on_logins(tab, &entries, vm.tabs());
            }
            panels::Reply::Shield { tab, info } => self.pop.on_shield(tab, info, vm.tabs()),
            panels::Reply::Launchpad(data) => self.pop.on_launchpad(data, vm.tabs()),
            panels::Reply::ImportSources(sources) => {
                self.pop.on_import_sources(sources, vm.tabs());
            }
            panels::Reply::Import { csv, outcome } => {
                self.pop.on_import(csv, &outcome, vm.tabs());
            }
        }
    }

    /// A click on the page while a panel shows (reported by the native host).
    pub fn pop_outside(&self) {
        self.ctx.cancel_pop();
    }

    /// Whether the history or downloads panel is open.
    pub fn pop_is_open(&self) -> bool {
        self.pop.is_open()
    }

    /// Closes the open panel (the save prompt counts as "Not now").
    pub fn pop_close(&self) {
        self.ctx.cancel_pop();
    }

    /// An answer from the suggestion worker; answers for older text are dropped.
    pub fn suggest_reply(&self, reply: Reply) {
        let vm = self.vm.borrow();
        let (tabs, active) = (vm.tabs(), vm.active_id());
        // The Launchpad's search answers carry its own sequence numbers: the address
        // field's panel drops them, and this one takes them.
        if self.pop.search_reply(reply.clone(), &vm) {
            return;
        }
        let changed = match reply {
            Reply::History {
                seq,
                entries,
                bookmarks,
                engine,
            } => self.panel.borrow_mut().on_history(
                seq,
                Local {
                    entries,
                    bookmarks,
                    engine,
                },
                tabs,
                active,
                now_ms(),
            ),
            Reply::Web { seq, items } => {
                self.panel
                    .borrow_mut()
                    .on_web(seq, items, tabs, active, now_ms())
            }
        };
        drop(vm);
        if changed {
            self.suggest.render();
        }
    }

    /// A click on suggestion row `row` (reported by the native host): opens it
    /// like Enter would and gives the keyboard back to the window.
    pub fn panel_click(&self, row: usize) {
        let field = self.window.get_address().to_string();
        let choice = self.panel.borrow().choose_row(row, &field);
        self.ctx.open_choice(choice);
        self.window.invoke_finish_edit();
    }

    /// The pointer is over suggestion row `row`, or over none.
    pub fn panel_hover(&self, row: Option<usize>) {
        self.panel.borrow_mut().set_hover(row);
        self.suggest.render();
    }

    /// Whether the active tab can go back and forward (the swipe gesture).
    pub fn history_flags(&self) -> (bool, bool) {
        let vm = self.vm.borrow();
        (vm.can_go_back(), vm.can_go_forward())
    }

    /// Goes back (`back`) or forward in the active tab, like the buttons.
    pub fn go_history(&self, back: bool) {
        self.ctx.act(|m| if back { m.back() } else { m.forward() });
    }

    /// Tells the zoom estimate which page is active now.
    fn observe_page(&self) {
        let vm = self.vm.borrow();
        self.page_scale.borrow_mut().observe(PageState {
            tab: vm.active_id(),
            loading: vm.is_loading(),
            progress: vm.load_progress(),
        });
    }

    /// A pinch or smart zoom happened over the active page.
    pub fn page_pinch(&self, pinch: Pinch) {
        self.observe_page();
        self.page_scale.borrow_mut().pinch(pinch);
    }

    /// Whether the active page is pinch-zoomed in (an estimate, see
    /// [`PageScale`]).
    pub fn page_zoomed(&self) -> bool {
        self.observe_page();
        self.page_scale.borrow().is_zoomed()
    }

    /// A click outside the panel, on the page: the address field closes.
    pub fn panel_dismiss(&self) {
        self.ctx.act(|m| {
            m.end_edit();
            Vec::new()
        });
        self.window.invoke_finish_edit();
    }

    /// TEST option `--suggest-text`: opens the address field as if `text` had
    /// been typed in it, so the panel shows without keyboard input.
    pub fn open_with_text(&self, text: &str) {
        self.ctx.act(|m| {
            m.begin_edit();
            m.edit_address(text);
            Vec::new()
        });
        let request = {
            let vm = self.vm.borrow();
            self.panel
                .borrow_mut()
                .type_text(text, vm.tabs(), vm.active_id(), now_ms())
        };
        if let Some(request) = request {
            (self.suggest.ask)(request);
        }
        self.suggest.render();
    }

    /// TEST option `--find-text`: opens the find bar on the active tab with
    /// `text`, as if it had been typed, so the highlights and the count show
    /// without keyboard input.
    pub fn open_find_with_text(&self, text: &str) {
        self.ctx.act(|m| {
            let mut cmds = m.open_find();
            cmds.extend(m.edit_find(text));
            cmds
        });
    }

    /// TEST option `--zoom-percent`: zooms the active tab's site to `percent`.
    pub fn zoom_to(&self, percent: u16) {
        self.ctx.act(|m| m.zoom(ZoomAction::Set(percent)));
    }

    /// TEST option `--pin-tab`: pins the `n`-th tab of the strip (1 is the first).
    pub fn pin_tab_number(&self, n: usize) {
        self.ctx.act(|m| m.pin_tab_at(n.saturating_sub(1)));
    }

    /// Whether the active tab has loaded a page (a test option waits for it).
    pub fn active_page_loaded(&self) -> bool {
        self.vm
            .borrow()
            .active_tab()
            .is_some_and(|t| !t.loading && !t.url.is_empty())
    }

    /// The tabs as the view-model currently shows them.
    pub fn active_tab_id(&self) -> Option<u64> {
        self.vm.borrow().active_id()
    }

    /// The tabs of this window.
    pub fn tabs(&self) -> Vec<crate::view_model::TabView> {
        self.vm.borrow().tabs().to_vec()
    }

    /// Marks this window as private: the "Private" marker shows in the left
    /// area. The caller moves the navigation pill right by
    /// [`PRIVATE_MARKER_SPACE`] and gives the window the private palette.
    pub fn set_private(&self, private: bool) {
        self.window.set_private(private);
        self.pop.state.borrow_mut().private = private;
    }

    /// Colors for the top bar (see `theme`).
    pub fn set_palette(&self, p: &Palette) {
        Self::set_theme_colors(&self.window.global::<Theme>(), p);
        Self::set_theme_colors(&self.panel_window.global::<Theme>(), p);
        Self::set_theme_colors(&self.pop_window.global::<Theme>(), p);
    }

    /// Sets the colors of a window's `Theme` global from a palette (also used by the settings
    /// panel, which has its own global).
    pub fn set_theme_colors(t: &Theme, p: &Palette) {
        t.set_page(color(p.page_bg));
        t.set_divider(color(p.divider));
        t.set_band(color(p.band));
        t.set_glass_solid(color(p.glass_solid));
        t.set_glass_border(color(p.glass_border));
        t.set_text(color(p.text));
        t.set_text_secondary(color(p.text_secondary));
        t.set_accent(color(p.accent));
        t.set_accent_on(color(p.accent_on));
        t.set_accent_soft(color(p.accent_soft));
        t.set_accent_ring(color(p.accent_ring));
        t.set_pop(color(p.pop));
        t.set_pop_border(color(p.pop_border));
        t.set_dim(color(p.dim));
    }

    /// Whether native views draw the band and the glass under this surface
    /// (macOS); when not, Slint paints solid pills itself.
    pub fn set_native_chrome(&self, native: bool) {
        self.window.global::<Theme>().set_native(native);
        self.panel_window.global::<Theme>().set_native(native);
        self.pop_window.global::<Theme>().set_native(native);
    }

    /// TEST option: the island's close button stays visible without hover.
    pub fn set_close_always_visible(&self, always: bool) {
        self.window
            .global::<Theme>()
            .set_close_always_visible(always);
    }

    /// "Reduce Motion": the island and hover changes become instant.
    pub fn set_reduce_motion(&self, reduce: bool) {
        self.window.global::<Theme>().set_reduce_motion(reduce);
        self.panel_window
            .global::<Theme>()
            .set_reduce_motion(reduce);
        self.pop_window.global::<Theme>().set_reduce_motion(reduce);
    }

    /// "Reduce Transparency": the suggestion panel's surface becomes opaque.
    pub fn set_reduce_transparency(&self, reduce: bool) {
        self.panel_window
            .global::<Theme>()
            .set_reduce_transparency(reduce);
        self.pop_window
            .global::<Theme>()
            .set_reduce_transparency(reduce);
    }

    /// Applies updates from the core and refreshes the window.
    pub fn apply(&self, update: crate::view_model::Update) {
        let pending = {
            let mut vm = self.vm.borrow_mut();
            vm.apply(update);
            vm.take_pending()
        };
        // Every update is seen, so no new load or tab switch is missed.
        self.observe_page();
        // A tab switch or a navigation ended a search.
        for command in pending {
            (self.ctx.sink)(command);
        }
        render(&self.window, &self.vm.borrow(), &self.tiles, &self.icons);
        // A tab switch closes the address field and so the panel; other
        // changes (titles, icons, closed tabs) refresh its rows.
        {
            let vm = self.vm.borrow();
            let mut panel = self.panel.borrow_mut();
            if vm.is_editing() {
                panel.refresh(vm.tabs(), vm.active_id(), now_ms());
            } else {
                panel.close();
            }
        }
        self.suggest.render();
        // A tab switch closes the history / downloads panel.
        let active = self.vm.borrow().active_id();
        // The group list stays: its own ✕ or a shortcut switches tabs under it.
        if self.last_active.replace(active) != active
            && self.pop.state.borrow().mode != Some(PopMode::Groups)
        {
            self.pop.close();
        }
        self.sync_fullscreen();
        // A blank active tab shows no page (the native page view is hidden); the Launchpad opens
        // over it once per change, unless another panel is open.
        let (open_launchpad, close_launchpad) = {
            let vm = self.vm.borrow();
            self.blank.sync(&vm, vm.fullscreen_tab().is_some())
        };
        if close_launchpad && self.pop.state.borrow().mode == Some(PopMode::Launchpad) {
            self.pop.close();
        }
        if open_launchpad && !self.pop.is_open() {
            self.ctx.leave_editing();
            self.pop.open_launchpad(self.vm.borrow().tabs());
        }
        // A tab with a submitted login shows the save prompt (not while the
        // address field is open, in full screen or over another panel). A
        // page waiting for a permission shows its prompt the same way.
        self.pop.sync_permission_prompt(&self.vm.borrow());
        self.pop.sync_login_prompt(&self.vm.borrow());
        self.pop.sync_groups(&self.vm.borrow());
        self.pop.sync_search(&self.vm.borrow());
        self.pop.sync_menu(&self.vm.borrow());
    }

    /// Tells the native host when the active page entered or left full screen.
    fn sync_fullscreen(&self) {
        let now = self.vm.borrow().fullscreen_tab().is_some();
        if self.fullscreen.replace(now) == now {
            return;
        }
        if now {
            // The top bar goes away in full screen, and so does an open panel.
            self.pop.close();
        }
        let host = self.fullscreen_host.borrow().clone();
        if let Some(host) = host {
            host(now);
        }
    }
}

fn color(c: Rgba) -> slint::Color {
    slint::Color::from_argb_u8(c.alpha_u8(), c.r, c.g, c.b)
}

/// How many tiles a drag of `dx` px moves a tile: one tile is 29 px wide plus
/// the 10 px gap (the active tile is wider, so a drag over it counts a little
/// short).
fn drag_steps(dx: f32) -> i32 {
    #[allow(clippy::cast_possible_truncation)]
    let steps = (dx / (crate::groups::TILE_W + crate::groups::GAP)).round() as i32;
    steps
}

/// What identifies a tile across renders: its site letter and color (the tile model has no
/// other stable key). The "+N" tile has one fixed key.
fn tile_key(t: &TileItem) -> String {
    if t.overflow {
        return "+".to_string();
    }
    format!(
        "{}#{:02x}{:02x}{:02x}",
        t.letter,
        t.tile_color.red(),
        t.tile_color.green(),
        t.tile_color.blue()
    )
}

/// The island model's next rows (`true`: a new element is inserted there, else the row at that
/// position is updated) and the keys of the tiles that started closing now.
struct Merged {
    rows: Vec<(TileItem, bool)>,
    closed: Vec<String>,
}

/// Merges the tiles the view-model wants with the rows the island model holds now. A tile that
/// is gone from `wanted` stays as a `closing` row (not clickable; `drop_closed` removes it after
/// its shrink-out), a tile that is new is flagged `fresh` (it grows in), and a tile whose site
/// just changed in place (one gone, one new) is updated without an animation. `animate: false`
/// (Reduce Motion) drops closing rows at once and never flags `fresh`. The first fill (empty
/// `old`) is not animated.
fn merge_tiles(old: &[TileItem], wanted: Vec<TileItem>, animate: bool) -> Merged {
    let old_keys: Vec<String> = old.iter().map(tile_key).collect();
    let new_keys: Vec<String> = wanted.iter().map(tile_key).collect();
    // Old row (live only) -> wanted row, by key first.
    let mut origin: Vec<Option<usize>> = vec![None; wanted.len()];
    let mut taken = vec![false; old.len()];
    for (w, key) in new_keys.iter().enumerate() {
        let hit = (0..old.len()).find(|&o| !taken[o] && !old[o].closing && old_keys[o] == *key);
        if let Some(o) = hit {
            taken[o] = true;
            origin[w] = Some(o);
        }
    }
    // Unmatched ones that are not "+N": pair in order (a site change in place).
    let free_old: Vec<usize> = (0..old.len())
        .filter(|&o| !taken[o] && !old[o].closing && !old[o].overflow)
        .collect();
    let free_new: Vec<usize> = (0..wanted.len())
        .filter(|&w| origin[w].is_none() && !wanted[w].overflow)
        .collect();
    for (&o, &w) in free_old.iter().zip(&free_new) {
        taken[o] = true;
        origin[w] = Some(o);
    }
    let first_fill = old.is_empty();
    let mut front: Vec<TileItem> = Vec::new();
    let mut after: Vec<Vec<TileItem>> = vec![Vec::new(); wanted.len()];
    let mut closed = Vec::new();
    let mut anchor: Option<usize> = None;
    let mut placed_at = vec![None; old.len()];
    for (w, o) in origin.iter().enumerate() {
        if let Some(o) = o {
            placed_at[*o] = Some(w);
        }
    }
    for (o, row) in old.iter().enumerate() {
        if let Some(w) = placed_at[o] {
            anchor = Some(w);
            continue;
        }
        let keep = if row.closing {
            Some(row.clone())
        } else if row.overflow {
            None
        } else {
            closed.push(old_keys[o].clone());
            let mut gone = row.clone();
            gone.closing = true;
            gone.active = false;
            gone.fresh = false;
            gone.group = -1;
            Some(gone)
        };
        if let (Some(keep), true) = (keep, animate) {
            match anchor {
                Some(w) => after[w].push(keep),
                None => front.push(keep),
            }
        }
    }
    if !animate {
        closed.clear();
    }
    let mut rows: Vec<(TileItem, bool)> = front.into_iter().map(|r| (r, false)).collect();
    for (w, mut item) in wanted.into_iter().enumerate() {
        let is_new = origin[w].is_none();
        item.fresh = is_new && animate && !first_fill && !item.overflow;
        rows.push((item, is_new));
        rows.extend(after[w].drain(..).map(|r| (r, false)));
    }
    Merged { rows, closed }
}

/// Removes the closing rows with these keys from the island model (their shrink-out is over).
fn drop_closed(tiles: &VecModel<TileItem>, keys: &[String]) {
    for i in (0..tiles.row_count()).rev() {
        if let Some(row) = tiles.row_data(i)
            && row.closing
            && keys.contains(&tile_key(&row))
        {
            tiles.remove(i);
        }
    }
}

/// Model position of the active tile, -1 when none (a closing row is never active).
fn active_index(tiles: &VecModel<TileItem>) -> i32 {
    (0..tiles.row_count())
        .find(|&i| tiles.row_data(i).is_some_and(|t| t.active && !t.closing))
        .and_then(|i| i32::try_from(i).ok())
        .unwrap_or(-1)
}

/// Copies view-model state into the Slint properties. The tile model is
/// updated row by row, so a tile that stays keeps its element (and its
/// running animation) instead of being rebuilt.
fn render(
    ui: &ShellWindow,
    vm: &ViewModel,
    tiles: &VecModel<TileItem>,
    icons: &RefCell<IconCache>,
) {
    let mut cache = icons.borrow_mut();
    let mut used = Vec::new();
    let mut item = |t: crate::view_model::IslandTile| TileItem {
        icon: t.favicon.as_ref().map_or_else(slint::Image::default, |f| {
            used.push(f.rgba.as_ptr() as usize);
            cache.image(f)
        }),
        has_icon: t.favicon.is_some(),
        letter: SharedString::from(t.letter.as_str()),
        tile_color: slint::Color::from_rgb_u8(t.color[0], t.color[1], t.color[2]),
        active: t.active,
        title: SharedString::from(t.title.as_str()),
        domain: SharedString::from(t.domain.as_str()),
        group: i32::try_from(t.group).unwrap_or(-1),
        badge: i32::try_from(t.badge).unwrap_or(0),
        overflow: t.overflow,
        title_max: t.title_max,
        muted: t.muted,
        fresh: false,
        closing: false,
    };
    let wanted: Vec<TileItem> = vm
        .island_tiles(ui.get_row_available())
        .into_iter()
        .map(&mut item)
        .collect();
    let pins: Vec<TileItem> = vm.pill_tiles().into_iter().map(&mut item).collect();
    cache.images.retain(|k, _| used.contains(k));
    drop(cache);
    let animate = !ui.global::<Theme>().get_reduce_motion();
    let old: Vec<TileItem> = (0..tiles.row_count())
        .filter_map(|i| tiles.row_data(i))
        .collect();
    let merged = merge_tiles(&old, wanted, animate);
    let rows_len = merged.rows.len();
    for (i, (item, is_new)) in merged.rows.into_iter().enumerate() {
        if is_new {
            tiles.insert(i, item);
        } else if i < tiles.row_count() {
            if tiles.row_data(i).as_ref() != Some(&item) {
                tiles.set_row_data(i, item);
            }
        } else {
            tiles.push(item);
        }
    }
    for i in (rows_len..tiles.row_count()).rev() {
        tiles.remove(i);
    }
    if !merged.closed.is_empty() {
        let weak = ui.as_weak();
        let keys = merged.closed;
        slint::Timer::single_shot(CLOSE_LINGER, move || {
            if let Some(ui) = weak.upgrade()
                && let Some(model) = ui.get_tiles().as_any().downcast_ref::<VecModel<TileItem>>()
            {
                drop_closed(model, &keys);
                ui.set_active_index(active_index(model));
            }
        });
    }
    let active = Some(active_index(tiles)).filter(|i| *i >= 0);
    // The pinned pill's icons: the model is created with the window and
    // updated in place like the tiles.
    if let Some(model) = ui.get_pins().as_any().downcast_ref::<VecModel<TileItem>>() {
        while model.row_count() > pins.len() {
            model.remove(model.row_count() - 1);
        }
        for (i, pin) in pins.into_iter().enumerate() {
            if i < model.row_count() {
                if model.row_data(i).as_ref() != Some(&pin) {
                    model.set_row_data(i, pin);
                }
            } else {
                model.push(pin);
            }
        }
    }
    ui.set_active_index(active.unwrap_or(-1));
    ui.set_editing(vm.is_editing());
    ui.set_can_back(vm.can_go_back());
    ui.set_can_forward(vm.can_go_forward());
    ui.set_loading(vm.is_loading());
    // A tab switch shows the new tab's bar at once: no animation from the old value.
    let load_tab = vm
        .active_id()
        .map_or(-1, |id| i32::try_from(id).unwrap_or(i32::MAX));
    if ui.get_load_tab() != load_tab {
        ui.set_load_snap(true);
        ui.set_load_tab(load_tab);
    }
    ui.set_load_bar_on(vm.load_bar_on());
    ui.set_load_progress(f32::from(vm.load_progress()) / 100.0);
    ui.set_finding(vm.is_finding());
    ui.set_find_status(SharedString::from(vm.find_status()));
    if ui.get_find_text().as_str() != vm.find_text() {
        ui.set_find_text(SharedString::from(vm.find_text()));
    }
    ui.set_zoom_percent(i32::from(vm.zoom_percent()));
    ui.set_bookmarked(vm.is_bookmarked());
    ui.set_can_bookmark(vm.can_bookmark());
    ui.set_login_key(vm.login_key_visible());
    let menu = vm.menu();
    ui.set_menu_open(menu.is_some());
    ui.set_menu_pinned(menu.is_some_and(|m| m.pinned));
    ui.set_menu_muted(menu.is_some_and(|m| m.muted));
    if ui.get_address().as_str() != vm.address() {
        ui.set_address(SharedString::from(vm.address()));
    }
}

#[cfg(test)]
mod tile_animation_tests {
    use super::*;

    fn tile(letter: &str, active: bool) -> TileItem {
        TileItem {
            letter: SharedString::from(letter),
            tile_color: slint::Color::from_rgb_u8(10, 20, 30),
            active,
            group: 0,
            ..TileItem::default()
        }
    }

    fn rows(m: &Merged) -> Vec<(String, bool, bool, bool)> {
        m.rows
            .iter()
            .map(|(t, new)| (t.letter.to_string(), t.closing, t.fresh, *new))
            .collect()
    }

    #[test]
    fn first_fill_is_not_animated() {
        let m = merge_tiles(&[], vec![tile("A", true), tile("B", false)], true);
        assert!(m.rows.iter().all(|(t, _)| !t.fresh && !t.closing));
        assert!(m.closed.is_empty());
    }

    #[test]
    fn new_tile_grows_in() {
        let old = vec![tile("A", true)];
        let m = merge_tiles(&old, vec![tile("A", false), tile("B", true)], true);
        assert_eq!(
            rows(&m),
            vec![
                ("A".into(), false, false, false),
                ("B".into(), false, true, true)
            ]
        );
    }

    #[test]
    fn closed_tile_lingers_not_clickable_then_is_dropped() {
        let old = vec![tile("A", false), tile("B", true), tile("C", false)];
        let m = merge_tiles(&old, vec![tile("A", true), tile("C", false)], true);
        assert_eq!(
            rows(&m),
            vec![
                ("A".into(), false, false, false),
                ("B".into(), true, false, false),
                ("C".into(), false, false, false)
            ]
        );
        let gone = &m.rows[1].0;
        assert!(!gone.active && gone.group == -1, "not clickable");
        assert_eq!(m.closed.len(), 1);
        // The next render keeps the closing row untouched and does not close it twice.
        let model: Vec<TileItem> = m.rows.iter().map(|(t, _)| t.clone()).collect();
        let again = merge_tiles(&model, vec![tile("A", true), tile("C", false)], true);
        assert!(again.closed.is_empty());
        assert!(again.rows[1].0.closing);
        // The timer removes it.
        let vm = VecModel::from(model);
        drop_closed(&vm, &m.closed);
        assert_eq!(vm.row_count(), 2);
        assert_eq!(active_index(&vm), 0);
    }

    #[test]
    fn site_change_in_place_is_not_animated() {
        let old = vec![tile("A", true)];
        let m = merge_tiles(&old, vec![tile("G", true)], true);
        assert_eq!(rows(&m), vec![("G".into(), false, false, false)]);
        assert!(m.closed.is_empty());
    }

    #[test]
    fn reorder_keeps_all_tiles() {
        let old = vec![tile("A", true), tile("B", false)];
        let m = merge_tiles(&old, vec![tile("B", false), tile("A", true)], true);
        assert!(m.rows.iter().all(|(t, n)| !t.closing && !t.fresh && !n));
        assert!(m.closed.is_empty());
    }

    #[test]
    fn reduce_motion_drops_closing_rows_at_once() {
        let old = vec![tile("A", false), tile("B", true)];
        let m = merge_tiles(&old, vec![tile("A", true), tile("C", false)], false);
        assert!(m.rows.iter().all(|(t, _)| !t.closing && !t.fresh));
        let gone = merge_tiles(&old, vec![tile("A", true)], false);
        assert_eq!(gone.rows.len(), 1);
        assert!(gone.closed.is_empty());
    }
}
