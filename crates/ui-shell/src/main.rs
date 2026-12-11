//! The browser window on app-core. By default the mock engine (no real pages);
//! built with `--features cef` it uses the real CEF engine and shows pages in
//! the window's page area (`scripts/run-cef.sh`). Profile flags as in `tower-cli`: `--profile-name`,
//! `--private`, `--profiles-root`. `--wake-tabs` (test option) activates every
//! restored tab once, about 1 s apart, then the tab that was active. `--mock-keychain` (test
//! option, CEF build) gives the engine Chromium's mock keychain: no real keychain access and no
//! password dialog, but cookies and passwords of that run are not protected by it. `--show-close-button`
//! (test option) keeps the island's close button (✕) visible, for screenshots. `--suggest-text <text>`
//! (test option) opens the address field about 5 s after start as if the text had been typed, so the
//! suggestion panel shows without keyboard input. `--find-text <text>` (test option) opens the find
//! bar on the active tab with that text once its page has loaded, and `--zoom-percent <n>` (test
//! option) zooms the active tab's site to n percent then, so screenshots show both without input.
//! `--pin-tab <n>` (test option, may be repeated) pins the n-th tab 2 s after start. `--second-window <url>` and
//! `--private-window <url>` (test options) open a second and a private window about 3 s after start and show that
//! address in them, so screenshots show several windows without input. `--smoke` runs for 3 s, prints what
//! happened, then exits; on a profile with no saved tabs it first opens two.
//!
//! The window is the top bar of `design/tokens.md`: a band above the page with
//! the island (one tile per tab, the active title next to its tile), pills and
//! the real window buttons. On macOS the band background and the glass are
//! native views under the transparent Slint surface (`chrome_native.rs`); the
//! colors come from the `appearance.*` settings (`theme.rs`), read at start,
//! and follow the system light/dark setting and "Reduce Transparency" /
//! "Reduce Motion" while running (a change made in the settings panel repaints every window at once).
//! The band background's slow drift (`appearance.band_motion`, "Animated background" in Settings → Appearance,
//! applied to every window at once) is a Core Animation on the native blobs; it stops by itself while Reduce Motion
//! or macOS Low Power Mode is on or the window is not visible (minimized, covered, on another Space; per window,
//! from `NSWindow.occlusionState`), and starts again when they end (`chrome_native`). Shortcuts: Cmd+, settings panel (opens or closes it; also the dots menu's "All settings…"; one panel for the app, app-wide, see below), Cmd+T new tab, Cmd+W close,
//! Cmd+N new window, Cmd+Shift+N private window, Cmd+Shift+W close the window (the last one quits; the
//! window you press it in is the one that acts), Cmd+L address field, Cmd+K Launchpad (like Cmd+T), Cmd+[ back, Cmd+] forward, Cmd+R reload, Cmd+F find in page (the
//! find bar replaces the island; Enter / Cmd+G next, Shift+Enter / Shift+Cmd+G previous, Esc or ✕
//! closes), Cmd+= / Cmd++ zoom in, Cmd+- zoom out, Cmd+0 reset, Cmd+P print (system print dialog), Cmd+Option+I or Cmd+Option+J developer tools of the active tab (also the dots menu's "Developer tools" row; disabled in protected windows; right click → Inspect), Cmd+Shift+T reopen the last closed tab, Cmd+D bookmark the page (again: remove the bookmark; the star at the left end of the right pill shows and does the same, dimmed on pages that cannot be bookmarked and in protected windows), Cmd+Option+B address field with the list of all bookmarks (the field emptied shows it too), Cmd+Y history panel (search field, list by day, ✕ per row, "Clear history…"; again closes it), Cmd+Option+L or the download button in the right pill: downloads panel (a ring on the button shows the progress of live downloads; again closes it; Esc, a click on the page or opening the address field closes either panel) (zoom is per site; a badge in the
//! right pill shows a level other than 100 % and a click on it resets).
//!
//! The menu bar (`menu_mac`, macOS) provides Cmd+Q (the clean quit, as `quit_app`), Cmd+H, Cmd+Option+H, Cmd+M, Cmd+` and the edit commands (Cmd+Z/X/C/V/A) for web pages; the app's own shortcuts stay in Slint.
//! The navigation pill has back, forward, reload / stop and a fit button that zooms the window to the screen
//! (the standard macOS zoom, not full screen; again: back to the previous size).
//!
//! Tiles: a drag moves a tile (and its tabs) along the island, a right-click opens the tab menu in
//! the island's place (Pin / Unpin, Mute / Unmute, Close; Esc or ✕ cancels). Pinned tabs leave the
//! island and show as one favicon each in a pill right of the navigation pill (click activates,
//! right-click opens the same menu; at most five, more stay in the island). A muted tab shows a
//! speaker-off badge on its tile or pill icon; a click unmutes.
//!
//! Windows: every window is its own `Shell` (top bar, tab list, suggestion panel) with its own native views
//! (`chrome_native`, keyed by the window) and its own page area for the engine. A private window shows a violet
//! band and a "Private" marker left of the navigation pill; its pages use the engine's in-memory data store, and
//! nothing of it is saved or restored (see `app_core`). The red close button closes only that window, except the
//! last one, which ends the app as before.
//!
//! While the address field is open and has text, a panel with suggestions (open tabs, bookmarks, history, the search
//! engine's suggestions) shows above the page, in its own transparent window
//! (`chrome_native::panel_install`; the window is hidden and detached, and attached to the main window only while rows show); ↑/↓ select, Enter or a click opens, Esc closes. The searches run on
//! the core thread (`suggest::spawn_worker`), never on the UI thread.
//!
//! The history and downloads panels (`panels`) share ONE more overlay window per browser window
//! (`chrome_native::pop_install`, only one panel at a time); unlike the suggestion panel it is
//! interactive (mouse and keyboard). Its worker (`panels::spawn_worker`, on the core thread) reads
//! the history and polls the downloads; private and protected windows only show a note there.
//!
//! The round new-tab button, ⌘T, ⌘K (⌘L still edits the address) and the dots menu's "New tab" no longer create a blank tab: they open the Launchpad
//! (`PopMode::Launchpad`, `launchpad`) in that same overlay window, ON TOP of the current tab (the page stays loaded
//! and visible, dimmed, and is never navigated). Its card is opaque (no blur) with a search field, a round "···"
//! button (the sponsored switch and "Ayarlar…") and sections of icon tiles: most visited sites, bookmarks, open tabs
//! and (a normal window, `newtab.show_sponsored` on, a non-empty list) sponsored tiles; empty sections are hidden and
//! "Daha fazla" grows one to three rows. Typed text shows the search result list. An open tab is switched to,
//! every other tile or result opens in a NEW tab. A second press of the button or ⌘T, Esc or a click outside closes it.
//! It works without a tab; private and protected windows only show the field, the open tabs and typed results.
//!
//! A blank tab (`about:blank`, an empty address) shows no page: the page area stays empty (the window's plain
//! background; the shell hides that window's native page view while the ACTIVE tab is blank,
//! `chrome_native::set_page_blank`, separate from full screen) and the Launchpad opens over it by itself, once each
//! time a blank tab becomes the active one (`launchpad::auto_open`): at startup with a blank tab, after the last tab
//! was closed (the core opens a blank one) and when switching to an existing blank tab. Esc or a click outside closes
//! it and it stays closed until the next change; it never opens by itself in page full screen. The
//! `newtab.show_sponsored` setting (stored through the settings worker, also from private and protected windows;
//! also a switch in Settings > Privacy) reaches every open window (`settings_changed`).
//!
//! The settings panel (`settings_ui`, `settings_worker`, `ui/settings.slint`, rules in `settings_logic`) is docked
//! on the right of a browser window, from under the top bar to the bottom, 420 px wide (narrower, down to 320 px, on
//! narrow windows so page stays visible; `panels::layout::settings_frame`). It lies over the page, which stays
//! visible and clickable beside it, and follows its window (a native child window, `chrome_native::settings_attach`;
//! it slides in, at once with Reduce Motion). One panel for the whole app: the dots menu's "All settings…" opens it
//! in that window (moving it from another), Cmd+, opens or closes it; ✕, Esc while it has the keyboard, and closing
//! its window close it. It has a section picker (General, Privacy, Site permissions, Passwords, Resource mode,
//! Downloads, Appearance, Import, Default browser; the component's sidebar needs 640 px); smallest browser window:
//! 480 x 360. It always works on the normal
//! profile, also when opened from a private or protected window, stores every change at once, and reads and
//! writes only on the core thread. "Make Tower Browser the default browser" asks macOS (its own dialog); an unbundled
//! development run shows the button disabled.
//!
//! The right pill's dots button opens the menu in the same overlay window (`PopMode::Menu`), with the actions the app
//! already has, in Chrome's order and each with its shortcut at the right end: New tab, New window, New private window |
//! History, Downloads, Bookmarks, Privacy and blocking (the shield popover) | Find…, Print… | All settings…, "Import from
//! <Browser>" for each browser found on this Mac (Chrome, Edge, Brave, Arc, Vivaldi, Safari, Firefox: bookmarks and
//! history), "Import passwords from CSV file…" (a native `NSOpenPanel`, `chrome_native::pick_csv_file`) and Developer
//! tools | Quit Tower Browser (the same way as closing the last window: the session is saved and the core joined, see
//! `quit_app`). A pick closes the menu first, then runs the action (a panel replaces the menu: one panel at a time).
//! Rows the window or tab cannot do are dimmed and inert, by the rule their shortcut has (`panels::menu_rows`: Find,
//! Print, Privacy and Developer tools need a tab, Developer tools not in a protected window, the imports not in a
//! private or protected window). ↑/↓ move the selection over the enabled rows, Enter runs it, Esc or a click outside
//! closes; a menu taller than the window scrolls. The import runs on the core thread (`panels::Request::Import`), never
//! on the UI thread, and the result line shows in the menu; Safari without Full Disk Access shows the hint and a button
//! that opens that settings pane. Private and protected windows show the import rows disabled ("Open a normal window to
//! import"). There is no profile row: a profile is a launch option (`--profile-name`) and cannot be switched while
//! running. Above the rows sits a quick settings block: the "Ad blocking" switch (`privacy.default`: off stores `off`,
//! on stores `balanced`, also after `strict`), the theme mode (Auto / Light / Dark, `appearance.mode`) and the active
//! tab's zoom (disabled without a tab). The two settings go through the settings worker like the settings panel's, so
//! they apply live, also from private and protected windows. A click there keeps the menu open (and pins a hover-opened
//! one); the keyboard selection skips the block. The settings panel opens on a given section too (`Command::ShowSettings(Some(..))`: the shield popover's
//! "Privacy settings…" opens Privacy).
//!
//! Saved logins use the same overlay window (two more panels). When a page reports a submitted
//! login (`TabInfo::login_offer`) the active tab shows "Save password for <site>?" with the user
//! name and dots (the UI never receives the password) and the buttons "Save" and "Not now"; Esc
//! or a click outside is "Not now", a tab switch only hides it (the offer stays on its tab until
//! it navigates to another site or closes). A key button at the trailing end of the address field
//! (visible when the page has a login form and saved logins exist; never in a protected window,
//! and a private window may fill) opens the list of saved user names of the site (read on the
//! core thread, `panels::Request::Logins`); a pick fills the page (`BrowserHandle::fill_login`)
//! and never submits it. Private windows get no save prompt. Full screen hides these panels too.
//!
//! Site permissions use the same overlay window (`PopMode::Permission`). When a page asks for the
//! camera, microphone, location or notifications and no remembered decision answers it
//! (`TabInfo::permission_prompt`) the active tab shows "<site> wants to" with one line per kind
//! ("Use your camera", ...), the buttons "Allow" and "Block" and a "Remember for this site"
//! checkbox (private windows: "Remember until this window closes", unchecked at first). Esc or a
//! click outside is "Block" this time only (nothing remembered); a tab switch hides it and it
//! shows again on its tab while the request is pending. A protected window never asks. Full
//! screen hides it like the other panels.
//!
//! A click on a site group's tile in the island opens the group list (`PopMode::Groups`) under the
//! island: the group's tabs with icon, title and a ✕ per row, the active tab highlighted, long
//! groups scroll. A row click activates that tab and closes the list; ✕ closes the tab and the list
//! stays (it closes with the group's last tab); ↑/↓ move the selection, Enter picks, Esc, a click
//! outside or a second click on the same tile close it. The "+N" tile opens the same list with the
//! collapsed groups (site name, tab count; a pick activates the group's last active tab, no ✕).
//! It works in normal, private and protected windows (it lists this window's tabs only); full
//! screen hides it like the other panels.
//!
//! The shield in the right pill opens the shield popover (`PopMode::Shield`) under it: the site, the
//! requests blocked on this page and in total, the five most blocked domains (or "Nothing blocked on
//! this page yet"), a Strict / Balanced / Off picker for this site and a "Privacy settings…" row
//! that opens the settings panel. The icon itself never shows a number. A pick stores the mode
//! (the default mode clears the site's override), reloads the tab and says so in a hint line. The
//! data is read on the panel worker when it opens and refreshed about every 500 ms while it is
//! open. Pages without a host and protected windows show the counts with the picker off; private
//! windows use the same per-site modes as normal ones. A second click, Esc or a click outside
//! close it; full screen hides it like the other panels.
//!
//! In-app update (`updater`, `update_notice`): once the core is up (never with `--smoke`) a task on the core
//! thread looks hourly whether the `update.auto_check` setting is on and a daily check is due; the check runs
//! on its own thread (`updater::spawn_check`), downloads a newer signed version into
//! `<profile>/update-cache`, and then every window shows the "Restart to update" notice (a window opened
//! later shows it too). "Restart" installs it on a worker thread over the running `Tower Browser.app` (rollback on
//! failure), then quits the normal way (session saved); after the core and the engine have stopped, `main`
//! starts the new app with `/usr/bin/open -n`. An unbundled development run only logs and hides the notice.
//! The server address and the trusted keys are still placeholders, so a real check fails (logged, never
//! shown) until the server exists.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use app_core::{Browser, BrowserConfig, BrowserHandle, Lifecycle, WindowId};
use engine_api::{BrowserEngine, EventSink};
#[cfg(not(feature = "cef"))]
use engine_mock::MockEngine;

