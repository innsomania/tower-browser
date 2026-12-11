//! The macOS main menu: the standard system shortcuts that AppKit only delivers through a menu
//! (Cmd+Q, Cmd+H, Cmd+Option+H, Cmd+M, Cmd+` and the edit commands for web pages).
//!
//! The app's own shortcuts (Cmd+T, Cmd+W, Cmd+L, ...) are handled in Slint and must NOT get a menu
//! key equivalent here: a menu would intercept them before Slint sees them.
//!
//! winit installs its own default menu when the app has launched (its Quit calls `terminate:`,
//! which skips the clean shutdown), so [`install`] must run inside the running event loop, after
//! that, and replaces it. Cmd+Q calls the callback given to [`install`] instead of `terminate:`.
//!
//! The Edit items have no target (first responder). AppKit enables such an item only when a
//! responder implements the action: the CEF web view does, winit's view (Slint text fields) does
//! not, so for Slint fields the item is disabled and the key goes on to Slint as an ordinary
//! key press. Main thread only.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSMenu, NSMenuItem};
use objc2_foundation::NSString;

/// Modifier keys of a menu item, besides Cmd (every item with a key has Cmd).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extra {
    None,
    Shift,
    Option,
}

/// One row of a menu. `selector` is the Objective-C action name; `key` is empty for no shortcut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Item {
    pub title: &'static str,
    pub selector: &'static str,
    pub key: &'static str,
    pub extra: Extra,
}

const fn item(
    title: &'static str,
    selector: &'static str,
    key: &'static str,
    extra: Extra,
) -> Item {
    Item {
        title,
        selector,
        key,
        extra,
    }
}

/// Selector of the Quit item; handled by [`Target`], not by AppKit.
pub const QUIT_SELECTOR: &str = "towerQuit:";

/// A menu: its title and its rows (`None` is a separator).
pub struct Spec {
    pub title: String,
    pub rows: Vec<Option<Item>>,
}

/// The three menus, in menu bar order, for the app named `app`.
pub fn specs(app: &str) -> Vec<Spec> {
    let none = Extra::None;
    vec![
        Spec {
            title: app.to_owned(),
            rows: vec![
                Some(item(
                    leak(format!("About {app}")),
                    "orderFrontStandardAboutPanel:",
                    "",
                    none,
                )),
                None,
                Some(item(leak(format!("Hide {app}")), "hide:", "h", none)),
                Some(item(
                    "Hide Others",
                    "hideOtherApplications:",
                    "h",
                    Extra::Option,
                )),
                Some(item("Show All", "unhideAllApplications:", "", none)),
                None,
                Some(item(leak(format!("Quit {app}")), QUIT_SELECTOR, "q", none)),
            ],
        },
        Spec {
            title: "Edit".to_owned(),
            rows: vec![
                Some(item("Undo", "undo:", "z", none)),
                Some(item("Redo", "redo:", "z", Extra::Shift)),
                None,
                Some(item("Cut", "cut:", "x", none)),
                Some(item("Copy", "copy:", "c", none)),
                Some(item("Paste", "paste:", "v", none)),
                Some(item("Select All", "selectAll:", "a", none)),
            ],
        },
        Spec {
            title: "Window".to_owned(),
            rows: vec![
                Some(item("Minimize", "performMiniaturize:", "m", none)),
                Some(item("Zoom", "performZoom:", "", none)),
                None,
                Some(item("Bring All to Front", "arrangeInFront:", "", none)),
            ],
        },
    ]
}

/// Menu titles live for the whole run; a few bytes, built once at start.
fn leak(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

static QUIT: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

define_class!(
    /// Receives the Quit action and hands it to the callback given to [`install`].
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "TowerMenuTarget"]
    struct Target;

    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(towerQuit:))]
        fn quit(&self, _sender: Option<&AnyObject>) {
            if let Some(callback) = QUIT.get() {
                callback();
            }
        }
    }
);

impl Target {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: `init` of NSObject on a freshly allocated instance of its subclass.
        unsafe { msg_send![super(this), init] }
    }
}

fn flags(extra: Extra) -> NSEventModifierFlags {
    let cmd = NSEventModifierFlags::Command;
    match extra {
        Extra::None => cmd,
        Extra::Shift => cmd | NSEventModifierFlags::Shift,
        Extra::Option => cmd | NSEventModifierFlags::Option,
    }
}

