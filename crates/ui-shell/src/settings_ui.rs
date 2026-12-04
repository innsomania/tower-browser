//! The settings panel on the UI thread: it turns the worker's [`Snapshot`] into the properties of
//! `SettingsWindow` (`ui/settings.slint`) and the window's callbacks into worker requests
//! ([`settings_worker`]). The pure rules (sections, narrow layout, validation, parsing) are in
//! `settings_logic`.
//!
//! There is one settings panel per app, docked in the browser window it was opened from. It is
//! app-wide: it reads and writes the NORMAL profile's
//! settings, saved logins and remembered site permissions, also when it shows in a private
//! or protected window (this is the one place those lists appear), and its import rows work there
//! because the settings panel never runs on a private profile. Every change is stored at once (no Save
//! button) and the window then shows what the core answered; a refused change shows the core's text
//! above the cards. Appearance changes are handed to the application (`Hooks::appearance_changed`),
//! which repaints every open window. The ✕ button, Esc and ⌘, close the panel
//! (`Hooks::close`); closing it drops nothing.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::panels::{self, ImportMenu, MenuStatus};
use crate::settings_logic::{
    self as logic, ACCENT_SWATCHES, CUSTOM_ENGINE_ID, DefaultBrowser, MODE_CHOICES, PRIVACY_MODES,
    RESOURCE_CHOICES, SECTIONS, Section, THEME_CHOICES,
};
use crate::settings_worker::{Reply, Request, Snapshot};
use crate::theme::{self, Appearance, Palette, Rgba};
use crate::ui::{ChoiceItem, RowItem, SettingsWindow, Theme};

const ENGINE_KEY: &str = "search.engine";
const SUGGEST_KEY: &str = app_core::SUGGEST_KEY;
const PRIVACY_KEY: &str = "privacy.default";
const SITES_KEY: &str = "privacy.sites";
const RESOURCE_KEY: &str = "resource.mode";
const DOWNLOADS_KEY: &str = "downloads.dir";

/// The callback of an attempt to become the default browser (may run on another thread).
pub type DefaultDone = Box<dyn Fn(Result<(), String>) + Send + Sync>;

/// What the window needs from the application (the binary owns the native calls and the windows).
pub struct Hooks {
    /// The user closes the panel (✕, Esc or ⌘,).
    pub close: Box<dyn Fn()>,
    /// Sends a request to the settings worker.
    pub ask: Box<dyn Fn(Request)>,
    /// The id of the active tab of a normal window (an import goes through its window).
    pub normal_tab: Box<dyn Fn() -> Option<u64>>,
    /// A change of the `appearance.*` settings: the application repaints every window.
    pub appearance_changed: Box<dyn Fn(Appearance)>,
    /// The native folder chooser.
    pub pick_folder: fn() -> Option<PathBuf>,
    /// The native CSV file chooser.
    pub pick_csv: fn() -> Option<PathBuf>,
    /// The path of this app's bundle, `None` when not bundled.
    pub bundle_path: fn() -> Option<String>,
    /// The path of the app that opens `https` links now.
    pub current_default: fn() -> Option<String>,
    /// Asks macOS to make this app the default browser; the callback gets the result, possibly on
    /// another thread, and must hand it to the UI thread ([`SettingsUi::default_finished`]).
    pub make_default: fn(DefaultDone),
    /// Hands a result of `make_default` to [`SettingsUi::default_finished`] on the UI thread.
    pub default_done: fn(Result<(), String>),
}

#[derive(Default)]
struct State {
    snapshot: Snapshot,
    /// The mode the "Add a site" row will use.
    new_site_mode: String,
    /// The login whose "Delete?" confirmation shows.
    confirm_login: Option<i64>,
    /// "Custom…" was picked in the search engine list (or a custom engine is stored).
    custom_engine: bool,
    /// "Custom" was picked among the resource modes (or a custom mode is stored).
    custom_resource: bool,
    /// The import rows' state (its `sources` mirror the snapshot's).
    import: ImportMenu,
    /// The last failed change.
    error: String,
    /// The appearance the application shows now.
    appearance: Appearance,
    /// Whether the window is drawn dark (theme previews follow it).
    dark: bool,
    /// The note under the default-browser button after an attempt.
    default_note: String,
    /// The current default browser answer.
    default_status: Option<DefaultBrowser>,
}