#[cfg(all(feature = "cef", target_os = "macos"))]
use objc2::rc::Retained;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{ComponentHandle, Timer, TimerMode};
use ui_shell::CHROME_HEIGHT;
use ui_shell::bridge::{Bridge, CommandSender, Event};
use ui_shell::launch::{Options, Selection, USAGE};
use ui_shell::panels;
use ui_shell::settings_logic;
use ui_shell::settings_ui::{self, SettingsUi};
use ui_shell::settings_worker;
use ui_shell::suggest::{self, RequestSender};
use ui_shell::theme::{self, Appearance};
use ui_shell::ui::Shell;
use ui_shell::updater;
use ui_shell::view_model::Command;

mod chrome_native;
#[cfg(target_os = "macos")]
mod menu_mac;

/// A repeating timer on the native run loop, outside winit's event handler.
/// CEF's work can trigger native view callbacks that winit would reject
/// ("another event is currently being handled") if it ran from a Slint timer.
#[cfg(all(feature = "cef", target_os = "macos"))]
mod native_timer {
    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2_foundation::{NSRunLoop, NSRunLoopCommonModes, NSTimer};
    use std::ptr::NonNull;

    /// Calls `tick` every `seconds` on the main run loop until the timer is dropped
    /// and invalidated by the caller.
    pub fn start(seconds: f64, tick: impl Fn() + 'static) -> Retained<NSTimer> {
        let block = RcBlock::new(move |_timer: NonNull<NSTimer>| tick());
        // SAFETY: the block takes the timer pointer NSTimer passes it and
        // outlives the call (the timer copies it); the mode constant is valid
        // and the timer is added on the main thread, where `start` is called.
        unsafe {
            let timer = NSTimer::timerWithTimeInterval_repeats_block(seconds, true, &block);
            NSRunLoop::currentRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
            timer
        }
    }
}

/// One open window on the UI thread: its shell and its state.
struct WindowUi {
    shell: Rc<Shell>,
    private: bool,
    /// Set once the user asked to close it; it no longer counts as open.
    closing: Cell<bool>,
    /// The key of its native views, once they are installed.
    #[cfg(target_os = "macos")]
    native: Cell<Option<chrome_native::WindowKey>>,
}

/// What every window shares (UI thread only).
struct Env {
    sender: CommandSender,
    /// Asks the suggestion worker (one for the app) for answers.
    suggest: RequestSender,
    /// Asks the history / downloads worker (one for the app).
    panels: panels::RequestSender,
    /// Asks the settings worker (one for the app) for answers.
    settings: settings_worker::RequestSender,
    /// The `appearance.*` settings in force (changes with the settings panel).
    appearance: Cell<Appearance>,
    /// The `newtab.show_sponsored` setting now (a new window starts with it).
    show_sponsored: Cell<bool>,
    /// Whether the default blocking mode is on now (a new window starts with it).
    blocking: Cell<bool>,
    system: Cell<SystemLook>,
    /// How many windows were opened so far (cascade offset, panel sequence base).
    opened: Cell<u64>,
    #[cfg(feature = "cef")]
    cef: engine_cef::CefShared,
}

