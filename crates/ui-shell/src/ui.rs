//! Slint glue: renders a [`ViewModel`] and forwards user input to it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use app_core::ZoomAction;
use engine_api::Favicon;

use crate::suggest::{Choice, Local, Panel, Reply, Request, Row, RowKind};
use crate::theme::{Palette, Rgba};
use crate::view_model::{Command, ViewModel};

slint::include_modules!();

/// Room the "Private" marker takes in the left area, in logical px: its width
/// (70) plus the gap (6); mirrored by `marker-w` and `marker-gap` in
/// `ui/shell.slint`. A private window's navigation pill starts this much
/// further right.
pub const PRIVATE_MARKER_SPACE: f64 = 76.0;

/// Handle to the shell: owns the window, the suggestion panel's window and the view-model.
pub struct Shell {
    pub window: ShellWindow,
    /// The suggestion panel's own window (see `chrome_native` for its native part).
    pub panel_window: SuggestWindow,
    vm: Rc<RefCell<ViewModel>>,
    tiles: Rc<VecModel<TileItem>>,
    icons: Rc<RefCell<IconCache>>,
    panel: Rc<RefCell<Panel>>,
    suggest: Suggest,
    ctx: Ctx,
    /// Whether the active tab's page is in full screen, as last told to
    /// `fullscreen_host`.
    fullscreen: Cell<bool>,
    /// The native host of full screen: called with the new state whenever the
    /// active page enters or leaves full screen.
    fullscreen_host: RefCell<Option<FullscreenHost>>,
}

type Sink = Rc<dyn Fn(Command)>;

/// What the native host of the panel is told: the row count (0 hides).
type PanelHost = Rc<dyn Fn(usize)>;

/// What the native host of full screen is told: the new state.
type FullscreenHost = Rc<dyn Fn(bool)>;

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

