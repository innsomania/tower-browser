//! Spike (task 21): a Slint window with a native child view standing in for a
//! future CEF page. `--measure` waits 5 s idle, prints own RSS, then exits.
//! `--software` selects Slint's software renderer instead of the default.

use std::time::Duration;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{ComponentHandle, Timer, TimerMode};

slint::slint! {
    export component SpikeWindow inherits Window {
        title: "Tower Browser spike";
        preferred-width: 900px;
        preferred-height: 600px;
        background: #202124;
        // Top bar placeholder (48 px). The native child view covers the rest.
        Rectangle {
            y: 0px;
            height: 48px;
            background: #35363a;
            Text { text: "Tower Browser spike - top bar"; color: white; }
        }
    }
}

/// Height of the top bar in logical pixels; must match the .slint above.
const TOP_BAR: f64 = 48.0;

#[cfg(target_os = "macos")]
mod native {
    use super::TOP_BAR;
    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSAutoresizingMaskOptions, NSBox, NSBoxType, NSColor, NSTitlePosition, NSView,
    };
    use objc2_foundation::{NSPoint, NSRect, NSSize};
    use std::ptr::NonNull;

    /// Adds a coloured native view below the top bar of the window's content
    /// view. Returns the child plus a description for logging.
    ///
    /// # Safety
    /// `ns_view` must be the live `NSView*` of the window's content view and
    /// this must run on the main thread.
    pub unsafe fn add_child(ns_view: NonNull<std::ffi::c_void>) -> Option<Retained<NSView>> {
        let mtm = MainThreadMarker::new()?;
        // SAFETY: caller guarantees a valid NSView pointer that outlives this call.
        let parent: &NSView = unsafe { ns_view.cast::<NSView>().as_ref() };
        let bounds = parent.bounds();
        let frame = NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(bounds.size.width, (bounds.size.height - TOP_BAR).max(0.0)),
        );
        let boxed = NSBox::initWithFrame(NSBox::alloc(mtm), frame);
        boxed.setBoxType(NSBoxType::Custom);
        boxed.setTitlePosition(NSTitlePosition::NoTitle);
        boxed.setBorderWidth(0.0);
        boxed.setFillColor(&NSColor::systemOrangeColor());
        // Bottom edge pinned, width and height follow the parent: the child
        // keeps covering "everything below the top bar" on resize.
        boxed.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        let child: Retained<NSView> = Retained::into_super(boxed);
        parent.addSubview(&child);
        Some(child)
    }

    pub fn describe(parent: NonNull<std::ffi::c_void>, child: &NSView) -> String {
        // SAFETY: same pointer as passed to add_child, still alive.
        let parent: &NSView = unsafe { parent.cast::<NSView>().as_ref() };
        let f = child.frame();
        format!(
            "child in window: {}, subviews of content view: {}, child frame {}x{} at ({},{}), parent {}x{}",
            child.window().is_some(),
            parent.subviews().len(),
            f.size.width,
            f.size.height,
            f.origin.x,
            f.origin.y,
            parent.bounds().size.width,
            parent.bounds().size.height,
        )
    }
}

fn own_rss_mib() -> f64 {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
    let pid = sysinfo::get_current_pid().expect("pid");
    let mut sys = System::new().expect("sysinfo");
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_memory(),
    );
    sys.process(pid)
        .map_or(0.0, |p| p.memory() as f64 / (1024.0 * 1024.0))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let measure = args.iter().any(|a| a == "--measure");
    let software = args.iter().any(|a| a == "--software");

    let mut selector = slint::BackendSelector::new().backend_name("winit".into());
    if software {
        selector = selector.renderer_name("software".into());
    }
    selector.select()?;

    let ui = SpikeWindow::new()?;
    ui.show()?;

    // The native handle exists only after the event loop has run once, so
    // attach the child view from a short timer.
    // Polls until the handle exists (at most 20 tries), then stops itself.
    let attach = std::rc::Rc::new(Timer::default());
    let attach_in = attach.clone();
    let tries = std::cell::Cell::new(0u32);
    let ui_weak = ui.as_weak();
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
        println!("native handle: available after {} retries", tries.get());
        #[cfg(target_os = "macos")]
        if let RawWindowHandle::AppKit(h) = wh.as_raw() {
            // SAFETY: handle came from the live Slint window; timer runs on the main thread.
            let child = unsafe { native::add_child(h.ns_view) };
            match child {
                Some(c) => {
                    println!("native child view: added");
                    println!("{}", native::describe(h.ns_view, &c));
                    // Keep the child alive for the process lifetime (the parent retains it too).
                    std::mem::forget(c);
                }
                None => println!("native child view: not on main thread"),
            }
        } else {
            println!("native handle: not AppKit");
        }
        #[cfg(not(target_os = "macos"))]
        let _ = wh;
    });

    let report = Timer::default();
    if measure {
        report.start(TimerMode::SingleShot, Duration::from_secs(5), move || {
            let renderer = if software { "software" } else { "default" };
            println!("renderer={renderer} idle_rss_mib={:.1}", own_rss_mib());
            let _ = slint::quit_event_loop();
        });
    }

    slint::run_event_loop()?;
    Ok(())
}
