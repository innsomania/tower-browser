//! Slint glue: renders a [`ViewModel`] and forwards user input to it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use engine_api::Favicon;

use crate::theme::{Palette, Rgba};
use crate::view_model::{Command, ViewModel};

slint::include_modules!();

/// Handle to the shell: owns the window and the view-model.
pub struct Shell {
    pub window: ShellWindow,
    vm: Rc<RefCell<ViewModel>>,
    tiles: Rc<VecModel<TileItem>>,
    icons: Rc<RefCell<IconCache>>,
}

type Sink = Rc<dyn Fn(Command)>;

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
}

impl Ctx {
    /// Runs `f` on the view-model, sends its commands, then refreshes the UI.
    fn act(&self, f: impl FnOnce(&mut ViewModel) -> Vec<Command>) {
        let cmds = f(&mut self.vm.borrow_mut());
        for c in cmds {
            (self.sink)(c);
        }
        if let Some(ui) = self.window.upgrade() {
            render(&ui, &self.vm.borrow(), &self.tiles, &self.icons);
        }
    }
}

impl Shell {
    /// Creates the window. `on_command` receives every command produced by
    /// user input (called on the UI thread).
    pub fn new(on_command: impl Fn(Command) + 'static) -> Result<Self, slint::PlatformError> {
        let window = ShellWindow::new()?;
        let vm = Rc::new(RefCell::new(ViewModel::new()));
        let tiles = Rc::new(VecModel::<TileItem>::default());
        window.set_tiles(ModelRc::from(tiles.clone()));
        let icons = Rc::new(RefCell::new(IconCache::default()));
        let ctx = Ctx {
            window: window.as_weak(),
            vm: vm.clone(),
            sink: Rc::new(on_command),
            tiles: tiles.clone(),
            icons: icons.clone(),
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
        window.on_row_resized(move || c.act(|_| Vec::new()));
        let c = ctx.clone();
        window.on_submit_address(move |text| c.act(|m| m.submit_address(&text)));
        let vm2 = vm.clone();
        window.on_address_edited(move |text| vm2.borrow_mut().edit_address(&text));

        render(&window, &vm.borrow(), &tiles, &icons);
        Ok(Self {
            window,
            vm,
            tiles,
            icons,
        })
    }

    /// The tabs as the view-model currently shows them.
    pub fn tabs(&self) -> Vec<crate::view_model::TabView> {
        self.vm.borrow().tabs().to_vec()
    }

    /// Colors for the top bar (see `theme`).
    pub fn set_palette(&self, p: &Palette) {
        let t = self.window.global::<Theme>();
        t.set_band(color(p.band));
        t.set_glass_solid(color(p.glass_solid));
        t.set_glass_border(color(p.glass_border));
        t.set_text(color(p.text));
        t.set_text_secondary(color(p.text_secondary));
        t.set_accent(color(p.accent));
        t.set_accent_on(color(p.accent_on));
        t.set_accent_soft(color(p.accent_soft));
        t.set_accent_ring(color(p.accent_ring));
    }

    /// Whether native views draw the band and the glass under this surface
    /// (macOS); when not, Slint paints solid pills itself.
    pub fn set_native_chrome(&self, native: bool) {
        self.window.global::<Theme>().set_native(native);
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
    }

    /// Applies updates from the core and refreshes the window.
    pub fn apply(&self, update: crate::view_model::Update) {
        self.vm.borrow_mut().apply(update);
        render(&self.window, &self.vm.borrow(), &self.tiles, &self.icons);
    }
}

fn color(c: Rgba) -> slint::Color {
    slint::Color::from_argb_u8(c.alpha_u8(), c.r, c.g, c.b)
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
    let wanted: Vec<TileItem> = vm
        .island_tiles(ui.get_row_available())
        .into_iter()
        .map(|t| TileItem {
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
        })
        .collect();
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
    ui.set_active_index(active.and_then(|i| i32::try_from(i).ok()).unwrap_or(-1));
    ui.set_editing(vm.is_editing());
    ui.set_can_back(vm.can_go_back());
    ui.set_can_forward(vm.can_go_forward());
    ui.set_loading(vm.is_loading());
    if ui.get_address().as_str() != vm.address() {
        ui.set_address(SharedString::from(vm.address()));
    }
}
