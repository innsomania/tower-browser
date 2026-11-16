//! Slint glue: renders a [`ViewModel`] and forwards user input to it.

use std::cell::RefCell;
use std::rc::Rc;

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::theme::{Palette, Rgba};
use crate::view_model::{Command, TabId, ViewModel};

slint::include_modules!();

/// Handle to the shell: owns the window and the view-model.
pub struct Shell {
    pub window: ShellWindow,
    vm: Rc<RefCell<ViewModel>>,
    tiles: Rc<VecModel<TileItem>>,
}

type Sink = Rc<dyn Fn(Command)>;

/// What every input callback needs.
#[derive(Clone)]
struct Ctx {
    window: slint::Weak<ShellWindow>,
    vm: Rc<RefCell<ViewModel>>,
    sink: Sink,
    tiles: Rc<VecModel<TileItem>>,
}

impl Ctx {
    /// Runs `f` on the view-model, sends its commands, then refreshes the UI.
    fn act(&self, f: impl FnOnce(&mut ViewModel) -> Vec<Command>) {
        let cmds = f(&mut self.vm.borrow_mut());
        for c in cmds {
            (self.sink)(c);
        }
        if let Some(ui) = self.window.upgrade() {
            render(&ui, &self.vm.borrow(), &self.tiles);
        }
    }

    /// Tab id at a tile position (one tile per tab for now), resolved before
    /// the closure borrows mutably.
    fn id_at(&self, i: i32) -> Option<TabId> {
        let i = usize::try_from(i).ok()?;
        self.vm.borrow().tabs().get(i).map(|t| t.id)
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
        let ctx = Ctx {
            window: window.as_weak(),
            vm: vm.clone(),
            sink: Rc::new(on_command),
            tiles: tiles.clone(),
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
        window.on_close_tab(move |i| {
            let id = c.id_at(i);
            c.act(|m| id.map_or_else(Vec::new, |id| m.close_tab(id)));
        });
        let c = ctx.clone();
        window.on_activate_tab(move |i| {
            let id = c.id_at(i);
            c.act(|m| id.map_or_else(Vec::new, |id| m.activate_tab(id)));
        });
        let c = ctx.clone();
        window.on_submit_address(move |text| c.act(|m| m.submit_address(&text)));
        let vm2 = vm.clone();
        window.on_address_edited(move |text| vm2.borrow_mut().edit_address(&text));

        render(&window, &vm.borrow(), &tiles);
        Ok(Self { window, vm, tiles })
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

    /// "Reduce Motion": the island and hover changes become instant.
    pub fn set_reduce_motion(&self, reduce: bool) {
        self.window.global::<Theme>().set_reduce_motion(reduce);
    }

    /// Applies updates from the core and refreshes the window.
    pub fn apply(&self, update: crate::view_model::Update) {
        self.vm.borrow_mut().apply(update);
        render(&self.window, &self.vm.borrow(), &self.tiles);
    }
}

fn color(c: Rgba) -> slint::Color {
    slint::Color::from_argb_u8(c.alpha_u8(), c.r, c.g, c.b)
}

/// Copies view-model state into the Slint properties. The tile model is
/// updated row by row, so a tile that stays keeps its element (and its
/// running animation) instead of being rebuilt.
fn render(ui: &ShellWindow, vm: &ViewModel, tiles: &VecModel<TileItem>) {
    let wanted: Vec<TileItem> = vm
        .island_tiles()
        .into_iter()
        .map(|t| TileItem {
            letter: SharedString::from(t.letter.as_str()),
            tile_color: slint::Color::from_rgb_u8(t.color[0], t.color[1], t.color[2]),
            active: t.active,
            title: SharedString::from(t.title.as_str()),
            domain: SharedString::from(t.domain.as_str()),
        })
        .collect();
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
    let active = vm.tabs().iter().position(|t| vm.active_id() == Some(t.id));
    ui.set_active_index(active.and_then(|i| i32::try_from(i).ok()).unwrap_or(-1));
    ui.set_editing(vm.is_editing());
    if ui.get_address().as_str() != vm.address() {
        ui.set_address(SharedString::from(vm.address()));
    }
}
