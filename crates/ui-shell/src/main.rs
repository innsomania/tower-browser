//! The browser window on app-core. By default the mock engine (no real pages);
//! built with `--features cef` it uses the real CEF engine and shows pages in
//! the window's page area (`scripts/run-cef.sh`). Profile flags as in `oxira-cli`: `--profile-name`,
//! `--private`, `--profiles-root`. `--wake-tabs` (test option) activates every
//! restored tab once, about 1 s apart, then the tab that was active. `--smoke` runs for 3 s, prints what
//! happened, then exits; on a profile with no saved tabs it first opens two.
//! `--design-spike` (macOS, test option) shows the top-bar design proof of task D3a
//! (`spike.rs`) instead of the normal chrome.

use std::cell::RefCell;
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use app_core::{Browser, BrowserConfig, BrowserHandle, Lifecycle};
use engine_api::{BrowserEngine, EventSink};
#[cfg(not(feature = "cef"))]
use engine_mock::MockEngine;

#[cfg(all(feature = "cef", target_os = "macos"))]
use objc2::rc::Retained;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{ComponentHandle, Model, Timer, TimerMode};
use ui_shell::CHROME_HEIGHT;
use ui_shell::bridge::{Bridge, CommandSender};
use ui_shell::launch::{Options, USAGE};
use ui_shell::ui::Shell;

#[cfg(target_os = "macos")]
mod spike;

#[cfg(target_os = "macos")]
mod native {
    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSAutoresizingMaskOptions, NSView};
    #[cfg(not(feature = "cef"))]
    use objc2_app_kit::{NSBox, NSBoxType, NSColor, NSTitlePosition};
    use objc2_foundation::{NSPoint, NSRect, NSSize};
    use std::ptr::NonNull;

    /// Adds a plain native view below the chrome (`chrome_height` logical pixels
    /// from the top) in the window's content view.
    /// The engine places its pages inside it (with the mock engine it stays empty;
    /// the mock build fills it with the window background color).
    ///
    /// # Safety
    /// `ns_view` must be the live `NSView*` of the window's content view and
    /// this must run on the main thread.
    pub unsafe fn add_page_view(
        ns_view: NonNull<std::ffi::c_void>,
        chrome_height: f64,
    ) -> Option<(Retained<NSView>, i32, i32)> {
        let mtm = MainThreadMarker::new()?;
        // SAFETY: caller guarantees a valid NSView pointer that outlives this call.
        let parent: &NSView = unsafe { ns_view.cast::<NSView>().as_ref() };
        let bounds = parent.bounds();
        // winit's content view is flipped (origin at the top), so the page
        // view must start below the chrome; unflipped views count from the bottom.
        let y = if parent.isFlipped() {
            chrome_height
        } else {
            0.0
        };
        let frame = NSRect::new(
            NSPoint::new(0.0, y),
            NSSize::new(
                bounds.size.width,
                (bounds.size.height - chrome_height).max(0.0),
            ),
        );
        #[cfg(feature = "cef")]
        let child = NSView::initWithFrame(NSView::alloc(mtm), frame);
        #[cfg(not(feature = "cef"))]
        let child = {
            let boxed = NSBox::initWithFrame(NSBox::alloc(mtm), frame);
            boxed.setBoxType(NSBoxType::Custom);
            boxed.setTitlePosition(NSTitlePosition::NoTitle);
            boxed.setBorderWidth(0.0);
            boxed.setFillColor(&NSColor::windowBackgroundColor());
            let view: Retained<NSView> = Retained::into_super(boxed);
            view
        };
        // Width and height follow the parent; both margins stay fixed, so the
        // chrome-side gap keeps its size on resize.
        child.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        parent.addSubview(&child);
        let size = frame.size;
        #[allow(clippy::cast_possible_truncation)]
        Some((child, size.width as i32, size.height as i32))
    }
}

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

/// `--design-spike` given (set once in `run`, read by the window code).
static DESIGN_SPIKE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn design_spike() -> bool {
    cfg!(target_os = "macos") && DESIGN_SPIKE.load(std::sync::atomic::Ordering::Relaxed)
}

thread_local! {
    /// The shell, reachable from callbacks queued on the UI thread.
    static SHELL: RefCell<Option<Rc<Shell>>> = const { RefCell::new(None) };
}

/// Opens app-core with the mock engine on its own thread (a small
/// single-thread tokio runtime) and returns once it is ready.
struct Core {
    sender: CommandSender,
    restored: usize,
    thread: std::thread::JoinHandle<()>,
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
                let _ = ready_tx.send(Ok((bridge.sender(), report.restored_tabs)));
                // Serve the window's commands until it sends quit on close.
                if let Err(err) = bridge.wait().await {
                    eprintln!("oxira: saving session failed: {err}");
                }
            });
        })
        .map_err(|e| e.to_string())?;
    match ready_rx.recv() {
        Ok(Ok((sender, restored))) => Ok(Core {
            sender,
            restored,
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

fn run(options: &Options, data_dir: PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    let smoke = options.smoke;
    let wake = options.wake_tabs;
    DESIGN_SPIKE.store(options.design_spike, std::sync::atomic::Ordering::Relaxed);
    if options.design_spike && !cfg!(target_os = "macos") {
        eprintln!("oxira: --design-spike works on macOS only; ignored");
    }
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .select()?;

    // The real engine needs the main thread and the native application, so
    // it starts after the backend is selected and before the core.
    #[cfg(feature = "cef")]
    let cef_runtime = engine_cef::CefRuntime::start(&data_dir.join("cef"))?;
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
    let shell = Rc::new(Shell::new(move |cmd| sender.send(cmd))?);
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

fn show_and_run(
    core: &Core,
    smoke: bool,
    shell: &Rc<Shell>,
    #[cfg(feature = "cef")] cef_shared: &engine_cef::CefShared,
    #[cfg(feature = "cef")] pump_out: &mut Option<Retained<objc2_foundation::NSTimer>>,
) -> Result<(), Box<dyn std::error::Error>> {
    // Closing the window ends the event loop; the session is saved below.
    // (Every tab change is also saved as it happens, so Cmd+Q is safe too.)

    // Design spike: transparent Slint window with the band only (see spike.rs).
    shell.window.set_design_spike(design_spike());
    shell.window.show()?;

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
            let top = if design_spike() {
                spike::BAND_HEIGHT
            } else {
                CHROME_HEIGHT
            };
            match unsafe { native::add_page_view(h.ns_view, top) } {
                Some((c, width, height)) => {
                    println!("page view: added");
                    if design_spike() {
                        // SAFETY: `h.ns_view` is the live content view of the Slint
                        // window; this timer runs on the main thread.
                        let content = unsafe { h.ns_view.cast::<objc2_app_kit::NSView>().as_ref() };
                        spike::install(content, &c);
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

    let quit = Timer::default();
    if smoke {
        let shell = shell.clone();
        let restored = core.restored;
        quit.start(TimerMode::SingleShot, Duration::from_secs(3), move || {
            let tabs = shell.tabs();
            println!(
                "smoke: window up, {} tabs (restored from saved session: {restored})",
                shell.window.get_tabs().row_count()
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