/// The settings panel and its state.
pub struct SettingsUi {
    window: SettingsWindow,
    state: RefCell<State>,
    hooks: Hooks,
    loaded: Cell<bool>,
    section_choices: Rc<VecModel<ChoiceItem>>,
    search_rows: Rc<VecModel<RowItem>>,
    engine_choices: Rc<VecModel<ChoiceItem>>,
    privacy_choices: Rc<VecModel<ChoiceItem>>,
    site_rows: Rc<VecModel<RowItem>>,
    site_mode_choices: Rc<VecModel<ChoiceItem>>,
    permission_rows: Rc<VecModel<RowItem>>,
    login_rows: Rc<VecModel<RowItem>>,
    resource_choices: Rc<VecModel<ChoiceItem>>,
    theme_choices: Rc<VecModel<ChoiceItem>>,
    mode_choices: Rc<VecModel<ChoiceItem>>,
    accent_choices: Rc<VecModel<ChoiceItem>>,
    import_rows: Rc<VecModel<RowItem>>,
}

fn text(s: &str) -> SharedString {
    SharedString::from(s)
}

fn choice(id: &str, label: &str, on: bool) -> ChoiceItem {
    ChoiceItem {
        id: text(id),
        label: text(label),
        on,
        ..ChoiceItem::default()
    }
}

fn set_model<T: Clone + 'static>(model: &Rc<VecModel<T>>, rows: Vec<T>) {
    model.set_vec(rows);
}

fn color(c: Rgba) -> slint::Color {
    slint::Color::from_argb_u8(c.alpha_u8(), c.r, c.g, c.b)
}

fn new_model<T: Clone + 'static>() -> Rc<VecModel<T>> {
    Rc::new(VecModel::default())
}

impl SettingsUi {
    /// Creates the window (hidden) and wires it; `appearance` is what the application shows now.
    ///
    /// # Errors
    /// The platform's error when the window cannot be created.
    pub fn new(hooks: Hooks, appearance: Appearance) -> Result<Rc<Self>, slint::PlatformError> {
        let window = SettingsWindow::new()?;
        window.set_product_name(engine_api::brand::PRODUCT_NAME.into());
        let ui = Rc::new(Self {
            window,
            state: RefCell::new(State {
                new_site_mode: "off".to_owned(),
                appearance,
                dark: true,
                ..State::default()
            }),
            hooks,
            loaded: Cell::new(false),
            section_choices: new_model(),
            search_rows: new_model(),
            engine_choices: new_model(),
            privacy_choices: new_model(),
            site_rows: new_model(),
            site_mode_choices: new_model(),
            permission_rows: new_model(),
            login_rows: new_model(),
            resource_choices: new_model(),
            theme_choices: new_model(),
            mode_choices: new_model(),
            accent_choices: new_model(),
            import_rows: new_model(),
        });
        let w = &ui.window;
        w.set_section_choices(ModelRc::from(ui.section_choices.clone()));
        w.set_search_rows(ModelRc::from(ui.search_rows.clone()));
        w.set_engine_choices(ModelRc::from(ui.engine_choices.clone()));
        w.set_privacy_choices(ModelRc::from(ui.privacy_choices.clone()));
        w.set_site_rows(ModelRc::from(ui.site_rows.clone()));
        w.set_site_mode_choices(ModelRc::from(ui.site_mode_choices.clone()));
        w.set_permission_rows(ModelRc::from(ui.permission_rows.clone()));
        w.set_login_rows(ModelRc::from(ui.login_rows.clone()));
        w.set_resource_choices(ModelRc::from(ui.resource_choices.clone()));
        w.set_theme_choices(ModelRc::from(ui.theme_choices.clone()));
        w.set_mode_choices(ModelRc::from(ui.mode_choices.clone()));
        w.set_accent_choices(ModelRc::from(ui.accent_choices.clone()));
        w.set_import_rows(ModelRc::from(ui.import_rows.clone()));
        ui.wire();
        ui.render();
        Ok(ui)
    }

