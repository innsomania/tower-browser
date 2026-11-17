//! The browser window on app-core. By default the mock engine (no real pages);
//! built with `--features cef` it uses the real CEF engine and shows pages in
//! the window's page area (`scripts/run-cef.sh`). Profile flags as in `oxira-cli`: `--profile-name`,
//! `--private`, `--profiles-root`. `--wake-tabs` (test option) activates every
//! restored tab once, about 1 s apart, then the tab that was active. `--mock-keychain` (test
//! option, CEF build) gives the engine Chromium's mock keychain: no real keychain access and no
//! password dialog, but cookies and passwords of that run are not protected by it. `--show-close-button`
//! (test option) keeps the island's close button (✕) visible, for screenshots. `--suggest-text <text>`
//! (test option) opens the address field about 5 s after start as if the text had been typed, so the
//! suggestion panel shows without keyboard input. `--find-text <text>` (test option) opens the find
//! bar on the active tab with that text once its page has loaded, and `--zoom-percent <n>` (test
//! option) zooms the active tab's site to n percent then, so screenshots show both without input.
//! `--pin-tab <n>` (test option, may be repeated) pins the n-th tab 2 s after start. `--smoke` runs for 3 s, prints what
//! happened, then exits; on a profile with no saved tabs it first opens two.
//!
//! The window is the top bar of `design/tokens.md`: a band above the page with
//! the island (one tile per tab, the active title next to its tile), pills and
//! the real window buttons. On macOS the band background and the glass are
//! native views under the transparent Slint surface (`chrome_native.rs`); the
//! colors come from the `appearance.*` settings (`theme.rs`), read at start,
//! and follow the system light/dark setting and "Reduce Transparency" /
//! "Reduce Motion" while running. Shortcuts: Cmd+T new tab, Cmd+W close,
//! Cmd+L / Cmd+K address field, Cmd+[ back, Cmd+] forward, Cmd+R reload, Cmd+F find in page (the
//! find bar replaces the island; Enter / Cmd+G next, Shift+Enter / Shift+Cmd+G previous, Esc or ✕
//! closes), Cmd+= / Cmd++ zoom in, Cmd+- zoom out, Cmd+0 reset, Cmd+P print (system print dialog), Cmd+Shift+T reopen the last closed tab (zoom is per site; a badge in the
//! right pill shows a level other than 100 % and a click on it resets).
//!
//! Tiles: a drag moves a tile (and its tabs) along the island, a right-click opens the tab menu in
//! the island's place (Pin / Unpin, Mute / Unmute, Close; Esc or ✕ cancels). Pinned tabs leave the
//! island and show as one favicon each in a pill right of the navigation pill (click activates,
//! right-click opens the same menu; at most five, more stay in the island). A muted tab shows a
//! speaker-off badge on its tile or pill icon; a click unmutes.
//!
//! While the address field is open and has text, a panel with suggestions (open tabs, history, the search
//! engine's suggestions) shows above the page, in its own transparent window
//! (`chrome_native::panel_install`; the window is hidden and detached, and attached to the main window only while rows show); ↑/↓ select, Enter or a click opens, Esc closes. The searches run on
//! the core thread (`suggest::spawn_worker`), never on the UI thread.

use std::cell::RefCell;
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use app_core::{Browser, BrowserConfig, BrowserHandle, Lifecycle};
use engine_api::{BrowserEngine, EventSink};
#[cfg(not(feature = "cef"))]
use engine_mock::MockEngine;

#[cfg(all(feature = "cef", target_os = "macos"))]
use objc2::rc::Retained;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{ComponentHandle, Timer, TimerMode};
use ui_shell::CHROME_HEIGHT;
use ui_shell::bridge::{Bridge, CommandSender};
use ui_shell::launch::{Options, USAGE};
use ui_shell::suggest::{self, RequestSender};
use ui_shell::theme::{self, Appearance};
use ui_shell::ui::Shell;

mod chrome_native;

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

thread_local! {
    /// The shell, reachable from callbacks queued on the UI thread.
    static SHELL: RefCell<Option<Rc<Shell>>> = const { RefCell::new(None) };
}

/// Runs `f` on the shell, if it exists (UI thread only).
fn with_shell(f: impl FnOnce(&Shell)) {
    SHELL.with(|cell| {
        if let Some(shell) = cell.borrow().as_ref() {
            f(shell);
        }
    });
}