thread_local! {
    /// The open windows, reachable from callbacks queued on the UI thread.
    static WINDOWS: RefCell<BTreeMap<WindowId, Rc<WindowUi>>> = const { RefCell::new(BTreeMap::new()) };
    static ENV: RefCell<Option<Rc<Env>>> = const { RefCell::new(None) };
    /// The settings panel's component (one for the app), created the first time it is opened.
    static SETTINGS: RefCell<Option<Rc<SettingsUi>>> = const { RefCell::new(None) };
    /// The window the settings panel is open in (or about to be, while its native host starts).
    static SETTINGS_IN: Cell<Option<WindowId>> = const { Cell::new(None) };
    /// The settings component's window is the native panel host (`chrome_native::settings_install`).
    #[cfg(target_os = "macos")]
    static SETTINGS_HOSTED: Cell<bool> = const { Cell::new(false) };
    /// The window that asked the suggestion worker last: its answers go there.
    static SUGGEST_TARGET: Cell<Option<WindowId>> = const { Cell::new(None) };
}

/// The window `id`, if it is open.
fn window_ui(id: WindowId) -> Option<Rc<WindowUi>> {
    WINDOWS.with(|w| w.borrow().get(&id).cloned())
}

/// The first window (the one the single-window test options act on).
fn primary() -> Option<Rc<WindowUi>> {
    WINDOWS.with(|w| w.borrow().values().next().cloned())
}

fn env() -> Option<Rc<Env>> {
    ENV.with(|e| e.borrow().clone())
}

/// Opens app-core with the mock engine on its own thread (a small
/// single-thread tokio runtime) and returns once it is ready.
struct Core {
    sender: CommandSender,
    /// Asks the suggestion worker (same runtime) for answers.
    suggest: RequestSender,
    /// Asks the history / downloads worker (same runtime).
    panels: panels::RequestSender,
    /// Asks the settings worker (same runtime).
    settings: settings_worker::RequestSender,
    restored: usize,
    /// The windows that exist at start, with their private flag.
    windows: Vec<(WindowId, bool)>,
    /// The `appearance.*` settings as stored when the core started.
    appearance: Appearance,
    /// The `newtab.show_sponsored` setting as stored when the core started.
    show_sponsored: bool,
    /// Whether the default blocking mode was on when the core started.
    blocking: bool,
    thread: std::thread::JoinHandle<()>,
}

/// Reads the `appearance.*` settings (an unreadable one means its default).
async fn read_appearance(handle: &BrowserHandle) -> Appearance {
    let get = async |key: &str| {
        handle
            .get_setting(key)
            .await
            .map(|s| s.value)
            .unwrap_or_default()
    };
    Appearance::from_values(
        &get(app_core::THEME_KEY).await,
        &get(app_core::MODE_KEY).await,
        &get(app_core::ACCENT_KEY).await,
    )
    .with_band_motion(&get(app_core::BAND_MOTION_KEY).await)
}

/// Reads the `newtab.show_sponsored` setting (an unreadable one means on).
async fn read_show_sponsored(handle: &BrowserHandle) -> bool {
    let value = handle
        .get_setting(app_core::NEWTAB_SPONSORED_KEY)
        .await
        .map(|s| s.value)
        .unwrap_or_default();
    ui_shell::launchpad::sponsored_on(&value)
}

/// Reads whether the default blocking mode is on (an unreadable one means on).
async fn read_blocking(handle: &BrowserHandle) -> bool {
    let value = handle
        .get_setting(ui_shell::panels::MENU_BLOCKING_KEY)
        .await
        .map(|s| s.value)
        .unwrap_or_default();
    ui_shell::panels::quick_blocking_on(&value)
}

/// The in-app update loop (a task on the core runtime): every `POLL_INTERVAL` it reads
/// `update.auto_check` again, and when a check is due (`updater::check_and_prepare` decides) prepares
/// a newer version in the cache. A ready update reaches every window as the "Restart to update"
/// notice. While one waits, no further check runs. Errors are logged by the updater only.
async fn update_checks(handle: BrowserHandle, profile: PathBuf) {
    let bundle = updater::current_bundle();
    let installed = bundle.as_deref().and_then(installer::read_bundle_version);
    let mut tick = tokio::time::interval(updater::POLL_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        if updater::pending_version().is_some() {
            continue;
        }
        let auto_check = handle
            .get_setting(app_core::UPDATE_AUTO_CHECK_KEY)
            .await
            .is_ok_and(|s| updater::auto_check_enabled(&s.value));
        if !auto_check {
            continue;
        }
        let opts = updater::production_options(&profile, installed);
        let now = std::time::SystemTime::now();
        if let Some(prepared) = updater::spawn_check(profile.clone(), auto_check, now, opts).await {
            let version = prepared.version.to_string();
            updater::set_pending(prepared);
            let _ = slint::invoke_from_event_loop(move || update_ready(&version));
        }
    }
}

/// A prepared update is ready: every open window shows the notice (a protected window ignores it).
fn update_ready(version: &str) {
    let all: Vec<Rc<WindowUi>> = WINDOWS.with(|w| w.borrow().values().cloned().collect());
    for win in all {
        win.shell.update_ready(version);
    }
}

/// The bundle to start once the app has stopped (set after a successful install).
static RELAUNCH: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// "Restart" in the update notice (UI thread): installs the prepared update over the running app
/// on a worker thread, then quits the normal way. The new app is started by `main` after the
/// engine has stopped. Without a bundle (development run) or a prepared update it only logs.
fn restart_update() {
    let Some(bundle) = updater::current_bundle() else {
        eprintln!("tower: update: not running from an app bundle; nothing installed");
        return;
    };
    let Some(prepared) = updater::take_pending() else {
        eprintln!("tower: update: nothing is prepared");
        return;
    };
    let spawned = std::thread::Builder::new()
        .name("tower-update-apply".into())
        .spawn(move || {
            let relaunch = |bundle: &std::path::Path| {
                if let Ok(mut slot) = RELAUNCH.lock() {
                    *slot = Some(bundle.to_path_buf());
                }
            };
            match updater::apply_and_relaunch(Some(&prepared), Some(&bundle), &relaunch) {
                updater::RestartOutcome::Relaunched => {
                    let _ = slint::invoke_from_event_loop(quit_app);
                }
                other => eprintln!("tower: update not installed: {other:?}"),
            }
        });
    if let Err(err) = spawned {
        eprintln!("tower: update: cannot start the install: {err}");
    }
}

/// Builds the engine on the core thread once the event sink exists.
type EngineFactory = Box<dyn FnOnce(Arc<dyn EventSink>) -> Arc<dyn BrowserEngine> + Send>;

/// Test option `--wake-tabs`: activates every tab once in strip order through
/// the same call a tab click uses, then the tab that was active at the start.
/// Runs as a task on the core runtime, so the UI thread is never blocked.
async fn wake_tabs(handle: BrowserHandle) {
    let step = Duration::from_secs(1);
    let Ok(tabs) = handle.tabs().await else {
        return;
    };
    let original = tabs
        .iter()
        .find(|t| t.lifecycle == Lifecycle::Active)
        .map(|t| t.id);
    // Let the window and the page area come up first.
    tokio::time::sleep(Duration::from_secs(3)).await;
    for tab in &tabs {
        // A tab closed in the meantime is skipped.
        if let Err(err) = handle.activate(tab.id).await {
            eprintln!("wake-tabs: skipped {:?}: {err}", tab.id);
        }
        tokio::time::sleep(step).await;
    }
    if let Some(id) = original
        && let Err(err) = handle.activate(id).await
    {
        eprintln!("wake-tabs: original tab {id:?}: {err}");
    }
    println!("wake-tabs: done, {} tabs", tabs.len());
}

/// Test options `--second-window` and `--private-window`: a few seconds after
/// start a new window opens (through the same call ⌘N and ⌘⇧N use) and its
/// blank tab goes to `url`. Runs as a task on the core runtime.
async fn open_test_window(handle: BrowserHandle, private: bool, url: String) {
    tokio::time::sleep(Duration::from_secs(3)).await;
    let window = match handle.new_window(private).await {
        Ok(window) => window,
        Err(err) => {
            eprintln!("test window: {err}");
            return;
        }
    };
    let tab = match handle.tabs().await {
        Ok(tabs) => tabs.into_iter().find(|t| t.window == window),
        Err(_) => None,
    };
    if let Some(tab) = tab
        && let Err(err) = handle.navigate(tab.id, &url).await
    {
        eprintln!("test window: {err}");
    }
}

/// The test windows to open (`--second-window`, `--private-window`).
#[derive(Clone, Default)]
struct TestWindows {
    second: Option<String>,
    private: Option<String>,
}

/// Where the password key lives: the macOS keychain normally, memory only
/// with `--mock-keychain` (which never asks the keychain for anything).
fn key_store(mock_keychain: bool) -> Arc<dyn app_core::KeyStore> {
    #[cfg(target_os = "macos")]
    if !mock_keychain {
        return Arc::new(app_core::KeychainKeyStore::new());
    }
    let _ = mock_keychain;
    Arc::new(app_core::MemoryKeyStore::new())
}