    /// Shows the component's window (the application docks it), gives it the keyboard focus and
    /// reads everything fresh. With `section`
    /// the panel switches to that section (also when it is open already); with `None` it keeps
    /// the one it shows ([`settings_logic::section_to_show`]). The search starts empty.
    ///
    /// # Errors
    /// The platform's error when the window cannot be shown.
    pub fn open(&self, section: Option<Section>) -> Result<(), slint::PlatformError> {
        self.window
            .set_section(logic::section_to_show(self.window.get_section(), section));
        self.window.set_search(SharedString::new());
        // Shown once: docked, the application alone puts the native window in and out.
        if !self.window.window().is_visible() {
            self.window.show()?;
        }
        self.window.invoke_take_keyboard();
        self.render();
        self.refresh_default_browser();
        (self.hooks.ask)(Request::Load);
        Ok(())
    }

    /// The component's window, whose native view the application docks in a browser window.
    #[must_use]
    pub fn slint_window(&self) -> &slint::Window {
        self.window.window()
    }

    /// Hides the window (the app is quitting).
    ///
    /// # Errors
    /// The platform's error when the window cannot be hidden.
    pub fn hide(&self) -> Result<(), slint::PlatformError> {
        self.window.hide()
    }

    /// The panel's colors, motion and transparency, from the application's palette for it.
    pub fn set_look(
        &self,
        palette: &Palette,
        dark: bool,
        reduce_motion: bool,
        reduce_transparency: bool,
    ) {
        let theme = self.window.global::<Theme>();
        crate::ui::Shell::set_theme_colors(&theme, palette);
        theme.set_reduce_motion(reduce_motion);
        theme.set_reduce_transparency(reduce_transparency);
        // On macOS the native glass lies under the panel (`chrome_native::settings_install`).
        theme.set_native(cfg!(target_os = "macos"));
        self.state.borrow_mut().dark = dark;
        self.render();
    }

    /// An answer from the worker.
    pub fn on_reply(&self, reply: Reply) {
        match reply {
            Reply::Snapshot { snapshot, error } => {
                self.loaded.set(true);
                let appearance = appearance_of(&snapshot);
                let changed = {
                    let mut st = self.state.borrow_mut();
                    st.import.sources = snapshot.sources.clone();
                    st.error = error.unwrap_or_default();
                    st.snapshot = *snapshot;
                    let changed = appearance != st.appearance;
                    st.appearance = appearance;
                    changed
                };
                if changed {
                    (self.hooks.appearance_changed)(appearance);
                }
                self.render();
            }
            Reply::Import { csv, outcome } => {
                self.state.borrow_mut().import.status = panels::import_status(csv, &outcome);
                self.render();
                // A CSV import adds logins: show them.
                (self.hooks.ask)(Request::Load);
            }
        }
    }

    /// The result of the attempt to become the default browser (UI thread).
    pub fn default_finished(&self, result: &Result<(), String>) {
        self.state.borrow_mut().default_note = logic::default_browser_result(result);
        self.refresh_default_browser();
    }

    fn refresh_default_browser(&self) {
        let status = logic::default_browser_status(
            (self.hooks.bundle_path)().as_deref(),
            (self.hooks.current_default)().as_deref(),
        );
        self.state.borrow_mut().default_status = Some(status);
        self.render();
    }

    fn send(&self, request: Request) {
        (self.hooks.ask)(request);
    }

    fn set(&self, key: &str, value: &str) {
        self.send(Request::Set {
            key: key.to_owned(),
            value: value.to_owned(),
        });
    }

    fn fail(&self, message: String) {
        self.state.borrow_mut().error = message;
        self.render();
    }

    // ------------------------------------------------------------ callbacks