/// Opens app-core with the mock engine on its own thread (a small
/// single-thread tokio runtime) and returns once it is ready.
struct Core {
    sender: CommandSender,
    /// Asks the suggestion worker (same runtime) for answers.
    suggest: RequestSender,
    restored: usize,
    /// The `appearance.*` settings as stored when the core started.
    appearance: Appearance,
    thread: std::thread::JoinHandle<()>,
}

/// Reads the three `appearance.*` settings (an unreadable one means its default).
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

fn start_core(
    data_dir: PathBuf,
    smoke: bool,
    wake: bool,
    make_engine: EngineFactory,
) -> Result<Core, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let thread = std::thread::Builder::new()
        .name("oxira-core".into())
        .spawn(move || {
            runtime.block_on(async move {
                let mut config = BrowserConfig::new(data_dir);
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
                            eprintln!("oxira: {err}");
                        }
                    }
                }
                if wake {
                    tokio::spawn(wake_tabs(handle.clone()));
                }
                let appearance = read_appearance(&handle).await;
                // Answers go back to the UI thread; nothing is polled.
                let suggest = suggest::spawn_worker(handle.clone(), |reply| {
                    let _ = slint::invoke_from_event_loop(move || {
                        with_shell(|shell| shell.suggest_reply(reply));
                    });
                });
                let bridge = Bridge::spawn(handle, |updates| {
                    // Hand the batch to the UI thread; no polling.
                    let _ = slint::invoke_from_event_loop(move || {
                        SHELL.with(|cell| {
                            if let Some(shell) = cell.borrow().as_ref() {
                                for update in updates {
                                    shell.apply(update);
                                }
                            }
                        });
                    });
                });
                let _ = ready_tx.send(Ok((
                    bridge.sender(),
                    suggest,
                    report.restored_tabs,
                    appearance,
                )));
                // Serve the window's commands until it sends quit on close.
                if let Err(err) = bridge.wait().await {
                    eprintln!("oxira: saving session failed: {err}");
                }
            });
        })
        .map_err(|e| e.to_string())?;
    match ready_rx.recv() {
        Ok(Ok((sender, suggest, restored, appearance))) => Ok(Core {
            sender,
            suggest,
            restored,
            appearance,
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
            eprintln!("oxira: {message}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    // The guard keeps a private profile alive until the end of main.
    let (data_dir, _private_guard) = match options.data_dir() {
        Ok(found) => found,
        Err(message) => {
            eprintln!("oxira: {message}");
            return ExitCode::from(2);
        }
    };
    match run(&options, data_dir) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("oxira: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Test option `--show-close-button`, read once when the window is shown.
static SHOW_CLOSE_BUTTON: AtomicBool = AtomicBool::new(false);

/// Test option `--suggest-text`, read once when the suggestion panel is ready.
static SUGGEST_TEXT: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Test options `--find-text` and `--zoom-percent`, read once the active page has loaded.
static FIND_TEXT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
static ZOOM_PERCENT: std::sync::OnceLock<u16> = std::sync::OnceLock::new();

/// Test option `--pin-tab`: the numbers of the tabs to pin (1 is the first).
static PIN_TABS: std::sync::OnceLock<Vec<usize>> = std::sync::OnceLock::new();

fn run(options: &Options, data_dir: PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    let smoke = options.smoke;
    let wake = options.wake_tabs;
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
        data_dir,
        make_engine,
        #[cfg(feature = "cef")]
        &cef_shared,
    );
    #[cfg(feature = "cef")]
    cef_runtime.shutdown();
    result
}

/// Starts the core, runs the window, and always quits and joins the core
/// before returning, whether the window ran or failed early.
fn run_with_core(
    smoke: bool,
    wake: bool,
    data_dir: PathBuf,
    make_engine: EngineFactory,
    #[cfg(feature = "cef")] cef_shared: &engine_cef::CefShared,
) -> Result<(), Box<dyn std::error::Error>> {
    let core = start_core(data_dir, smoke, wake, make_engine)?;
    #[cfg(feature = "cef")]
    let mut pump = None;
    let result = run_window(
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

fn run_window(
    core: &Core,
    smoke: bool,
    #[cfg(feature = "cef")] cef_shared: &engine_cef::CefShared,
    #[cfg(feature = "cef")] pump_out: &mut Option<Retained<objc2_foundation::NSTimer>>,
) -> Result<(), Box<dyn std::error::Error>> {
    let sender = core.sender.clone();
    let suggest = core.suggest.clone();
    let shell = Rc::new(Shell::new(
        move |cmd| sender.send(cmd),
        move |request| suggest.send(request),
    )?);
    SHELL.with(|cell| *cell.borrow_mut() = Some(shell.clone()));
    let result = show_and_run(
        core,
        smoke,
        &shell,
        #[cfg(feature = "cef")]
        cef_shared,
        #[cfg(feature = "cef")]
        pump_out,
    );
    // Drop the UI first so no callback can send after the quit, then save.
    SHELL.with(|cell| cell.borrow_mut().take());
    drop(shell);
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

#[cfg(target_os = "macos")]
fn look_of(appearance: &Appearance, system: SystemLook) -> chrome_native::Look {
    let dark = appearance.mode.is_dark(system.dark);
    chrome_native::Look {
        palette: theme::palette(appearance.theme, dark, appearance.accent),
        dark,
        mode: appearance.mode,
        reduce_transparency: system.reduce_transparency,
    }
}

/// Applies the theme, the system's current settings and the motion choice to
/// the Slint surface and, on macOS, to the native views.
fn apply_look(shell: &Shell, appearance: &Appearance, system: SystemLook) {
    let dark = appearance.mode.is_dark(system.dark);
    shell.set_palette(&theme::palette(appearance.theme, dark, appearance.accent));
    shell.set_reduce_motion(system.reduce_motion);
    shell.set_reduce_transparency(system.reduce_transparency);
    #[cfg(target_os = "macos")]
    chrome_native::apply(&look_of(appearance, system));
}

/// Shows the suggestion panel's window and, once it has a native handle, makes
/// it the overlay host (see `chrome_native::panel_install`). Nothing is visible
/// until the panel has rows.
#[cfg(target_os = "macos")]
fn start_panel_host(shell: &Rc<Shell>, look: chrome_native::Look) {
    if let Err(err) = shell.panel_window.show() {
        println!("panel: cannot show window: {err}");
        return;
    }
    let timer = Rc::new(Timer::default());
    let timer_in = timer.clone();
    let tries = std::cell::Cell::new(0u32);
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
            click: Box::new(|row| with_shell(|s| s.panel_click(row))),
            hover: Box::new(|row| with_shell(|s| s.panel_hover(row))),
            outside: Box::new(|| with_shell(Shell::panel_dismiss)),
        };
        if !chrome_native::panel_install(content, &look, events) {
            println!("panel: not installed");
            return;
        }
        shell.set_panel_host(chrome_native::panel_set);
        if let Some(text) = SUGGEST_TEXT.get() {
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

fn show_and_run(
    core: &Core,
    smoke: bool,
    shell: &Rc<Shell>,
    #[cfg(feature = "cef")] cef_shared: &engine_cef::CefShared,
    #[cfg(feature = "cef")] pump_out: &mut Option<Retained<objc2_foundation::NSTimer>>,
) -> Result<(), Box<dyn std::error::Error>> {
    // Closing the window ends the event loop; the session is saved below.
    // (Every tab change is also saved as it happens, so Cmd+Q is safe too.)

    // Colors first, so the first frame already has the chosen theme. On macOS
    // the window is transparent and native views draw the band and the glass.
    let appearance = core.appearance;
    shell.set_native_chrome(cfg!(target_os = "macos"));
    shell.set_close_always_visible(SHOW_CLOSE_BUTTON.load(Ordering::Relaxed));
    apply_look(shell, &appearance, SystemLook::read());
    shell.window.show()?;
    {
        // The panel window is a second window: it must go with the main one, or
        // the event loop would keep running.
        let panel = shell.panel_window.as_weak();
        shell.window.window().on_close_requested(move || {
            if let Some(panel) = panel.upgrade() {
                let _ = panel.hide();
            }
            slint::CloseRequestResponse::HideWindow
        });
    }

    // The system's light/dark, Reduce Transparency and Reduce Motion are checked
    // once a second (cheap getters), so a change while running is followed.
    let system = Rc::new(std::cell::Cell::new(SystemLook::read()));
    let watch = Timer::default();
    {
        let (shell, system) = (shell.clone(), system.clone());
        watch.start(TimerMode::Repeated, Duration::from_secs(1), move || {
            let now = SystemLook::read();
            if now != system.get() {
                system.set(now);
                apply_look(&shell, &appearance, now);
            }
        });
    }

    // CEF does its work on this thread: CEF schedules its own work; this timer is the
    // fallback (CEF's maximum delay, 1/30 s) and runs queued engine commands.
    #[cfg(feature = "cef")]
    {
        let shared = cef_shared.clone();
        *pump_out = Some(native_timer::start(0.033, move || shared.pump()));
    }
    #[cfg(feature = "cef")]
    let page_shared = cef_shared.clone();

    // The native handle exists only after the event loop has run once, so
    // attach the page view from a short timer; it stops itself.
    let attach = Rc::new(Timer::default());
    let attach_in = attach.clone();
    let tries = std::cell::Cell::new(0u32);
    let ui_weak = shell.window.as_weak();
    #[cfg(target_os = "macos")]
    let panel_shell = shell.clone();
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
            match unsafe { chrome_native::add_page_view(h.ns_view, CHROME_HEIGHT) } {
                Some((c, width, height)) => {
                    println!("page view: added");
                    // SAFETY: `h.ns_view` is the live content view of the Slint
                    // window; this timer runs on the main thread.
                    let content = unsafe { h.ns_view.cast::<objc2_app_kit::NSView>().as_ref() };
                    let look = look_of(&appearance, system.get());
                    let installed = chrome_native::install(
                        content,
                        &look,
                        f64::from(ui.get_island_x()),
                        f64::from(ui.get_island_w()),
                    );
                    if installed {
                        start_panel_host(&panel_shell, look_of(&appearance, system.get()));
                        // The navigation pill sits right of the real window buttons.
                        #[allow(clippy::cast_possible_truncation)]
                        if let Some(x) = chrome_native::nav_pill_x() {
                            ui.set_nav_x(x as f32);
                        }
                        // The glass follows the island while it grows and moves.
                        let weak = ui.as_weak();
                        ui.on_layout_changed(move || {
                            if let Some(ui) = weak.upgrade() {
                                chrome_native::set_island(
                                    f64::from(ui.get_island_x()),
                                    f64::from(ui.get_island_w()),
                                    f64::from(ui.get_pinned_x()),
                                    f64::from(ui.get_pinned_w()),
                                );
                            }
                        });
                        ui.on_drag_window(chrome_native::begin_window_drag);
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
                        page_shared.set_page_parent(engine_cef::PageParent {
                            view: Retained::as_ptr(&c) as usize,
                            width,
                            height,
                        });
                    }
                    #[cfg(not(feature = "cef"))]
                    let _ = (width, height);
                    // The parent view retains it; keep our reference for the process lifetime.
                    std::mem::forget(c);
                }
                None => println!("page view: not on main thread"),
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = wh;
    });

    // TEST options `--zoom-percent` and `--find-text`: when the active page has finished
    // loading (it must have been seen loading first; after 15 s anyway), zoom it, then open the
    // find bar on it, one second later so the page has settled.
    let page_options = Timer::default();
    if FIND_TEXT.get().is_some() || ZOOM_PERCENT.get().is_some() {
        let shell = shell.clone();
        let (seen_loading, ticks, settled) = (
            std::cell::Cell::new(false),
            std::cell::Cell::new(0u32),
            std::cell::Cell::new(0u32),
        );
        page_options.start(TimerMode::Repeated, Duration::from_millis(250), move || {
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

    // TEST option `--pin-tab`: pins those tabs once the tabs are in the window.
    let pin_timer = Timer::default();
    if let Some(numbers) = PIN_TABS.get() {
        let shell = shell.clone();
        let numbers = numbers.clone();
        pin_timer.start(TimerMode::SingleShot, Duration::from_secs(2), move || {
            for n in &numbers {
                shell.pin_tab_number(*n);
            }
        });
    }

    let quit = Timer::default();
    if smoke {
        let shell = shell.clone();
        let restored = core.restored;
        quit.start(TimerMode::SingleShot, Duration::from_secs(3), move || {
            let tabs = shell.tabs();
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

    slint::run_event_loop()?;

    Ok(())
}