fn start_core(
    data_dir: PathBuf,
    smoke: bool,
    wake: bool,
    test_windows: TestWindows,
    make_engine: EngineFactory,
    key_store: Arc<dyn app_core::KeyStore>,
) -> Result<Core, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let update_dir = data_dir.clone();
    let thread = std::thread::Builder::new()
        .name("tower-core".into())
        .spawn(move || {
            runtime.block_on(async move {
                let mut config = BrowserConfig::new(data_dir).with_key_store(key_store);
                // Keep filter lists current: app-core updates them in the background at start (never
                // blocks the window; core-filters ETag/age rules decide). `--smoke` stays offline.
                config.filter_auto_update = !smoke;
                let started = Browser::start(config, make_engine).await;
                let (handle, report) = match started {
                    Ok(started) => started,
                    Err(err) => {
                        let _ = ready_tx.send(Err(err.to_string()));
                        return;
                    }
                };
                if let Some(backup) = &report.recovered_db {
                    println!(
                        "notice: database was corrupt; backup saved to {}",
                        backup.display()
                    );
                }
                if smoke && report.restored_tabs == 0 {
                    // First smoke run on this profile: leave something to restore.
                    for url in ["https://example.com/", "https://rust-lang.org/"] {
                        if let Err(err) = handle.open_tab(url, true).await {
                            eprintln!("tower: {err}");
                        }
                    }
                }
                if wake {
                    tokio::spawn(wake_tabs(handle.clone()));
                }
                if let Some(url) = test_windows.second {
                    tokio::spawn(open_test_window(handle.clone(), false, url));
                }
                if let Some(url) = test_windows.private {
                    tokio::spawn(open_test_window(handle.clone(), true, url));
                }
                let appearance = read_appearance(&handle).await;
                let show_sponsored = read_show_sponsored(&handle).await;
                let blocking = read_blocking(&handle).await;
                let windows: Vec<(WindowId, bool)> = handle
                    .windows()
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .map(|w| (w.id, w.private))
                    .collect();
                // Answers go back to the UI thread; nothing is polled. They go to the
                // window that asked last (answers are matched by sequence number, and
                // every window's sequence numbers are its own).
                let suggest = suggest::spawn_worker(handle.clone(), |reply| {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(window) = SUGGEST_TARGET.with(Cell::get)
                            && let Some(win) = window_ui(window)
                        {
                            win.shell.suggest_reply(reply);
                        }
                    });
                });
                // History answers go to the window that asked, downloads to every window.
                let panels = panels::spawn_worker(handle.clone(), |window, reply| {
                    let _ = slint::invoke_from_event_loop(move || match window {
                        Some(window) => {
                            if let Some(win) = window_ui(window) {
                                win.shell.panels_reply(reply);
                            }
                        }
                        None => {
                            let all: Vec<Rc<WindowUi>> =
                                WINDOWS.with(|w| w.borrow().values().cloned().collect());
                            for win in all {
                                win.shell.panels_reply(reply.clone());
                            }
                        }
                    });
                });
                // The settings worker's answers go to the settings panel (when it exists), and
                // every snapshot also reaches the open windows (the Launchpad's sponsored switch).
                let settings = settings_worker::spawn_worker(handle.clone(), |reply| {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let settings_worker::Reply::Snapshot { snapshot, .. } = &reply {
                            settings_changed(snapshot);
                        }
                        if let Some(ui) = SETTINGS.with(|s| s.borrow().clone()) {
                            ui.on_reply(reply);
                        }
                    });
                });
                // The in-app update check (never in a smoke run, which stays offline).
                if !smoke {
                    tokio::spawn(update_checks(handle.clone(), update_dir));
                }
                let bridge = Bridge::spawn(handle, |event| {
                    // Hand the event to the UI thread; no polling.
                    let _ = slint::invoke_from_event_loop(move || on_event(event));
                });
                let _ = ready_tx.send(Ok((
                    bridge.sender(),
                    suggest,
                    panels,
                    settings,
                    report.restored_tabs,
                    windows,
                    (appearance, show_sponsored, blocking),
                )));
                // Serve the windows' commands until the UI sends quit on close.
                if let Err(err) = bridge.wait().await {
                    eprintln!("tower: saving session failed: {err}");
                }
            });
        })
        .map_err(|e| e.to_string())?;
    match ready_rx.recv() {
        Ok(Ok((
            sender,
            suggest,
            panels,
            settings,
            restored,
            windows,
            (appearance, show_sponsored, blocking),
        ))) => Ok(Core {
            sender,
            suggest,
            panels,
            settings,
            restored,
            windows,
            appearance,
            show_sponsored,
            blocking,
            thread,
        }),
        Ok(Err(message)) => {
            let _ = thread.join();
            Err(message)
        }
        Err(_) => Err("core thread stopped before it was ready".to_owned()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let options = match Options::parse(&args) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("tower: {message}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    // Data from before the product rename moves before the profile registry is opened.
    if options.root.is_none() && options.selection != Selection::Private {
        core_profiles::migrate_default_root();
    }
    // The guard keeps a private profile alive until the end of main.
    let (data_dir, _private_guard) = match options.data_dir() {
        Ok(found) => found,
        Err(message) => {
            eprintln!("tower: {message}");
            return ExitCode::from(2);
        }
    };
    let result = run(&options, data_dir);
    // An installed update: the engine and the core have stopped, start the new app now.
    let relaunch = RELAUNCH.lock().ok().and_then(|mut slot| slot.take());
    if let Some(bundle) = relaunch
        && let Err(err) = updater::launch_new_instance(&bundle)
    {
        eprintln!("tower: update installed, but the new app did not start: {err}");
    }
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("tower: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Test option `--show-close-button`, read once when a window is shown.
static SHOW_CLOSE_BUTTON: AtomicBool = AtomicBool::new(false);

/// Test option `--suggest-text`, read once when the first window's suggestion panel is ready.
static SUGGEST_TEXT: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Test options `--find-text` and `--zoom-percent`, read once the active page has loaded.
static FIND_TEXT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
static ZOOM_PERCENT: std::sync::OnceLock<u16> = std::sync::OnceLock::new();

/// Test options `--settings-section` and `--settings-search`, read once after the start.
static SETTINGS_SECTION: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
static SETTINGS_SEARCH: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Test option `--pin-tab`: the numbers of the tabs to pin (1 is the first).
static PIN_TABS: std::sync::OnceLock<Vec<usize>> = std::sync::OnceLock::new();

fn run(options: &Options, data_dir: PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    let smoke = options.smoke;
    let wake = options.wake_tabs;
    let test_windows = TestWindows {
        second: options.second_window.clone(),
        private: options.private_window.clone(),
    };
    SHOW_CLOSE_BUTTON.store(options.show_close_button, Ordering::Relaxed);
    if let Some(text) = &options.suggest_text {
        let _ = SUGGEST_TEXT.set(text.clone());
    }
    if let Some(text) = &options.find_text {
        let _ = FIND_TEXT.set(text.clone());
    }
    if let Some(percent) = options.zoom_percent {
        let _ = ZOOM_PERCENT.set(percent);
    }
    if let Some(section) = options.settings_section {
        let _ = SETTINGS_SECTION.set(section);
    }
    if let Some(text) = &options.settings_search {
        let _ = SETTINGS_SEARCH.set(text.clone());
    }
    if !options.pin_tabs.is_empty() {
        let _ = PIN_TABS.set(options.pin_tabs.clone());
    }
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .select()?;

    // The real engine needs the main thread and the native application, so
    // it starts after the backend is selected and before the core.
    #[cfg(feature = "cef")]
    let cef_runtime = engine_cef::CefRuntime::start(&data_dir.join("cef"), options.mock_keychain)?;
    #[cfg(feature = "cef")]
    let cef_shared = cef_runtime.shared();
    #[cfg(feature = "cef")]
    let make_engine: EngineFactory = {
        let shared = cef_shared.clone();
        Box::new(move |sink| Arc::new(engine_cef::CefEngine::new(shared, sink)))
    };
    #[cfg(not(feature = "cef"))]
    let make_engine: EngineFactory = Box::new(|sink| Arc::new(MockEngine::new(sink)));

    // CEF must shut down on every exit path once it has started.
    let result = run_with_core(
        smoke,
        wake,
        test_windows,
        data_dir,
        make_engine,
        key_store(options.mock_keychain),
        #[cfg(feature = "cef")]
        &cef_shared,
    );
    #[cfg(feature = "cef")]
    cef_runtime.shutdown();
    result
}

/// Starts the core, runs the windows, and always quits and joins the core
/// before returning, whether the windows ran or failed early.
fn run_with_core(
    smoke: bool,
    wake: bool,
    test_windows: TestWindows,
    data_dir: PathBuf,
    make_engine: EngineFactory,
    key_store: Arc<dyn app_core::KeyStore>,
    #[cfg(feature = "cef")] cef_shared: &engine_cef::CefShared,
) -> Result<(), Box<dyn std::error::Error>> {
    let core = start_core(data_dir, smoke, wake, test_windows, make_engine, key_store)?;
    #[cfg(feature = "cef")]
    let mut pump = None;
    let result = run_windows(
        &core,
        smoke,
        #[cfg(feature = "cef")]
        cef_shared,
        #[cfg(feature = "cef")]
        &mut pump,
    );
    // The UI is already dropped, so no callback can send after the quit.
    core.sender.quit();
    let _ = core.thread.join();
    #[cfg(feature = "cef")]
    if let Some(pump) = pump {
        pump.invalidate();
    }
    result
}

fn run_windows(
    core: &Core,
    smoke: bool,
    #[cfg(feature = "cef")] cef_shared: &engine_cef::CefShared,
    #[cfg(feature = "cef")] pump_out: &mut Option<Retained<objc2_foundation::NSTimer>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let env = Rc::new(Env {
        sender: core.sender.clone(),
        suggest: core.suggest.clone(),
        panels: core.panels.clone(),
        settings: core.settings.clone(),
        appearance: Cell::new(core.appearance),
        show_sponsored: Cell::new(core.show_sponsored),
        blocking: Cell::new(core.blocking),
        system: Cell::new(SystemLook::read()),
        opened: Cell::new(0),
        #[cfg(feature = "cef")]
        cef: cef_shared.clone(),
    });
    ENV.with(|e| *e.borrow_mut() = Some(env));
    let mut first_error = None;
    for (window, private) in &core.windows {
        if let Err(err) = open_window(*window, *private)
            && first_error.is_none()
        {
            first_error = Some(err);
        }
    }
    let result = match first_error {
        Some(err) => Err(err),
        None => run_loop(
            core,
            smoke,
            #[cfg(feature = "cef")]
            pump_out,
        ),
    };
    // Drop the UI first so no callback can send after the quit, then save.
    WINDOWS.with(|w| w.borrow_mut().clear());
    SETTINGS.with(|s| s.borrow_mut().take());
    ENV.with(|e| e.borrow_mut().take());
    result
}

/// What the system says that changes the look while the app runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SystemLook {
    dark: bool,
    reduce_transparency: bool,
    reduce_motion: bool,
}

impl SystemLook {
    fn read() -> Self {
        Self {
            dark: chrome_native::system_is_dark(),
            #[cfg(target_os = "macos")]
            reduce_transparency: chrome_native::reduce_transparency(),
            #[cfg(not(target_os = "macos"))]
            reduce_transparency: false,
            reduce_motion: chrome_native::reduce_motion(),
        }
    }
}

/// The palette of a window: the theme's, in violet for a private window.
fn palette_of(appearance: &Appearance, system: SystemLook, private: bool) -> theme::Palette {
    theme::window_palette(appearance, system.dark, private)
}

#[cfg(target_os = "macos")]
fn look_of(appearance: &Appearance, system: SystemLook, private: bool) -> chrome_native::Look {
    let dark = appearance.mode.is_dark(system.dark);
    chrome_native::Look {
        palette: palette_of(appearance, system, private),
        dark,
        mode: appearance.mode,
        reduce_transparency: system.reduce_transparency,
        band_motion: appearance.band_motion,
    }
}

/// Applies the theme, the system's current settings and the motion choice to
/// the Slint surface and, on macOS, to the native views of one window.
fn apply_look(win: &WindowUi, appearance: &Appearance, system: SystemLook) {
    let shell = &win.shell;
    shell.set_palette(&palette_of(appearance, system, win.private));
    shell.set_dark(appearance.mode.is_dark(system.dark));
    shell.set_reduce_motion(system.reduce_motion);
    shell.set_reduce_transparency(system.reduce_transparency);
    #[cfg(target_os = "macos")]
    if let Some(key) = win.native.get() {
        chrome_native::apply(key, &look_of(appearance, system, win.private));
    }
}

/// Gives the settings panel (when it exists) the colors of the current appearance. It never gets
/// the private palette, also in a private window.
fn apply_settings_look(env: &Env) {
    let Some(ui) = SETTINGS.with(|s| s.borrow().clone()) else {
        return;
    };
    let (appearance, system) = (env.appearance.get(), env.system.get());
    ui.set_look(
        &palette_of(&appearance, system, false),
        appearance.mode.is_dark(system.dark),
        system.reduce_motion,
        system.reduce_transparency,
    );
    #[cfg(target_os = "macos")]
    chrome_native::settings_paint(&look_of(&appearance, system, false));
}

/// The settings panel shows a new `appearance.*` choice: every open window repaints at once, each
/// with its own rules (a private window stays violet).
fn appearance_changed(appearance: Appearance) {
    let Some(env) = env() else { return };
    env.appearance.set(appearance);
    let all: Vec<Rc<WindowUi>> = WINDOWS.with(|w| w.borrow().values().cloned().collect());
    for win in all {
        apply_look(&win, &appearance, env.system.get());
    }
    apply_settings_look(&env);
}

/// The settings worker sent a fresh snapshot (after any change, from the settings panel, the
/// Launchpad's menu of any window or the first load): an `appearance.*` change repaints every window
/// (also when the settings panel is not open), and every window's Launchpad follows
/// `newtab.show_sponsored`. The dots menus' quick settings follow the theme mode and the
/// default blocking mode.
fn settings_changed(snapshot: &settings_worker::Snapshot) {
    let Some(env) = env() else { return };
    let appearance = Appearance::from_values(
        snapshot.value(app_core::THEME_KEY),
        snapshot.value(app_core::MODE_KEY),
        snapshot.value(app_core::ACCENT_KEY),
    )
    .with_band_motion(snapshot.value(app_core::BAND_MOTION_KEY));
    if appearance != env.appearance.get() {
        appearance_changed(appearance);
    }
    let sponsored =
        ui_shell::launchpad::sponsored_on(snapshot.value(app_core::NEWTAB_SPONSORED_KEY));
    env.show_sponsored.set(sponsored);
    let blocking =
        ui_shell::panels::quick_blocking_on(snapshot.value(ui_shell::panels::MENU_BLOCKING_KEY));
    env.blocking.set(blocking);
    let all: Vec<Rc<WindowUi>> = WINDOWS.with(|w| w.borrow().values().cloned().collect());
    for win in all {
        win.shell.set_show_sponsored(sponsored);
        win.shell.set_quick_settings(appearance.mode, blocking);
    }
}

/// The active tab of the first normal window that is not closing.
fn normal_tab() -> Option<u64> {
    WINDOWS.with(|w| {
        w.borrow()
            .values()
            .filter(|win| !win.private && !win.closing.get())
            .find_map(|win| win.shell.active_tab_id())
    })
}

/// Opens the settings panel (one for the app) in `window`, moving it there from another window;
/// open there already, it switches section, or closes with `toggle` (⌘,).
fn open_settings(window: WindowId, section: Option<settings_logic::Section>, toggle: bool) {
    let Some(env) = env() else { return };
    let shown = SETTINGS_IN.with(Cell::get);
    if panels::settings_step(shown.as_ref(), &window, toggle) == panels::SettingsStep::Close {
        close_settings(true);
        return;
    }
    let existing = SETTINGS.with(|s| s.borrow().clone());
    let created = existing.is_none();
    let ui = match existing {
        Some(ui) => ui,
        None => {
            let settings = env.settings.clone();
            let hooks = settings_ui::Hooks {
                close: Box::new(|| {
                    // Never moves windows inside the component's own callback.
                    let _ = slint::invoke_from_event_loop(|| close_settings(true));
                }),
                ask: Box::new(move |request| settings.send(request)),
                normal_tab: Box::new(normal_tab),
                appearance_changed: Box::new(appearance_changed),
                pick_folder: chrome_native::pick_folder,
                pick_csv: chrome_native::pick_csv_file,
                bundle_path: chrome_native::bundle_path,
                current_default: chrome_native::current_default_browser,
                make_default: |done| chrome_native::set_default_browser(done),
                default_done: |result| {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = SETTINGS.with(|s| s.borrow().clone()) {
                            ui.default_finished(&result);
                        }
                    });
                },
            };
            let ui = match SettingsUi::new(hooks, env.appearance.get()) {
                Ok(ui) => ui,
                Err(err) => {
                    eprintln!("tower: opening the settings panel failed: {err}");
                    return;
                }
            };
            SETTINGS.with(|s| *s.borrow_mut() = Some(ui.clone()));
            apply_settings_look(&env);
            ui
        }
    };
    SETTINGS_IN.with(|s| s.set(Some(window)));
    if created {
        // Its own window must not flash before it becomes the panel.
        #[cfg(target_os = "macos")]
        ui.slint_window()
            .set_position(slint::PhysicalPosition::new(-30_000, -30_000));
    }
    if let Err(err) = ui.open(section) {
        eprintln!("tower: showing the settings panel failed: {err}");
        SETTINGS_IN.with(|s| s.set(None));
        return;
    }
    #[cfg(target_os = "macos")]
    if SETTINGS_HOSTED.with(Cell::get) {
        dock_settings(window);
    } else if created {
        start_settings_host(&ui);
    }
}