fn build_menu(mtm: MainThreadMarker, spec: &Spec, target: &Retained<Target>) -> Retained<NSMenu> {
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(&spec.title));
    for row in &spec.rows {
        match row {
            None => menu.addItem(&NSMenuItem::separatorItem(mtm)),
            Some(row) => {
                let action: Sel = Sel::register(
                    &std::ffi::CString::new(row.selector).expect("selector without NUL"),
                );
                // SAFETY: a valid title, selector and key string; the item is used on the main
                // thread only.
                let menu_item = unsafe {
                    NSMenuItem::initWithTitle_action_keyEquivalent(
                        NSMenuItem::alloc(mtm),
                        &NSString::from_str(row.title),
                        Some(action),
                        &NSString::from_str(row.key),
                    )
                };
                if !row.key.is_empty() {
                    menu_item.setKeyEquivalentModifierMask(flags(row.extra));
                }
                if row.selector == QUIT_SELECTOR {
                    // SAFETY: the target is kept alive by the app (leaked in `install`); NSMenuItem
                    // holds it weakly.
                    unsafe { menu_item.setTarget(Some(target)) };
                }
                menu.addItem(&menu_item);
            }
        }
    }
    menu
}

/// Installs the main menu, replacing winit's default one. `quit` runs for Cmd+Q and the app
/// menu's Quit and must end the app the clean way. Call once, on the main thread, from inside the
/// running event loop. Returns the number of top-level menus now in the menu bar.
pub fn install(quit: fn(), app: &str) -> usize {
    let Some(mtm) = MainThreadMarker::new() else {
        return 0;
    };
    let _ = QUIT.set(quit);
    let target = Target::new(mtm);
    let bar = NSMenu::new(mtm);
    let app_handle = NSApplication::sharedApplication(mtm);
    let mut windows_menu = None;
    for (index, spec) in specs(app).iter().enumerate() {
        let menu = build_menu(mtm, spec, &target);
        let top = NSMenuItem::new(mtm);
        top.setSubmenu(Some(&menu));
        bar.addItem(&top);
        if index == 2 {
            windows_menu = Some(menu);
        }
    }
    app_handle.setMainMenu(Some(&bar));
    app_handle.setWindowsMenu(windows_menu.as_deref());
    // The menu items only hold the target weakly: keep it for the rest of the run.
    std::mem::forget(target);
    bar.numberOfItems() as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Vec<Item> {
        specs("Tower Browser")
            .into_iter()
            .flat_map(|s| s.rows)
            .flatten()
            .collect()
    }

    #[test]
    fn three_menus_in_order() {
        let titles: Vec<String> = specs("Tower Browser")
            .into_iter()
            .map(|s| s.title)
            .collect();
        assert_eq!(titles, ["Tower Browser", "Edit", "Window"]);
    }

    #[test]
    fn app_name_is_used_in_titles() {
        let items = all();
        assert!(items.iter().any(|i| i.title == "Quit Tower Browser"));
        assert!(items.iter().any(|i| i.title == "Hide Tower Browser"));
        assert!(items.iter().any(|i| i.title == "About Tower Browser"));
    }

    #[test]
    fn standard_shortcuts_are_present() {
        let find = |title: &str| all().into_iter().find(|i| i.title == title).unwrap();
        assert_eq!(find("Hide Tower Browser").key, "h");
        assert_eq!(find("Hide Others").extra, Extra::Option);
        assert_eq!(find("Redo").extra, Extra::Shift);
        assert_eq!(find("Minimize").selector, "performMiniaturize:");
        assert_eq!(find("Paste").selector, "paste:");
        assert_eq!(find("Select All").key, "a");
    }

    #[test]
    fn quit_does_not_terminate_directly() {
        let items = all();
        let quit = items.iter().find(|i| i.key == "q").unwrap();
        assert_eq!(quit.selector, QUIT_SELECTOR);
        assert!(items.iter().all(|i| i.selector != "terminate:"));
    }

    /// The app's own shortcuts are handled by Slint; a menu key equivalent would intercept them.
    #[test]
    fn no_key_equivalent_for_app_commands() {
        let allowed = ["h", "q", "z", "x", "c", "v", "a", "m", ""];
        for item in all() {
            assert!(
                allowed.contains(&item.key),
                "{} has key {:?}",
                item.title,
                item.key
            );
        }
    }
}
