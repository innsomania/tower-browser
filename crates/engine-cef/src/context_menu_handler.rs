//! The right-click menu of a view: CEF's own menu is replaced by the one
//! `context_menu::build` decides, and the custom items are run here.
//!
//! Removed from CEF's menu (they open their own windows or do nothing in this
//! app): View page source, CEF's own Inspect (replaced by our "Inspect" item, which opens the developer tools through `EngineCommand::ToggleDevTools`), spell-check suggestions, "Add to
//! dictionary", Translate and the "Open in new window" items. Custom items are
//! numbered from `MENU_ID_USER_FIRST`; the edit commands keep CEF's ids, which
//! CEF runs itself. "Print…" is a custom item that queues `EngineCommand::Print`.

use std::sync::{Arc, Mutex};

use cef::sys::{
    cef_context_menu_edit_state_flags_t as Edit, cef_context_menu_type_flags_t as Kind,
};
use cef::{
    Browser, CefString, ContextMenuHandler, ContextMenuMediaType, ContextMenuParams, EventFlags,
    Frame, ImplBrowser, ImplContextMenuParams, ImplMenuModel, MenuId, MenuModel, *,
};
use engine_api::{EngineCommand, EngineEvent, Url, ViewId};

use crate::context_menu::{Action, Builtin, EditState, Entry, MenuContext, build};
use crate::{Inner, lock};

fn string_of(s: &CefStringUserfree) -> String {
    CefString::from(s).to_string()
}

fn builtin_id(kind: Builtin) -> i32 {
    let id = match kind {
        Builtin::Undo => MenuId::UNDO,
        Builtin::Redo => MenuId::REDO,
        Builtin::Cut => MenuId::CUT,
        Builtin::Copy => MenuId::COPY,
        Builtin::Paste => MenuId::PASTE,
        Builtin::SelectAll => MenuId::SELECT_ALL,
    };
    i32::try_from(id.get_raw()).unwrap_or(0)
}

fn first_custom_id() -> i32 {
    i32::try_from(MenuId::USER_FIRST.get_raw()).unwrap_or(26500)
}

fn last_custom_id() -> i32 {
    i32::try_from(MenuId::USER_LAST.get_raw()).unwrap_or(28500)
}

fn edit_state(flags: u32) -> EditState {
    let has = |flag: Edit| flags & flag.0 != 0;
    EditState {
        undo: has(Edit::CM_EDITFLAG_CAN_UNDO),
        redo: has(Edit::CM_EDITFLAG_CAN_REDO),
        cut: has(Edit::CM_EDITFLAG_CAN_CUT),
        copy: has(Edit::CM_EDITFLAG_CAN_COPY),
        paste: has(Edit::CM_EDITFLAG_CAN_PASTE),
        select_all: has(Edit::CM_EDITFLAG_CAN_SELECT_ALL),
    }
}