/// TEST option `--settings-search`: clicks the panel's search field and types `text`, as events of
/// its own Slint window (nothing is sent through the system).
fn type_settings_search(window: &slint::Window, text: &str) {
    use slint::platform::{PointerEventButton, WindowEvent};
    // Inside the search field: below the 48 px header; right of the sidebar in a wide window.
    let wide = window.size().to_logical(window.scale_factor()).width >= 640.0;
    let position = slint::LogicalPosition::new(if wide { 270.0 } else { 100.0 }, 63.0);
    let button = PointerEventButton::Left;
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
    for c in text.chars() {
        let text = slint::SharedString::from(c.to_string());
        window.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        window.dispatch_event(WindowEvent::KeyReleased { text });
    }
}

/// Closes the settings panel; `animate` false when its window is going.
fn close_settings(animate: bool) {
    SETTINGS_IN.with(|s| s.set(None));
    #[cfg(target_os = "macos")]
    chrome_native::settings_detach(animate);
    // Without the native host the settings are a plain window.
    #[cfg(not(target_os = "macos"))]
    if let Some(ui) = SETTINGS.with(|s| s.borrow().clone()) {
        let _ = (ui.hide(), animate);
    }
}

/// Puts the hosted settings panel into `window`.
#[cfg(target_os = "macos")]
fn dock_settings(window: WindowId) {
    let key = window_ui(window).and_then(|w| w.native.get());
    if !key.is_some_and(chrome_native::settings_attach) {
        println!("settings panel: not attached");
        SETTINGS_IN.with(|s| s.set(None));
    }
}

