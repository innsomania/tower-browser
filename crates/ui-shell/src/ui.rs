//! Slint glue: renders a [`ViewModel`] and forwards user input to it.

use std::cell::RefCell;
use std::rc::Rc;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::view_model::{Command, TabId, ViewModel};

slint::include_modules!();

/// Handle to the shell: owns the window and the view-model.
pub struct Shell {
    pub window: ShellWindow,
    vm: Rc<RefCell<ViewModel>>,
}

type Sink = Rc<dyn Fn(Command)>;

impl Shell {
    /// Creates the window. `on_command` receives every command produced by
    /// user input (called on the UI thread).
    pub fn new(on_command: impl Fn(Command) + 'static) -> Result<Self, slint::PlatformError> {
        let window = ShellWindow::new()?;
        let vm = Rc::new(RefCell::new(ViewModel::new()));
        let sink: Sink = Rc::new(on_command);

        // Runs `f` on the view-model, sends its commands, then refreshes the UI.
        fn act(
            weak: &slint::Weak<ShellWindow>,
            vm: &Rc<RefCell<ViewModel>>,
            sink: &Sink,
            f: impl FnOnce(&mut ViewModel) -> Vec<Command>,
        ) {
            let cmds = f(&mut vm.borrow_mut());
            for c in cmds {
                sink(c);
            }
            if let Some(ui) = weak.upgrade() {
                render(&ui, &vm.borrow());
            }
        }
        // Tab id at a strip position, resolved before the closure borrows mutably.
        fn id_at(vm: &Rc<RefCell<ViewModel>>, i: i32) -> Option<TabId> {
            let i = usize::try_from(i).ok()?;
            vm.borrow().tabs().get(i).map(|t| t.id)
        }

        let wk = window.as_weak();
        macro_rules! hook {
            ($cb:ident, |$vm_arg:ident $(, $a:ident : $t:ty)*| $body:expr) => {{
                let (w, vm, sink) = (wk.clone(), vm.clone(), sink.clone());
                window.$cb(move |$($a: $t),*| {
                    let (w2, vm2, sink2) = (w.clone(), vm.clone(), sink.clone());
                    act(&w2, &vm2, &sink2, |$vm_arg| $body);
                });
            }};
        }
        hook!(on_new_tab, |m| m.new_tab());
        hook!(on_back, |m| m.back());
        hook!(on_forward, |m| m.forward());
        hook!(on_reload, |m| m.reload());
        {
            let (w, vm2, sink2) = (wk.clone(), vm.clone(), sink.clone());
            window.on_close_tab(move |i| {
                let id = id_at(&vm2, i);
                act(&w, &vm2, &sink2, |m| {
                    id.map_or_else(Vec::new, |id| m.close_tab(id))
                });
            });
            let (w, vm2, sink2) = (wk.clone(), vm.clone(), sink.clone());
            window.on_activate_tab(move |i| {
                let id = id_at(&vm2, i);
                act(&w, &vm2, &sink2, |m| {
                    id.map_or_else(Vec::new, |id| m.activate_tab(id))
                });
            });
            let (w, vm2, sink2) = (wk.clone(), vm.clone(), sink.clone());
            window.on_submit_address(move |text| {
                act(&w, &vm2, &sink2, |m| m.submit_address(&text));
            });
            let vm2 = vm.clone();
            window.on_address_edited(move |text| vm2.borrow_mut().edit_address(&text));
        }

        render(&window, &vm.borrow());
        Ok(Self { window, vm })
    }

    /// The tabs as the view-model currently shows them.
    pub fn tabs(&self) -> Vec<crate::view_model::TabView> {
        self.vm.borrow().tabs().to_vec()
    }

    /// Applies updates from the core and refreshes the window.
    pub fn apply(&self, update: crate::view_model::Update) {
        self.vm.borrow_mut().apply(update);
        render(&self.window, &self.vm.borrow());
    }
}

/// Copies view-model state into the Slint properties.
fn render(ui: &ShellWindow, vm: &ViewModel) {
    let items: Vec<TabItem> = vm
        .tabs()
        .iter()
        .map(|t| TabItem {
            title: SharedString::from(t.title.as_str()),
            loading: t.loading,
            active: vm.active_id() == Some(t.id),
        })
        .collect();
    ui.set_tabs(ModelRc::new(VecModel::from(items)));
    let active = vm.tabs().iter().position(|t| vm.active_id() == Some(t.id));
    ui.set_active_index(active.and_then(|i| i32::try_from(i).ok()).unwrap_or(-1));
    ui.set_can_back(vm.can_go_back());
    ui.set_can_forward(vm.can_go_forward());
    if ui.get_address().as_str() != vm.address() {
        ui.set_address(SharedString::from(vm.address()));
    }
}
