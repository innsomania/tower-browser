//! The browser window on app-core with the mock engine (pages come from the
//! real engine in M4). Profile flags as in `oxira-cli`: `--profile-name`,
//! `--private`, `--profiles-root`. `--smoke` runs for 3 s, prints what
//! happened, then exits; on a profile with no saved tabs it first opens two.

use std::cell::RefCell;
use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use app_core::{Browser, BrowserConfig};
use engine_mock::MockEngine;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{ComponentHandle, Model, Timer, TimerMode};
use ui_shell::CHROME_HEIGHT;
use ui_shell::bridge::{Bridge, CommandSender};
use ui_shell::launch::{Options, USAGE};
use ui_shell::ui::Shell;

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
        // winit's content view is flipped (origin at the top), so the page
        // view must start below the chrome; unflipped views count from the bottom.
        let y = if parent.isFlipped() {
            CHROME_HEIGHT
        } else {
            0.0
        };
        let frame = NSRect::new(
            NSPoint::new(0.0, y),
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
        // Width and height follow the parent; both margins stay fixed, so the
        // chrome-side gap keeps its size on resize.
        boxed.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        let child: Retained<NSView> = Retained::into_super(boxed);
        parent.addSubview(&child);
        Some(child)
    }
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

fn start_core(data_dir: PathBuf, smoke: bool) -> Result<Core, String> {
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
                // No network at start: the mock engine loads nothing real.
                config.filter_auto_update = false;
                let started = Browser::start(config, |sink| Arc::new(MockEngine::new(sink))).await;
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
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .select()?;

    let core = start_core(data_dir, smoke)?;
    let sender = core.sender.clone();
    let shell = Rc::new(Shell::new(move |cmd| sender.send(cmd))?);
    SHELL.with(|cell| *cell.borrow_mut() = Some(shell.clone()));
    // Closing the window ends the event loop; the session is saved below.
    // (Every tab change is also saved as it happens, so Cmd+Q is safe too.)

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

    // Drop the UI first so no callback can send after the quit, then save.
    SHELL.with(|cell| cell.borrow_mut().take());
    drop(shell);
    core.sender.quit();
    let _ = core.thread.join();
    Ok(())
}