/// Waits for the settings component's native handle, makes its window the panel host (see
/// `chrome_native::settings_install`) and docks it where it was asked for, if still wanted. On
/// failure the component is dropped, so the next open starts again.
#[cfg(target_os = "macos")]
fn start_settings_host(ui: &Rc<SettingsUi>) {
    fn give_up(ui: &SettingsUi) {
        println!("settings panel: not installed");
        let _ = ui.hide();
        SETTINGS_IN.with(|s| s.set(None));
        SETTINGS.with(|s| s.borrow_mut().take());
    }
    let timer = Rc::new(Timer::default());
    let timer_in = timer.clone();
    let tries = Cell::new(0u32);
    let ui = ui.clone();
    timer.start(TimerMode::Repeated, Duration::from_millis(20), move || {
        let handle = ui.slint_window().window_handle();
        let Ok(wh) = handle.window_handle() else {
            tries.set(tries.get() + 1);
            if tries.get() >= 150 {
                timer_in.stop();
                give_up(&ui);
            }
            return;
        };
        timer_in.stop();
        let (RawWindowHandle::AppKit(h), Some(env)) = (wh.as_raw(), env()) else {
            return;
        };
        // SAFETY: `h.ns_view` is the live content view of the settings window; this timer runs
        // on the main thread.
        let content = unsafe { h.ns_view.cast::<objc2_app_kit::NSView>().as_ref() };
        let look = look_of(&env.appearance.get(), env.system.get(), false);
        if !chrome_native::settings_install(content, &look) {
            give_up(&ui);
            return;
        }
        SETTINGS_HOSTED.with(|h| h.set(true));
        if let Some(window) = SETTINGS_IN.with(Cell::get) {
            dock_settings(window);
        }
    });
    // The timer's closure keeps itself alive until it stops.
}

/// Two-finger swipe between pages in one window (see `ui_shell::swipe`).
#[cfg(target_os = "macos")]
fn start_swipe(window: WindowId, key: chrome_native::WindowKey) {
    use ui_shell::swipe::Dir;

    let events = chrome_native::SwipeEvents {
        history: Box::new(move || {
            window_ui(window).map_or((false, false), |win| win.shell.history_flags())
        }),
        go: Box::new(move |dir| {
            if let Some(win) = window_ui(window) {
                win.shell.go_history(dir == Dir::Back);
            }
        }),
        pinch: Box::new(move |pinch| {
            if let Some(win) = window_ui(window) {
                win.shell.page_pinch(pinch);
            }
        }),
        zoomed: Box::new(move || window_ui(window).is_some_and(|win| win.shell.page_zoomed())),
    };
    chrome_native::swipe_install(key, events);
}

/// Shows the suggestion panel's window and, once it has a native handle, makes
/// it the overlay host (see `chrome_native::panel_install`). Nothing is visible
/// until the panel has rows.
#[cfg(target_os = "macos")]
fn start_panel_host(
    window: WindowId,
    shell: &Rc<Shell>,
    key: chrome_native::WindowKey,
    look: chrome_native::Look,
    demo: bool,
) {
    if let Err(err) = shell.panel_window.show() {
        println!("panel: cannot show window: {err}");
        return;
    }
    let timer = Rc::new(Timer::default());
    let timer_in = timer.clone();
    let tries = Cell::new(0u32);
    let shell = shell.clone();
    let look = RefCell::new(Some(look));
    timer.start(TimerMode::Repeated, Duration::from_millis(100), move || {
        let handle = shell.panel_window.window().window_handle();
        let Ok(wh) = handle.window_handle() else {
            tries.set(tries.get() + 1);
            if tries.get() >= 30 {
                println!("panel: native handle unavailable");
                timer_in.stop();
            }
            return;
        };
        timer_in.stop();
        let (RawWindowHandle::AppKit(h), Some(look)) = (wh.as_raw(), look.borrow_mut().take())
        else {
            return;
        };
        // SAFETY: `h.ns_view` is the live content view of the panel window;
        // this timer runs on the main thread.
        let content = unsafe { h.ns_view.cast::<objc2_app_kit::NSView>().as_ref() };
        let events = chrome_native::PanelEvents {
            click: Box::new(move |row| {
                if let Some(win) = window_ui(window) {
                    win.shell.panel_click(row);
                }
            }),
            hover: Box::new(move |row| {
                if let Some(win) = window_ui(window) {
                    win.shell.panel_hover(row);
                }
            }),
            outside: Box::new(move || {
                if let Some(win) = window_ui(window) {
                    win.shell.panel_dismiss();
                }
            }),
        };
        if !chrome_native::panel_install(key, content, &look, events) {
            println!("panel: not installed");
            return;
        }
        shell.set_panel_host(move |rows| chrome_native::panel_set(key, rows));
        shell.set_panel_fader(move |fade| chrome_native::panel_fade(key, fade));
        if demo && let Some(text) = SUGGEST_TEXT.get() {
            // TEST option: open the field with this text a while later, when
            // the page and the tabs have loaded.
            let demo = Timer::default();
            let shell = shell.clone();
            demo.start(TimerMode::SingleShot, Duration::from_secs(4), move || {
                shell.open_with_text(text);
            });
            std::mem::forget(demo);
        }
    });
    // The timer's closure keeps itself alive until it stops.
}

/// Shows the history / downloads panel's window and, once it has a native
/// handle, makes it the interactive overlay host (see `chrome_native::pop_install`).
/// Nothing is visible until a panel opens.
#[cfg(target_os = "macos")]
fn start_pop_host(shell: &Rc<Shell>, key: chrome_native::WindowKey, look: chrome_native::Look) {
    if let Err(err) = shell.pop_window.show() {
        println!("pop panel: cannot show window: {err}");
        return;
    }
    let timer = Rc::new(Timer::default());
    let timer_in = timer.clone();
    let tries = Cell::new(0u32);
    let shell = shell.clone();
    let look = RefCell::new(Some(look));
    timer.start(TimerMode::Repeated, Duration::from_millis(100), move || {
        let handle = shell.pop_window.window().window_handle();
        let Ok(wh) = handle.window_handle() else {
            tries.set(tries.get() + 1);
            if tries.get() >= 30 {
                println!("pop panel: native handle unavailable");
                timer_in.stop();
            }
            return;
        };
        timer_in.stop();
        let (RawWindowHandle::AppKit(h), Some(look)) = (wh.as_raw(), look.borrow_mut().take())
        else {
            return;
        };
        // SAFETY: `h.ns_view` is the live content view of the panel window;
        // this timer runs on the main thread.
        let content = unsafe { h.ns_view.cast::<objc2_app_kit::NSView>().as_ref() };
        let weak = Rc::downgrade(&shell);
        let events = chrome_native::PopEvents {
            outside: Box::new(move || {
                if let Some(shell) = weak.upgrade() {
                    shell.pop_outside();
                }
            }),
        };
        if !chrome_native::pop_install(key, content, &look, events) {
            println!("pop panel: not installed");
            return;
        }
        shell.set_pop_pointer(move || chrome_native::pop_pointer(key));
        shell.set_pop_host(move |state, keyboard| chrome_native::pop_set(key, state, keyboard));
        shell.set_pop_fader(move |fade| chrome_native::pop_fade(key, fade));
    });
    // The timer's closure keeps itself alive until it stops.
}

