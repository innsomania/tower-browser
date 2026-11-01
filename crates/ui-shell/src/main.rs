//! Shows the shell with fake data. No app-core wiring (task 23).
//! `--smoke` runs for 3 s, prints what happened, then exits.

use std::cell::{OnceCell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{ComponentHandle, Model, Timer, TimerMode};
use ui_shell::CHROME_HEIGHT;
use ui_shell::ui::Shell;
use ui_shell::view_model::{Command, TabId, TabView, Update};

#[cfg(target_os = "macos")]
mod native {
    use super::CHROME_HEIGHT;
    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSAutoresizingMaskOptions, NSBox, NSBoxType, NSColor, NSTitlePosition, NSView,
    };
    use objc2_foundation::{NSPoint, NSRect, NSSize};
    use std::ptr::NonNull;

    /// Adds a plain native view below the chrome in the window's content view;
    /// it stands in for the page view until the engine provides one.
    ///
    /// # Safety
    /// `ns_view` must be the live `NSView*` of the window's content view and
    /// this must run on the main thread.
    pub unsafe fn add_page_view(ns_view: NonNull<std::ffi::c_void>) -> Option<Retained<NSView>> {
        let mtm = MainThreadMarker::new()?;
        // SAFETY: caller guarantees a valid NSView pointer that outlives this call.
        let parent: &NSView = unsafe { ns_view.cast::<NSView>().as_ref() };
        let bounds = parent.bounds();
        let frame = NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(
                bounds.size.width,
                (bounds.size.height - CHROME_HEIGHT).max(0.0),
            ),
        );
        let boxed = NSBox::initWithFrame(NSBox::alloc(mtm), frame);
        boxed.setBoxType(NSBoxType::Custom);
        boxed.setTitlePosition(NSTitlePosition::NoTitle);
        boxed.setBorderWidth(0.0);
        boxed.setFillColor(&NSColor::windowBackgroundColor());
        // Width and height follow the parent, bottom edge stays pinned.
        boxed.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        let child: Retained<NSView> = Retained::into_super(boxed);
        parent.addSubview(&child);
        Some(child)
    }
}

/// Fake engine: answers commands with updates, keeping a tiny history per tab.
#[derive(Default)]
struct Fake {
    next_id: TabId,
    tabs: Vec<(TabId, Vec<String>, usize)>,
}

impl Fake {
    fn view(&self, id: TabId) -> Option<TabView> {
        let (_, hist, pos) = self.tabs.iter().find(|t| t.0 == id)?;
        let url = hist[*pos].clone();
        Some(TabView {
            id,
            title: if url.is_empty() {
                "New tab".into()
            } else {
                url.clone()
            },
            url,
            loading: false,
            can_go_back: *pos > 0,
            can_go_forward: *pos + 1 < hist.len(),
        })
    }

    fn handle(&mut self, cmd: Command) -> Vec<Update> {
        match cmd {
            Command::NewTab => {
                self.next_id += 1;
                let id = self.next_id;
                self.tabs.push((id, vec![String::new()], 0));
                let tab = self.view(id).expect("just added");
                vec![Update::TabOpened {
                    tab,
                    activate: true,
                }]
            }
            Command::CloseTab(id) => {
                self.tabs.retain(|t| t.0 != id);
                vec![Update::TabClosed(id)]
            }
            Command::ActivateTab(id) => vec![Update::TabActivated(id)],
            Command::Navigate { tab, input } => {
                if let Some(t) = self.tabs.iter_mut().find(|t| t.0 == tab) {
                    t.1.truncate(t.2 + 1);
                    t.1.push(input);
                    t.2 += 1;
                }
                self.view(tab).map(Update::TabChanged).into_iter().collect()
            }
            Command::Back(id) | Command::Forward(id) => {
                let back = matches!(cmd, Command::Back(_));
                if let Some(t) = self.tabs.iter_mut().find(|t| t.0 == id) {
                    if back && t.2 > 0 {
                        t.2 -= 1;
                    } else if !back && t.2 + 1 < t.1.len() {
                        t.2 += 1;
                    }
                }
                self.view(id).map(Update::TabChanged).into_iter().collect()
            }
            Command::Reload(id) => self.view(id).map(Update::TabChanged).into_iter().collect(),
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let smoke = std::env::args().any(|a| a == "--smoke");
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .select()?;

    let fake = Rc::new(RefCell::new(Fake::default()));
    let shell_cell: Rc<OnceCell<Rc<Shell>>> = Rc::new(OnceCell::new());
    let sink_fake = fake.clone();
    let sink_shell = shell_cell.clone();
    let shell = Rc::new(Shell::new(move |cmd| {
        let updates = sink_fake.borrow_mut().handle(cmd);
        if let Some(shell) = sink_shell.get() {
            for u in updates {
                shell.apply(u);
            }
        }
    })?);
    let _ = shell_cell.set(shell.clone());

    // Fake data: two tabs to start with.
    for url in ["https://example.com/", ""] {
        let id = {
            let mut f = fake.borrow_mut();
            f.next_id += 1;
            let id = f.next_id;
            f.tabs.push((id, vec![url.to_owned()], 0));
            id
        };
        let tab = fake.borrow().view(id).expect("just added");
        shell.apply(Update::TabOpened {
            tab,
            activate: false,
        });
    }

    shell.window.show()?;

    // The native handle exists only after the event loop has run once, so
    // attach the page view from a short timer; it stops itself.
    let attach = Rc::new(Timer::default());
    let attach_in = attach.clone();
    let tries = std::cell::Cell::new(0u32);
    let ui_weak = shell.window.as_weak();
    attach.start(TimerMode::Repeated, Duration::from_millis(250), move || {
        let Some(ui) = ui_weak.upgrade() else { return };
        let handle = ui.window().window_handle();
        let Ok(wh) = handle.window_handle() else {
            tries.set(tries.get() + 1);
            if tries.get() >= 20 {
                println!("native handle: unavailable after {} tries", tries.get());
                attach_in.stop();
            }
            return;
        };
        attach_in.stop();
        #[cfg(target_os = "macos")]
        if let RawWindowHandle::AppKit(h) = wh.as_raw() {
            // SAFETY: handle came from the live Slint window; timer runs on the main thread.
            match unsafe { native::add_page_view(h.ns_view) } {
                Some(c) => {
                    println!("page view: added");
                    // The parent view retains it; keep our reference for the process lifetime.
                    std::mem::forget(c);
                }
                None => println!("page view: not on main thread"),
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = wh;
    });

    let quit = Timer::default();
    if smoke {
        let shell = shell.clone();
        quit.start(TimerMode::SingleShot, Duration::from_secs(3), move || {
            println!(
                "smoke: window up, {} tabs",
                shell.window.get_tabs().row_count()
            );
            let _ = slint::quit_event_loop();
        });
    }

    slint::run_event_loop()?;
    Ok(())
}