    fn wire(self: &Rc<Self>) {
        let w = &self.window;
        let me = Rc::downgrade(self);
        macro_rules! on {
            ($setter:ident, |$ui:ident $(, $arg:ident)*| $body:expr) => {{
                let me = me.clone();
                w.$setter(move |$($arg),*| {
                    if let Some($ui) = me.upgrade() {
                        $body
                    }
                });
            }};
        }
        on!(on_close_requested, |ui| (ui.hooks.close)());
        on!(on_search_edited, |ui| {
            ui.render_search();
            ui.window.invoke_scroll_to_top();
        });
        on!(on_choose, |ui, group, id| ui
            .choose(group.as_str(), id.as_str()));
        on!(on_toggle_band_motion, |ui| {
            let next = if ui.state.borrow().snapshot.value(app_core::BAND_MOTION_KEY) == "off" {
                "on"
            } else {
                "off"
            };
            ui.set(app_core::BAND_MOTION_KEY, next);
        });
        on!(on_toggle_sponsored_shortcuts, |ui| {
            let next = if ui
                .state
                .borrow()
                .snapshot
                .value(app_core::NEWTAB_SPONSORED_KEY)
                == "off"
            {
                "on"
            } else {
                "off"
            };
            ui.set(app_core::NEWTAB_SPONSORED_KEY, next);
        });
        on!(on_toggle_update_auto_check, |ui| {
            let next = if ui
                .state
                .borrow()
                .snapshot
                .value(app_core::UPDATE_AUTO_CHECK_KEY)
                == "off"
            {
                "on"
            } else {
                "off"
            };
            ui.set(app_core::UPDATE_AUTO_CHECK_KEY, next);
        });
        on!(on_toggle_suggestions, |ui| {
            let next = if ui.state.borrow().snapshot.value(SUGGEST_KEY) == "off" {
                "on"
            } else {
                "off"
            };
            ui.set(SUGGEST_KEY, next);
        });
        on!(on_apply_custom_engine, |ui| ui.apply_custom_engine());
        on!(on_add_site, |ui| ui.add_site());
        on!(on_remove_site, |ui, host| ui.remove_site(host.as_str()));
        on!(on_reset_permission, |ui, origin, kind| {
            if let Some(kind) = app_core::PermissionKind::from_name(kind.as_str()) {
                ui.send(Request::ResetPermission {
                    origin: origin.to_string(),
                    kind,
                });
            }
        });
        on!(on_reset_permissions, |ui, origin| {
            ui.send(Request::ResetPermissions(origin.to_string()));
        });
        on!(on_ask_delete_login, |ui, id| {
            ui.state.borrow_mut().confirm_login = id.parse().ok();
            ui.render();
        });
        on!(on_confirm_delete_login, |ui, id| {
            ui.state.borrow_mut().confirm_login = None;
            if let Ok(id) = id.parse() {
                ui.send(Request::DeleteLogin(id));
            }
        });
        on!(on_cancel_delete_login, |ui| {
            ui.state.borrow_mut().confirm_login = None;
            ui.render();
        });
        on!(on_apply_resource_custom, |ui| ui.apply_resource_custom());
        on!(on_change_downloads, |ui| {
            if let Some(path) = (ui.hooks.pick_folder)() {
                ui.set(DOWNLOADS_KEY, &path.to_string_lossy());
            }
        });
        on!(on_use_default_downloads, |ui| {
            ui.send(Request::Reset(DOWNLOADS_KEY.to_owned()));
        });
        on!(on_reset_accent, |ui| {
            ui.send(Request::Reset(app_core::ACCENT_KEY.to_owned()));
        });
        on!(on_import_pick, |ui, index| ui.import_pick(index));
        on!(on_open_full_disk_settings, |ui| {
            if let Err(err) = panels::run_open(&panels::settings_args()) {
                ui.fail(format!("Could not open System Settings: {err}"));
            }
        });
        on!(on_make_default, |ui| {
            ui.state.borrow_mut().default_note = String::new();
            (ui.hooks.make_default)(Box::new(ui.hooks.default_done));
        });
    }

    fn choose(&self, group: &str, id: &str) {
        match group {
            // The picker, the sidebar or a search result: the search ends on that section.
            "section" | "hit" => {
                let index = id.parse().unwrap_or(0);
                let from_search = group == "hit" || logic::is_search(&self.window.get_search());
                self.window.set_search(SharedString::new());
                self.window.set_section(index);
                self.render();
                if from_search {
                    self.window.invoke_scroll_to_top();
                }
            }
            "engine" => {
                if id == CUSTOM_ENGINE_ID {
                    self.state.borrow_mut().custom_engine = true;
                    self.render();
                } else {
                    self.state.borrow_mut().custom_engine = false;
                    self.set(ENGINE_KEY, id);
                }
            }
            "privacy" => self.set(PRIVACY_KEY, id),
            "newsite" => {
                self.state.borrow_mut().new_site_mode = id.to_owned();
                self.render();
            }
            "resource" => {
                if id == "custom" {
                    self.state.borrow_mut().custom_resource = true;
                    self.render();
                } else {
                    self.state.borrow_mut().custom_resource = false;
                    self.set(RESOURCE_KEY, id);
                }
            }
            "theme" => self.set(app_core::THEME_KEY, id),
            "mode" => self.set(app_core::MODE_KEY, id),
            "accent" => self.set(app_core::ACCENT_KEY, id),
            _ => {}
        }
    }