/// The number of windows the user has not asked to close.
fn open_count() -> usize {
    WINDOWS.with(|w| w.borrow().values().filter(|u| !u.closing.get()).count())
}

/// The user closes `window` (⌘⇧W, or the red button with `hide` false because
/// the window is already going). The last open window ends the app like
/// before: the event loop stops and the session stays as it was saved. Any
/// other window is closed in the core, which drops its tabs, and its UI goes.
fn close_window_ui(window: WindowId, hide: bool) {
    let Some(win) = window_ui(window) else {
        return;
    };
    if win.closing.replace(true) {
        return;
    }
    // The suggestion panel's window must go too, or the loop would not end.
    let _ = win.shell.panel_window.hide();
    let _ = win.shell.pop_window.hide();
    if SETTINGS_IN.with(Cell::get) == Some(window) {
        close_settings(false);
    }
    if open_count() == 0 {
        if let Some(ui) = SETTINGS.with(|s| s.borrow().clone()) {
            let _ = ui.hide();
        }
        if hide {
            let _ = win.shell.window.hide();
        }
        let _ = slint::quit_event_loop();
        return;
    }
    if let Some(env) = env() {
        env.sender.send_to(window, Command::CloseWindow);
    }
    if hide {
        let _ = win.shell.window.hide();
    }
    drop(win);
    // The component is dropped later, never inside one of its own callbacks.
    let _ = slint::invoke_from_event_loop(move || remove_window(window));
}

/// Forgets a window's UI (after it was hidden).
fn remove_window(window: WindowId) {
    let gone = WINDOWS.with(|w| w.borrow_mut().remove(&window));
    if let Some(win) = gone {
        let _ = win.shell.panel_window.hide();
        let _ = win.shell.pop_window.hide();
        let _ = win.shell.window.hide();
        #[cfg(target_os = "macos")]
        if let Some(key) = win.native.take() {
            chrome_native::swipe_remove(key);
        }
    }
}

/// An event from the bridge (UI thread).
fn on_event(event: Event) {
    match event {
        Event::WindowOpened { window, private } => {
            if let Err(err) = open_window(window, private) {
                eprintln!("tower: opening a window failed: {err}");
            }
        }
        Event::Updates { window, updates } => {
            if let Some(win) = window_ui(window) {
                for update in updates {
                    win.shell.apply(update);
                }
            }
        }
        Event::WindowClosed(window) => remove_window(window),
    }
}

/// Creates and shows the window `window` (does nothing when it is open
/// already). The native views and the engine's page area follow once the
/// window has a native handle (a short timer).
fn open_window(window: WindowId, private: bool) -> Result<(), Box<dyn std::error::Error>> {
    if window_ui(window).is_some() {
        return Ok(());
    }
    // Every window stands alone: no merging into one native tabbed window.
    chrome_native::disable_window_tabbing();
    let Some(env) = env() else {
        return Ok(());
    };
    let index = env.opened.get();
    env.opened.set(index + 1);
    let (sender, suggest, panels) = (env.sender.clone(), env.suggest.clone(), env.panels.clone());
    let shell = Rc::new(Shell::new(
        (index + 1) << 32,
        move |cmd| match cmd {
            Command::CloseWindow => close_window_ui(window, true),
            Command::ShowSettings(section) => open_settings(window, section, false),
            Command::ToggleSettings => open_settings(window, None, true),
            Command::Quit => quit_app(),
            other => sender.send_to(window, other),
        },
        move |request| {
            SUGGEST_TARGET.with(|t| t.set(Some(window)));
            suggest.send(request);
        },
        move |request| panels.send(window, request),
    )?);
    shell.set_utc_offset_source(chrome_native::utc_offset_ms);
    shell.set_update_restart(restart_update);
    if let Some(version) = updater::pending_version() {
        shell.update_ready(&version.to_string());
    }
    shell.set_file_picker(chrome_native::pick_csv_file);
    // The Launchpad's sponsored switch: settings go to the settings worker (also private and
    // protected windows: they are app settings, not browsing data).
    let settings = env.settings.clone();
    shell.set_settings_writer(move |key, value| {
        settings.send(settings_worker::Request::Set {
            key: key.to_owned(),
            value: value.to_owned(),
        });
    });
    shell.set_show_sponsored(env.show_sponsored.get());
    shell.set_quick_settings(env.appearance.get().mode, env.blocking.get());
    let win = Rc::new(WindowUi {
        shell: shell.clone(),
        private,
        closing: Cell::new(false),
        #[cfg(target_os = "macos")]
        native: Cell::new(None),
    });
    WINDOWS.with(|w| w.borrow_mut().insert(window, win.clone()));

    // Colors first, so the first frame already has the chosen theme. On macOS
    // the window is transparent and native views draw the band and the glass.
    shell.set_native_chrome(cfg!(target_os = "macos"));
    shell.set_close_always_visible(SHOW_CLOSE_BUTTON.load(Ordering::Relaxed));
    shell.set_private(private);
    apply_look(&win, &env.appearance.get(), env.system.get());
    shell.window.show()?;
    if index > 0 {
        cascade(&shell, index);
    }
    // The red button closes this window; the last one ends the event loop.
    shell.window.window().on_close_requested(move || {
        close_window_ui(window, false);
        slint::CloseRequestResponse::HideWindow
    });
    attach_native(&env, &win, window, index == 0);
    Ok(())
}

/// Moves a later window a little down and right of the first one, so it does
/// not cover it exactly.
fn cascade(shell: &Shell, index: u64) {
    let Some(first) = primary() else { return };
    let from = first.shell.window.window().position();
    let scale = shell.window.window().scale_factor();
    #[allow(clippy::cast_possible_truncation)]
    let step = (28.0 * f64::from(scale)) as i32;
    let n = i32::try_from(index.min(8)).unwrap_or(1);
    shell
        .window
        .window()
        .set_position(slint::PhysicalPosition::new(
            from.x + step * n,
            from.y + step * n,
        ));
}

/// The native handle exists only after the event loop has run once, so attach
/// the page view from a short timer; it stops itself.
fn attach_native(env: &Rc<Env>, win: &Rc<WindowUi>, window: WindowId, first: bool) {
    let attach = Rc::new(Timer::default());
    let attach_in = attach.clone();
    let tries = Cell::new(0u32);
    let ui_weak = win.shell.window.as_weak();
    let (env, win) = (env.clone(), win.clone());
    attach.start(TimerMode::Repeated, Duration::from_millis(250), move || {
        let Some(ui) = ui_weak.upgrade() else {
            attach_in.stop();
            return;
        };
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
            attach_macos(&env, &win, window, first, &ui, h.ns_view);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (&env, &win, window, first, wh);
    });
}

/// The macOS part of [`attach_native`]: the page view, the native chrome and
/// the engine's page area of one window.
#[cfg(target_os = "macos")]
fn attach_macos(
    env: &Rc<Env>,
    win: &Rc<WindowUi>,
    window: WindowId,
    first: bool,
    ui: &ui_shell::ui::ShellWindow,
    ns_view: std::ptr::NonNull<std::ffi::c_void>,
) {
    // SAFETY: handle came from the live Slint window; timer runs on the main thread.
    match unsafe { chrome_native::add_page_view(ns_view, CHROME_HEIGHT) } {
        Some((c, width, height)) => {
            println!("page view: added");
            // SAFETY: `ns_view` is the live content view of the Slint
            // window; this timer runs on the main thread.
            let content = unsafe { ns_view.cast::<objc2_app_kit::NSView>().as_ref() };
            let look = look_of(&env.appearance.get(), env.system.get(), win.private);
            let installed = chrome_native::install(
                content,
                &look,
                f64::from(ui.get_island_x()),
                f64::from(ui.get_island_w()),
                win.private,
            );
            if let Some(key) = installed {
                win.native.set(Some(key));
                start_swipe(window, key);
                start_panel_host(
                    window,
                    &win.shell,
                    key,
                    look_of(&env.appearance.get(), env.system.get(), win.private),
                    first,
                );
                start_pop_host(
                    &win.shell,
                    key,
                    look_of(&env.appearance.get(), env.system.get(), win.private),
                );
                // The navigation pill sits right of the real window buttons
                // (and of the "Private" marker in a private window).
                #[allow(clippy::cast_possible_truncation)]
                if let Some(x) = chrome_native::nav_pill_x(key) {
                    ui.set_nav_x(x as f32);
                }
                // The glass follows the island while it grows and moves.
                let weak = ui.as_weak();
                ui.on_layout_changed(move || {
                    if let Some(ui) = weak.upgrade() {
                        chrome_native::set_island(
                            key,
                            f64::from(ui.get_island_x()),
                            f64::from(ui.get_island_w()),
                            f64::from(ui.get_pinned_x()),
                            f64::from(ui.get_pinned_w()),
                        );
                    }
                });
                ui.on_drag_window(chrome_native::begin_window_drag);
                ui.on_fit_window(move || chrome_native::zoom_window(key));
                wire_fullscreen(&win.shell, key);
                // A blank active tab shows no page, so the native page view hides.
                win.shell
                    .set_blank_host(move |shown| chrome_native::set_page_blank(key, shown));
            } else {
                // No native band: Slint paints solid pills itself.
                ui.global::<ui_shell::ui::Theme>().set_native(false);
            }
            #[cfg(feature = "cef")]
            // SAFETY: the view is retained by its parent (the window's
            // content view) and `c` is forgotten below, so it lives for
            // the process lifetime, beyond CEF shutdown; this timer runs
            // on the main thread.
            unsafe {
                env.cef.set_page_parent(
                    window,
                    engine_cef::PageParent {
                        view: Retained::as_ptr(&c) as usize,
                        width,
                        height,
                    },
                );
            }
            #[cfg(not(feature = "cef"))]
            let _ = (width, height, window);
            // The parent view retains it; keep our reference for the process lifetime.
            std::mem::forget(c);
        }
        None => println!("page view: not on main thread"),
    }
}