/// What every input callback needs.
#[derive(Clone)]
struct Ctx {
    window: slint::Weak<ShellWindow>,
    vm: Rc<RefCell<ViewModel>>,
    sink: Sink,
    tiles: Rc<VecModel<TileItem>>,
    icons: Rc<RefCell<IconCache>>,
    suggest: Suggest,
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
        }
        if let Some(ui) = self.window.upgrade() {
            render(&ui, &self.vm.borrow(), &self.tiles, &self.icons);
        }
        self.suggest.render();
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
        if let Some(host) = self.host.borrow().as_ref() {
            host(count);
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
    ) -> Result<Self, slint::PlatformError> {
        let window = ShellWindow::new()?;
        let panel_window = SuggestWindow::new()?;
        let panel = Rc::new(RefCell::new(Panel::with_seq_base(seq_base)));
        let suggest_rows = Rc::new(VecModel::<SuggestRow>::default());
        panel_window.set_rows(ModelRc::from(suggest_rows.clone()));
        let suggest = Suggest {
            window: panel_window.as_weak(),
            panel: panel.clone(),
            rows: suggest_rows,
            icons: Rc::new(RefCell::new(IconCache::default())),
            ask: Rc::new(on_suggest),
            host: Rc::new(RefCell::new(None)),
        };
        let vm = Rc::new(RefCell::new(ViewModel::new()));
        let tiles = Rc::new(VecModel::<TileItem>::default());
        window.set_tiles(ModelRc::from(tiles.clone()));
        window.set_pins(ModelRc::from(Rc::new(VecModel::<TileItem>::default())));
        let icons = Rc::new(RefCell::new(IconCache::default()));
        let ctx = Ctx {
            window: window.as_weak(),
            vm: vm.clone(),
            sink: Rc::new(on_command),
            tiles: tiles.clone(),
            icons: icons.clone(),
            suggest: suggest.clone(),
        };

        let c = ctx.clone();
        window.on_new_tab(move || c.act(ViewModel::new_tab));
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
        window.on_activate_group(move |g| {
            let group = usize::try_from(g).unwrap_or(usize::MAX);
            c.act(|m| m.click_group(group));
        });
        let c = ctx.clone();
        window.on_reopen_closed(move || c.act(ViewModel::reopen_closed));
        let c = ctx.clone();
        window.on_new_window(move || c.act(|m| m.new_window(false)));
        let c = ctx.clone();
        window.on_new_private_window(move || c.act(|m| m.new_window(true)));
        let c = ctx.clone();
        window.on_close_window(move || c.act(ViewModel::close_window));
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
        window.on_toggle_bookmark(move || c.act(ViewModel::toggle_bookmark));
        let c = ctx.clone();
        window.on_show_bookmarks(move || c.show_bookmarks());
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

        render(&window, &vm.borrow(), &tiles, &icons);
        Ok(Self {
            window,
            panel_window,
            vm,
            tiles,
            icons,
            panel,
            suggest,
            ctx,
            fullscreen: Cell::new(false),
            fullscreen_host: RefCell::new(None),
        })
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

    /// An answer from the suggestion worker; answers for older text are dropped.
    pub fn suggest_reply(&self, reply: Reply) {
        let vm = self.vm.borrow();
        let (tabs, active) = (vm.tabs(), vm.active_id());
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
    pub fn tabs(&self) -> Vec<crate::view_model::TabView> {
        self.vm.borrow().tabs().to_vec()
    }

    /// Marks this window as private: the "Private" marker shows in the left
    /// area. The caller moves the navigation pill right by
    /// [`PRIVATE_MARKER_SPACE`] and gives the window the private palette.
    pub fn set_private(&self, private: bool) {
        self.window.set_private(private);
    }

    /// Colors for the top bar (see `theme`).
    pub fn set_palette(&self, p: &Palette) {
        Self::set_theme_colors(&self.window.global::<Theme>(), p);
        Self::set_theme_colors(&self.panel_window.global::<Theme>(), p);
    }

    fn set_theme_colors(t: &Theme, p: &Palette) {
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
    }

    /// Whether native views draw the band and the glass under this surface
    /// (macOS); when not, Slint paints solid pills itself.
    pub fn set_native_chrome(&self, native: bool) {
        self.window.global::<Theme>().set_native(native);
        self.panel_window.global::<Theme>().set_native(native);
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
    }

    /// "Reduce Transparency": the suggestion panel's surface becomes opaque.
    pub fn set_reduce_transparency(&self, reduce: bool) {
        self.panel_window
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
        self.sync_fullscreen();
    }

    /// Tells the native host when the active page entered or left full screen.
    fn sync_fullscreen(&self) {
        let now = self.vm.borrow().fullscreen_tab().is_some();
        if self.fullscreen.replace(now) == now {
            return;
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
    };
    let wanted: Vec<TileItem> = vm
        .island_tiles(ui.get_row_available())
        .into_iter()
        .map(&mut item)
        .collect();
    let pins: Vec<TileItem> = vm.pill_tiles().into_iter().map(&mut item).collect();
    cache.images.retain(|k, _| used.contains(k));
    drop(cache);
    let active = wanted.iter().position(|t| t.active);
    while tiles.row_count() > wanted.len() {
        tiles.remove(tiles.row_count() - 1);
    }
    for (i, item) in wanted.into_iter().enumerate() {
        if i < tiles.row_count() {
            if tiles.row_data(i).as_ref() != Some(&item) {
                tiles.set_row_data(i, item);
            }
        } else {
            tiles.push(item);
        }
    }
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
    ui.set_active_index(active.and_then(|i| i32::try_from(i).ok()).unwrap_or(-1));
    ui.set_editing(vm.is_editing());
    ui.set_can_back(vm.can_go_back());
    ui.set_can_forward(vm.can_go_forward());
    ui.set_loading(vm.is_loading());
    ui.set_finding(vm.is_finding());
    ui.set_find_status(SharedString::from(vm.find_status()));
    if ui.get_find_text().as_str() != vm.find_text() {
        ui.set_find_text(SharedString::from(vm.find_text()));
    }
    ui.set_zoom_percent(i32::from(vm.zoom_percent()));
    ui.set_bookmarked(vm.is_bookmarked());
    ui.set_can_bookmark(vm.can_bookmark());
    let menu = vm.menu();
    ui.set_menu_open(menu.is_some());
    ui.set_menu_pinned(menu.is_some_and(|m| m.pinned));
    ui.set_menu_muted(menu.is_some_and(|m| m.muted));
    if ui.get_address().as_str() != vm.address() {
        ui.set_address(SharedString::from(vm.address()));
    }
}