wrap_context_menu_handler! {
    pub struct TowerContextMenuHandler {
        view: ViewId,
        inner: Arc<Inner>,
        // The custom items of the menu that is open, by command id offset.
        actions: Arc<Mutex<Vec<Action>>>,
    }

    impl ContextMenuHandler {
        fn on_before_context_menu(
            &self,
            browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            params: Option<&mut ContextMenuParams>,
            model: Option<&mut MenuModel>,
        ) {
            let (Some(browser), Some(params), Some(model)) = (browser, params, model) else {
                return;
            };
            let kinds: u32 = Kind::from(params.type_flags()).0;
            let has = |flag: Kind| kinds & flag.0 != 0;
            let link = has(Kind::CM_TYPEFLAG_LINK)
                .then(|| string_of(&params.unfiltered_link_url()))
                .filter(|l| !l.is_empty());
            let image = (params.media_type() == ContextMenuMediaType::IMAGE)
                .then(|| string_of(&params.source_url()))
                .filter(|i| !i.is_empty());
            let selection = if has(Kind::CM_TYPEFLAG_SELECTION) {
                string_of(&params.selection_text())
            } else {
                String::new()
            };
            let ctx = MenuContext {
                link,
                image,
                selection,
                editable: has(Kind::CM_TYPEFLAG_EDITABLE),
                can_go_back: browser.can_go_back() == 1,
                can_go_forward: browser.can_go_forward() == 1,
                edit: edit_state(Edit::from(params.edit_state_flags()).0),
                search_engine: lock(&self.inner.search_engine).clone(),
                // A protected room gets no developer tools.
                inspect_at: (!self.inner.is_protected_view(self.view))
                    .then(|| (params.xcoord(), params.ycoord())),
            };
            model.clear();
            let mut actions = lock(&self.actions);
            actions.clear();
            for entry in build(&ctx) {
                match entry {
                    Entry::Separator => {
                        model.add_separator();
                    }
                    Entry::Builtin { kind, label, enabled } => {
                        let id = builtin_id(kind);
                        model.add_item(id, Some(&CefString::from(label)));
                        model.set_enabled(id, i32::from(enabled));
                    }
                    Entry::Custom { label, enabled, action } => {
                        let Ok(offset) = i32::try_from(actions.len()) else {
                            continue;
                        };
                        let id = first_custom_id() + offset;
                        if id > last_custom_id() {
                            continue;
                        }
                        actions.push(action);
                        model.add_item(id, Some(&CefString::from(label.as_str())));
                        model.set_enabled(id, i32::from(enabled));
                    }
                }
            }
        }

        fn on_context_menu_command(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _params: Option<&mut ContextMenuParams>,
            command_id: ::std::os::raw::c_int,
            _event_flags: EventFlags,
        ) -> ::std::os::raw::c_int {
            let Ok(offset) = usize::try_from(command_id - first_custom_id()) else {
                // One of CEF's own ids (edit commands): CEF runs it.
                return 0;
            };
            let action = lock(&self.actions).get(offset).cloned();
            let Some(action) = action else {
                return 0;
            };
            self.run(&action);
            1
        }
    }
}

impl TowerContextMenuHandler {
    fn run(&self, action: &Action) {
        let view = self.view;
        match action {
            // Through the command queue, so a discarded view or the error page
            // behaves as it does for the toolbar buttons.
            Action::Back => self.queue(EngineCommand::GoBack { view }),
            Action::Forward => self.queue(EngineCommand::GoForward { view }),
            Action::Reload => self.queue(EngineCommand::Reload { view }),
            Action::Print => self.queue(EngineCommand::Print { view }),
            Action::Inspect { x, y } => self.queue(EngineCommand::ToggleDevTools {
                view,
                inspect_at: Some((*x, *y)),
            }),
            Action::OpenInNewTab(address) => match Url::parse(address) {
                Ok(url) => self
                    .inner
                    .emit(EngineEvent::NewViewRequested { opener: view, url }),
                Err(_) => tracing::warn!(%address, "context menu: address did not parse"),
            },
            Action::OpenInProtectedWindow(address) => match Url::parse(address) {
                // The menu only offers it for http(s); checked again here.
                Ok(url) if matches!(url.scheme(), "http" | "https") => self
                    .inner
                    .emit(EngineEvent::ProtectedViewRequested { opener: view, url }),
                _ => tracing::warn!(%address, "context menu: not a web address"),
            },
            Action::CopyText(text) => {
                #[cfg(target_os = "macos")]
                if !crate::native_mac::copy_text(text) {
                    tracing::warn!("context menu: the pasteboard did not take the text");
                }
                #[cfg(not(target_os = "macos"))]
                let _ = text;
            }
            Action::SaveImage(address) => match Url::parse(address) {
                // Same path as `StartDownload`: the app picks the downloads folder.
                Ok(url) => self.inner.start_download(Some(view), &url),
                Err(_) => tracing::warn!(%address, "context menu: address did not parse"),
            },
            Action::Search(text) => self.inner.emit(EngineEvent::SearchRequested {
                opener: view,
                text: text.clone(),
            }),
        }
    }

    fn queue(&self, command: EngineCommand) {
        lock(&self.inner.queue).push_back(command);
    }
}