/// Full screen of a page (a video's full-screen button) in one window: the
/// page view fills the whole window, the top bar and an open panel go away,
/// and the window enters macOS full screen unless it is in it already (see
/// `ui_shell::fullscreen`). The reverse goes the same way; if the user leaves
/// macOS full screen first, the page is told to leave full screen too.
#[cfg(target_os = "macos")]
fn wire_fullscreen(shell: &Rc<Shell>, key: chrome_native::WindowKey) {
    use ui_shell::fullscreen::{Fullscreen, WindowStep};

    let state = Rc::new(Cell::new(Fullscreen::default()));
    let weak = Rc::downgrade(shell);
    let host_state = state.clone();
    shell.set_fullscreen_host(move |on| {
        let mut s = host_state.get();
        let step = s.page_changed(on, chrome_native::window_is_fullscreen(key));
        host_state.set(s);
        chrome_native::set_page_fullscreen(key, on);
        if on && let Some(shell) = weak.upgrade() {
            // An open address field and its suggestion panel close.
            shell.panel_dismiss();
        }
        if step != WindowStep::Keep {
            chrome_native::toggle_window_fullscreen(key);
        }
    });
    let weak = Rc::downgrade(shell);
    chrome_native::on_window_exit_fullscreen(
        key,
        Box::new(move || {
            let mut s = state.get();
            let tell = s.window_left();
            state.set(s);
            if tell && let Some(shell) = weak.upgrade() {
                shell.request_exit_fullscreen();
            }
        }),
    );
}

/// "Quit Tower Browser" in the dots menu: ends the app the way closing the last window does. Every window
/// is marked as closing and hidden (with its panels, the settings panel included), then the event loop
/// stops; `run_with_core` then quits and joins the core, which saves the session, exactly as after
/// the last window's red button. No `CloseWindow` goes to the core, so no window leaves the saved
/// session (what is saved is what the user had open). Nothing heavy runs here.
fn quit_app() {
    let all: Vec<Rc<WindowUi>> = WINDOWS.with(|w| w.borrow().values().cloned().collect());
    for win in all {
        win.closing.set(true);
        let _ = win.shell.panel_window.hide();
        let _ = win.shell.pop_window.hide();
        let _ = win.shell.window.hide();
    }
    if let Some(ui) = SETTINGS.with(|s| s.borrow().clone()) {
        let _ = ui.hide();
    }
    let _ = slint::quit_event_loop();
}

/// Runs the event loop, with the timers that belong to the app and not to one
/// window: the look watcher, CEF's pump, the test options and `--smoke`.
fn run_loop(
    core: &Core,
    smoke: bool,
    #[cfg(feature = "cef")] pump_out: &mut Option<Retained<objc2_foundation::NSTimer>>,
) -> Result<(), Box<dyn std::error::Error>> {
    // Closing the last window ends the event loop; the session is saved below.
    // (Every tab change is also saved as it happens, so Cmd+Q is safe too.)

    // The system's light/dark, Reduce Transparency and Reduce Motion are checked
    // once a second (cheap getters), so a change while running is followed.
    let watch = Timer::default();
    watch.start(TimerMode::Repeated, Duration::from_secs(1), move || {
        let Some(env) = env() else { return };
        let now = SystemLook::read();
        if now != env.system.get() {
            env.system.set(now);
            let all: Vec<Rc<WindowUi>> = WINDOWS.with(|w| w.borrow().values().cloned().collect());
            for win in all {
                apply_look(&win, &env.appearance.get(), now);
            }
            apply_settings_look(&env);
        }
    });

    // CEF does its work on this thread: CEF schedules its own work; this timer is the
    // fallback (CEF's maximum delay, 1/30 s) and runs queued engine commands.
    #[cfg(feature = "cef")]
    if let Some(env) = env() {
        let shared = env.cef.clone();
        *pump_out = Some(native_timer::start(0.033, move || shared.pump()));
    }

    // TEST options `--zoom-percent` and `--find-text`: when the active page of the first window has
    // finished loading (it must have been seen loading first; after 15 s anyway), zoom it, then open
    // the find bar on it, one second later so the page has settled.
    let page_options = Timer::default();
    if FIND_TEXT.get().is_some() || ZOOM_PERCENT.get().is_some() {
        let shell = primary().map(|w| w.shell.clone());
        let (seen_loading, ticks, settled) = (Cell::new(false), Cell::new(0u32), Cell::new(0u32));
        page_options.start(TimerMode::Repeated, Duration::from_millis(250), move || {
            let Some(shell) = &shell else { return };
            ticks.set(ticks.get() + 1);
            if !shell.active_page_loaded() {
                seen_loading.set(true);
                settled.set(0);
                return;
            }
            // A tab that never showed a load is waited for up to 15 s.
            if !seen_loading.get() && ticks.get() < 60 {
                return;
            }
            settled.set(settled.get().saturating_add(1));
            match settled.get() {
                1 => {
                    if let Some(percent) = ZOOM_PERCENT.get() {
                        shell.zoom_to(*percent);
                    }
                }
                5 => {
                    if let Some(text) = FIND_TEXT.get() {
                        shell.open_find_with_text(text);
                    }
                }
                _ => {}
            }
        });
    }

    // TEST options `--settings-section` and `--settings-search`: open the settings panel of the
    // first window the way ⌘, does, then type the text into its search field.
    let settings_timer = Timer::default();
    let search_timer = Rc::new(Timer::default());
    if SETTINGS_SECTION.get().is_some() || SETTINGS_SEARCH.get().is_some() {
        let search_timer = search_timer.clone();
        settings_timer.start(TimerMode::SingleShot, Duration::from_secs(3), move || {
            let Some(window) = WINDOWS.with(|w| w.borrow().keys().next().copied()) else {
                return;
            };
            let section = SETTINGS_SECTION
                .get()
                .map(|n| settings_logic::Section::from_index(i32::from(*n)));
            open_settings(window, section, false);
            if let Some(text) = SETTINGS_SEARCH.get() {
                search_timer.start(TimerMode::SingleShot, Duration::from_secs(1), move || {
                    if let Some(ui) = SETTINGS.with(|s| s.borrow().clone()) {
                        type_settings_search(ui.slint_window(), text);
                    }
                });
            }
        });
    }

    // TEST option `--pin-tab`: pins those tabs (of the first window) once the tabs are in the window.
    let pin_timer = Timer::default();
    if let Some(numbers) = PIN_TABS.get() {
        let shell = primary().map(|w| w.shell.clone());
        let numbers = numbers.clone();
        pin_timer.start(TimerMode::SingleShot, Duration::from_secs(2), move || {
            if let Some(shell) = &shell {
                for n in &numbers {
                    shell.pin_tab_number(*n);
                }
            }
        });
    }

    let quit = Timer::default();
    if smoke {
        let shell = primary().map(|w| w.shell.clone());
        let restored = core.restored;
        quit.start(TimerMode::SingleShot, Duration::from_secs(3), move || {
            let tabs = shell.as_ref().map(|s| s.tabs()).unwrap_or_default();
            println!(
                "smoke: window up, {} tabs (restored from saved session: {restored})",
                tabs.len()
            );
            for t in &tabs {
                println!("smoke: tab {:?} url {:?}", t.title, t.url);
            }
            let _ = slint::quit_event_loop();
        });
    }

    // The main menu goes in from inside the running loop: winit installs its own default menu
    // when the app has launched and would replace one set earlier.
    #[cfg(target_os = "macos")]
    let menu_timer = Timer::default();
    #[cfg(target_os = "macos")]
    menu_timer.start(TimerMode::SingleShot, Duration::from_millis(0), || {
        let menus = menu_mac::install(quit_app, settings_logic::APP_NAME);
        eprintln!("menu: main menu installed ({menus} menus)");
    });

    slint::run_event_loop()?;

    Ok(())
}