    fn apply_custom_engine(&self) {
        let name = self.window.get_custom_name();
        let template = self.window.get_custom_template();
        match logic::custom_engine_value(&name, &template) {
            Ok(value) => self.set(ENGINE_KEY, &value),
            Err(why) => self.fail(why),
        }
    }

    fn sites(&self) -> Vec<logic::SiteRule> {
        logic::parse_sites(self.state.borrow().snapshot.value(SITES_KEY))
    }

    fn add_site(&self) {
        let host = self.window.get_new_site_host();
        let mode = self.state.borrow().new_site_mode.clone();
        match logic::add_site(&self.sites(), &host, &mode) {
            Ok(rules) => {
                self.window.set_new_site_host(SharedString::default());
                self.set(SITES_KEY, &logic::serialise_sites(&rules));
            }
            Err(why) => self.fail(why),
        }
    }

    fn remove_site(&self, host: &str) {
        let rules = logic::remove_site(&self.sites(), host);
        self.set(SITES_KEY, &logic::serialise_sites(&rules));
    }

    fn apply_resource_custom(&self) {
        let fields = logic::CustomResource {
            budget_mb: self.window.get_res_budget().to_string(),
            freeze_s: self.window.get_res_freeze().to_string(),
            discard_s: self.window.get_res_discard().to_string(),
            grace_s: self.window.get_res_grace().to_string(),
        };
        match logic::custom_resource_value(&fields) {
            Ok(value) => self.set(RESOURCE_KEY, &value),
            Err(why) => self.fail(why),
        }
    }

    fn import_pick(&self, index: i32) {
        let (sources, busy) = {
            let st = self.state.borrow();
            (
                browser_sources(&st.import.sources),
                st.import.status == MenuStatus::Importing,
            )
        };
        if busy {
            return;
        }
        let Some(tab) = (self.hooks.normal_tab)() else {
            self.state.borrow_mut().import.status = MenuStatus::Message {
                text: "Open a page in a normal window first".to_owned(),
                hint: None,
            };
            self.render();
            return;
        };
        let index = usize::try_from(index).unwrap_or(usize::MAX);
        let (source, what) = if let Some(source) = sources.get(index) {
            (
                source.clone(),
                app_core::ImportWhat {
                    bookmarks: true,
                    history: true,
                    passwords: false,
                },
            )
        } else {
            let Some(path) = (self.hooks.pick_csv)() else {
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
        };
        self.state.borrow_mut().import.status = MenuStatus::Importing;
        self.render();
        self.send(Request::Import { tab, source, what });
    }

    // --------------------------------------------------------------- render

    /// Fills the result list from the search field.
    fn render_search(&self) {
        let query = self.window.get_search();
        let rows = logic::search_settings(&query)
            .iter()
            .map(|hit| RowItem {
                id: text(&hit.section.index().to_string()),
                title: text(hit.label),
                subtitle: text(hit.section.title()),
                ..RowItem::default()
            })
            .collect();
        set_model(&self.search_rows, rows);
        self.window.set_searching(logic::is_search(&query));
    }

    fn render(&self) {
        self.render_search();
        let st = self.state.borrow();
        let snap = &st.snapshot;
        let w = &self.window;

        let section = Section::from_index(w.get_section());
        set_model(
            &self.section_choices,
            SECTIONS
                .iter()
                .map(|s| choice(&s.index().to_string(), s.title(), *s == section))
                .collect(),
        );
        w.set_section_label(text(section.title()));
        w.set_error(text(&st.error));

        // General.
        let engine_value = logic::parse_engine_value(snap.value(ENGINE_KEY));
        let custom_stored = matches!(engine_value, logic::EngineValue::Custom { .. });
        let custom_shown = custom_stored || st.custom_engine;
        let mut engines: Vec<ChoiceItem> = snap
            .engines
            .iter()
            .map(|(id, name)| {
                let on = !custom_shown && engine_value == logic::EngineValue::BuiltIn(id.clone());
                choice(id, name, on)
            })
            .collect();
        engines.push(choice(CUSTOM_ENGINE_ID, "Custom…", custom_shown));
        let engine_label = match &engine_value {
            _ if custom_shown => "Custom…".to_owned(),
            logic::EngineValue::BuiltIn(id) => snap
                .engines
                .iter()
                .find(|(i, _)| i == id)
                .map_or_else(|| id.clone(), |(_, n)| n.clone()),
            logic::EngineValue::Custom { name, .. } => name.clone(),
        };
        set_model(&self.engine_choices, engines);
        w.set_engine_label(text(&engine_label));
        w.set_engine_custom(custom_shown);
        if let logic::EngineValue::Custom { name, template } = &engine_value
            && w.get_custom_name().is_empty()
            && w.get_custom_template().is_empty()
        {
            w.set_custom_name(text(name));
            w.set_custom_template(text(template));
        }
        w.set_suggestions(snap.value(SUGGEST_KEY) != "off");
        w.set_band_motion(snap.value(app_core::BAND_MOTION_KEY) != "off");
        w.set_sponsored_shortcuts(snap.value(app_core::NEWTAB_SPONSORED_KEY) != "off");
        w.set_update_auto_check(snap.value(app_core::UPDATE_AUTO_CHECK_KEY) != "off");

        // Privacy.
        let default_mode = snap.value(PRIVACY_KEY);
        set_model(
            &self.privacy_choices,
            PRIVACY_MODES
                .iter()
                .map(|m| choice(m, logic::privacy_label(m), *m == default_mode))
                .collect(),
        );
        set_model(
            &self.site_mode_choices,
            PRIVACY_MODES
                .iter()
                .map(|m| choice(m, logic::privacy_label(m), *m == st.new_site_mode))
                .collect(),
        );
        set_model(
            &self.site_rows,
            logic::parse_sites(snap.value(SITES_KEY))
                .into_iter()
                .map(|r| RowItem {
                    id: text(&r.host),
                    title: text(&r.host),
                    tag: text(logic::privacy_label(&r.mode)),
                    ..RowItem::default()
                })
                .collect(),
        );

        // Site permissions: one header row per origin, then one row per decision.
        let mut rows = Vec::new();
        for group in logic::group_permissions(&snap.permissions) {
            rows.push(RowItem {
                id: text(&group.origin),
                title: text(&group.origin),
                header: true,
                enabled: true,
                ..RowItem::default()
            });
            for line in &group.lines {
                rows.push(RowItem {
                    id: text(&group.origin),
                    id2: text(line.kind.name()),
                    title: text(line.label),
                    tag: text(if line.allowed { "Allowed" } else { "Blocked" }),
                    enabled: true,
                    ..RowItem::default()
                });
            }
        }
        set_model(&self.permission_rows, rows);

        // Passwords: origin and user name; the password never reaches the UI.
        set_model(
            &self.login_rows,
            logic::login_lines(&snap.logins)
                .into_iter()
                .map(|l| RowItem {
                    id: text(&l.id.to_string()),
                    title: text(&l.origin),
                    subtitle: text(&l.username),
                    confirm: st.confirm_login == Some(l.id),
                    enabled: true,
                    ..RowItem::default()
                })
                .collect(),
        );

        // Resource mode.
        let (resource_id, fields) = logic::parse_resource_value(snap.value(RESOURCE_KEY));
        let resource_custom = resource_id == "custom" || st.custom_resource;
        set_model(
            &self.resource_choices,
            RESOURCE_CHOICES
                .iter()
                .map(|c| {
                    let on = if c.id == "custom" {
                        resource_custom
                    } else {
                        !resource_custom && c.id == resource_id
                    };
                    ChoiceItem {
                        detail: text(c.detail),
                        ..choice(c.id, c.title, on)
                    }
                })
                .collect(),
        );
        w.set_resource_custom(resource_custom);
        if resource_id == "custom" && w.get_res_freeze().is_empty() {
            w.set_res_budget(text(&fields.budget_mb));
            w.set_res_freeze(text(&fields.freeze_s));
            w.set_res_discard(text(&fields.discard_s));
            w.set_res_grace(text(&fields.grace_s));
        }

        // Downloads.
        w.set_downloads_dir(text(&snap.downloads_dir));
        w.set_downloads_default(snap.is_default(DOWNLOADS_KEY));

        // Appearance.
        let current = &st.appearance;
        let theme_id = |id: &str| theme::ThemeId::parse(id).unwrap_or_default();
        set_model(
            &self.theme_choices,
            THEME_CHOICES
                .iter()
                .map(|(id, label)| {
                    let preview = theme::palette(theme_id(id), st.dark, None);
                    ChoiceItem {
                        color: color(preview.band),
                        color2: color(preview.accent),
                        ..choice(id, label, current.theme == theme_id(id))
                    }
                })
                .collect(),
        );
        let mode_value = snap.value(app_core::MODE_KEY);
        set_model(
            &self.mode_choices,
            MODE_CHOICES
                .iter()
                .map(|(id, label)| choice(id, label, *id == mode_value))
                .collect(),
        );
        let accent_value = snap.value(app_core::ACCENT_KEY).to_ascii_lowercase();
        set_model(
            &self.accent_choices,
            ACCENT_SWATCHES
                .iter()
                .map(|hex| ChoiceItem {
                    color: Rgba::parse(hex).map(color).unwrap_or_default(),
                    ..choice(hex, hex, *hex == accent_value)
                })
                .collect(),
        );
        w.set_accent_default(accent_value.is_empty());

        // Import.
        let mut rows: Vec<RowItem> = browser_sources(&st.import.sources)
            .iter()
            .map(|s| RowItem {
                title: text(&panels::import_label(s)),
                subtitle: text("Bookmarks and history"),
                tag: text("Import"),
                enabled: true,
                ..RowItem::default()
            })
            .collect();
        rows.push(RowItem {
            title: text(panels::MENU_CSV_LABEL),
            subtitle: text("Passwords from a CSV file exported by another browser"),
            tag: text("Choose file…"),
            enabled: true,
            ..RowItem::default()
        });
        let importing = st.import.status == MenuStatus::Importing;
        for row in &mut rows {
            row.enabled = !importing;
        }
        set_model(&self.import_rows, rows);
        w.set_import_status(text(&st.import.status_text(false)));
        w.set_import_hint(text(&st.import.hint_text(false)));
        w.set_import_settings_button(st.import.shows_settings_button(false));

        // Default browser.
        let status = st.default_status.unwrap_or(DefaultBrowser::NotDefault);
        w.set_default_status(text(&status.text()));
        let note = if st.default_note.is_empty() {
            status.note().to_owned()
        } else {
            st.default_note.clone()
        };
        w.set_default_note(text(&note));
        w.set_default_can_set(status.can_set());
        w.set_default_button(text(&DefaultBrowser::button_label()));
    }
}

/// The browsers of `sources` (every source but the CSV file).
fn browser_sources(sources: &[app_core::ImportSource]) -> Vec<app_core::ImportSource> {
    sources
        .iter()
        .filter(|s| !matches!(s, app_core::ImportSource::PasswordCsv(_)))
        .cloned()
        .collect()
}

/// The appearance the stored settings say.
fn appearance_of(snapshot: &Snapshot) -> Appearance {
    Appearance::from_values(
        snapshot.value(app_core::THEME_KEY),
        snapshot.value(app_core::MODE_KEY),
        snapshot.value(app_core::ACCENT_KEY),
    )
    .with_band_motion(snapshot.value(app_core::BAND_MOTION_KEY))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_appearance_follows_the_stored_values() {
        let mut snapshot = Snapshot::default();
        snapshot
            .values
            .insert(app_core::THEME_KEY.to_owned(), "polar".to_owned());
        snapshot
            .values
            .insert(app_core::MODE_KEY.to_owned(), "light".to_owned());
        assert_eq!(
            appearance_of(&snapshot),
            Appearance::from_values("polar", "light", "")
        );
        assert_eq!(appearance_of(&Snapshot::default()), Appearance::default());
        assert!(appearance_of(&Snapshot::default()).band_motion);
        snapshot
            .values
            .insert(app_core::BAND_MOTION_KEY.to_owned(), "off".to_owned());
        assert!(!appearance_of(&snapshot).band_motion);
    }

    #[test]
    fn only_browsers_get_an_import_row() {
        let sources = [
            app_core::ImportSource::Safari,
            app_core::ImportSource::PasswordCsv(PathBuf::from("/x.csv")),
        ];
        assert_eq!(
            browser_sources(&sources),
            vec![app_core::ImportSource::Safari]
        );
    }
}
