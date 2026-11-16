//! `--design-spike` (task D3a): a proof of the three risky parts of the top
//! bar design, not the final UI. macOS only; every call runs on the main thread.
//!
//! 1. Window buttons inside a rounded left pill (full-size content view,
//!    transparent title bar, hidden title).
//! 2. Glass pills made of `NSVisualEffectView`. The left pill sits ABOVE the
//!    Slint surface (native content: the window buttons). The island sits BELOW
//!    the Slint surface, in the window's frame view, so Slint text is drawn
//!    above the glass (the Slint window is transparent in spike mode).
//! 3. A glass panel above the live page view: a sibling `NSView` added after
//!    the page view in the window's content view.
//!
//! Sizes come from `design/tokens.md`.

use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{MainThreadMarker, MainThreadOnly, msg_send};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBox, NSBoxType, NSColor, NSFont, NSTextField, NSTitlePosition,
    NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState,
    NSVisualEffectView, NSWindow, NSWindowButton, NSWindowDidEndLiveResizeNotification,
    NSWindowDidResizeNotification, NSWindowOrderingMode, NSWindowStyleMask,
    NSWindowTitleVisibility,
};
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSPoint, NSRect, NSRunLoop, NSRunLoopCommonModes, NSSize,
    NSString, NSTimer,
};

/// Height of the safe-area band (`tokens.md` §4): pill 10 + 38 + 10.
pub const BAND_HEIGHT: f64 = 58.0;
const PILL_TOP: f64 = 10.0;
const PILL_HEIGHT: f64 = 38.0;
const PILL_RADIUS: f64 = 19.0;
const WINDOW_EDGE: f64 = 10.0;
/// Left pill: 12 px padding, buttons with 8 px between their visible circles.
const LEFT_PAD: f64 = 12.0;
const BUTTON_GAP: f64 = 8.0;
/// Island placeholder width (the real one follows its content, max 460).
pub const ISLAND_WIDTH: f64 = 300.0;
const PANEL_SIZE: (f64, f64) = (420.0, 260.0);

fn rgba(r: f64, g: f64, b: f64, a: f64) -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, a)
}

/// Frame `top` points below the top edge of `parent`, whatever its flipping.
fn frame_from_top(parent: &NSView, x: f64, top: f64, w: f64, h: f64) -> NSRect {
    let y = if parent.isFlipped() {
        top
    } else {
        parent.bounds().size.height - top - h
    };
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

/// Autoresizing that keeps the view's distance to the top edge.
fn pin_top(parent: &NSView, horizontal: NSAutoresizingMaskOptions) -> NSAutoresizingMaskOptions {
    horizontal
        | if parent.isFlipped() {
            NSAutoresizingMaskOptions::ViewMaxYMargin
        } else {
            NSAutoresizingMaskOptions::ViewMinYMargin
        }
}

/// A rounded glass view: blur of what is below it in the window, a tint and a
/// 1 px border (`tokens.md` §1 glass / glass-border, §2).
fn glass_view(
    mtm: MainThreadMarker,
    frame: NSRect,
    radius: f64,
    material: NSVisualEffectMaterial,
) -> Retained<NSVisualEffectView> {
    let glass = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), frame);
    glass.setMaterial(material);
    glass.setBlendingMode(NSVisualEffectBlendingMode::WithinWindow);
    glass.setState(NSVisualEffectState::Active);
    glass.setWantsLayer(true);
    // SAFETY: `layer` is the view's own backing CALayer (after setWantsLayer);
    // the selectors exist on CALayer and take/return CGFloat (f64) and BOOL.
    unsafe {
        let layer: Option<Retained<AnyObject>> = msg_send![&glass, layer];
        if let Some(layer) = layer {
            let _: () = msg_send![&layer, setCornerRadius: radius];
            let _: () = msg_send![&layer, setMasksToBounds: true];
        }
    }
    // Tint and border as a transparent-filled custom box above the blur.
    let bounds = NSRect::new(NSPoint::new(0.0, 0.0), frame.size);
    let tint = NSBox::initWithFrame(NSBox::alloc(mtm), bounds);
    tint.setBoxType(NSBoxType::Custom);
    tint.setTitlePosition(NSTitlePosition::NoTitle);
    tint.setBorderWidth(1.0);
    tint.setBorderColor(&rgba(1.0, 1.0, 1.0, 0.14));
    tint.setCornerRadius(radius);
    tint.setFillColor(&rgba(1.0, 1.0, 1.0, 0.08));
    tint.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    glass.addSubview(&tint);
    glass
}

/// A solid rounded box (stand-in for the animated band background and its
/// light blobs, so the glass has something to blur).
fn solid_box(
    mtm: MainThreadMarker,
    frame: NSRect,
    radius: f64,
    color: &NSColor,
) -> Retained<NSBox> {
    let b = NSBox::initWithFrame(NSBox::alloc(mtm), frame);
    b.setBoxType(NSBoxType::Custom);
    b.setTitlePosition(NSTitlePosition::NoTitle);
    b.setBorderWidth(0.0);
    b.setCornerRadius(radius);
    b.setFillColor(color);
    b
}

fn label(
    mtm: MainThreadMarker,
    text: &str,
    frame: NSRect,
    size: f64,
    alpha: f64,
) -> Retained<NSTextField> {
    let t = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    t.setFrame(frame);
    t.setTextColor(Some(&rgba(0.96, 0.96, 0.97, alpha)));
    t.setFont(Some(&NSFont::systemFontOfSize(size)));
    t
}

fn superview_of(view: &NSView) -> Option<Retained<NSView>> {
    // SAFETY: plain getter on a live view; called on the main thread.
    unsafe { view.superview() }
}

/// Runs `f` once on the main run loop after `seconds`.
fn after(seconds: f64, f: impl Fn() + 'static) {
    let block = RcBlock::new(move |_timer: NonNull<NSTimer>| f());
    // SAFETY: the block takes the timer pointer NSTimer passes it; the timer
    // copies the block and is added on the main thread, where this is called.
    unsafe {
        let timer = NSTimer::timerWithTimeInterval_repeats_block(seconds, false, &block);
        NSRunLoop::currentRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
    }
}

/// Left pill geometry: (x, width) in points, from the real button sizes.
fn left_pill_extent(window: &NSWindow) -> (f64, f64) {
    let width_of = |b: NSWindowButton| {
        window
            .standardWindowButton(b)
            .map_or(14.0, |v| v.frame().size.width)
    };
    let widths = [
        width_of(NSWindowButton::CloseButton),
        width_of(NSWindowButton::MiniaturizeButton),
        width_of(NSWindowButton::ZoomButton),
    ];
    // The visible circle is 12 px; AppKit's button frame is a bit wider.
    let inner = widths.iter().sum::<f64>() + 2.0 * (BUTTON_GAP - 2.0);
    (WINDOW_EDGE, LEFT_PAD * 2.0 + inner)
}

/// Moves the three window buttons into the left pill, vertically centred in
/// the band. AppKit puts them back on its own layout passes, so this runs
/// again after resizes. Returns the frames for the report, in frame-view
/// coordinates.
fn place_buttons(window: &NSWindow, frame_view: &NSView) -> Vec<NSRect> {
    let (pill_x, _) = left_pill_extent(window);
    let mut x = pill_x + LEFT_PAD;
    let mut out = Vec::new();
    for kind in [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ] {
        let Some(button) = window.standardWindowButton(kind) else {
            continue;
        };
        let size = button.frame().size;
        let wanted = frame_from_top(
            frame_view,
            x,
            PILL_TOP + (PILL_HEIGHT - size.height) / 2.0,
            size.width,
            size.height,
        );
        if let Some(parent) = superview_of(&button) {
            let origin = parent.convertPoint_fromView(wanted.origin, Some(frame_view));
            button.setFrameOrigin(origin);
        }
        out.push(frame_view.convertRect_fromView(button.frame(), superview_of(&button).as_deref()));
        x += size.width + BUTTON_GAP - 2.0;
    }
    out
}

fn describe(label: &str, frames: &[NSRect], frame_view: &NSView) {
    let h = frame_view.bounds().size.height;
    let flipped = frame_view.isFlipped();
    let text: Vec<String> = frames
        .iter()
        .map(|r| {
            let top = if flipped {
                r.origin.y
            } else {
                h - r.origin.y - r.size.height
            };
            format!(
                "x={:.1} top={:.1} w={:.1} h={:.1}",
                r.origin.x, top, r.size.width, r.size.height
            )
        })
        .collect();
    println!(
        "spike: {label}: window buttons (from top of frame view; band {BAND_HEIGHT}, pill top {PILL_TOP}, expected centre y {:.1}): {}",
        PILL_TOP + PILL_HEIGHT / 2.0,
        text.join(" | ")
    );
}

/// Installs everything. `content` is the window's content view (winit's view),
/// `page` the page view already added to it.
///
/// Does nothing (and says so) when not called on the main thread.
pub fn install(content: &NSView, page: &NSView) {
    let Some(mtm) = MainThreadMarker::new() else {
        println!("spike: not on main thread");
        return;
    };
    let Some(window) = content.window() else {
        println!("spike: view has no window");
        return;
    };
    let Some(frame_view) = superview_of(content) else {
        println!("spike: content view has no superview");
        return;
    };
    println!("spike: windowNumber={}", window.windowNumber());

    // 1. No visible title bar; content runs under it.
    window.setStyleMask(window.styleMask() | NSWindowStyleMask::FullSizeContentView);
    window.setTitlebarAppearsTransparent(true);
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    let width = frame_view.bounds().size.width;

    // Band background stand-in: base colour plus two light blobs (tokens A dark).
    let band = solid_box(
        mtm,
        frame_from_top(&frame_view, 0.0, 0.0, width, BAND_HEIGHT),
        0.0,
        &rgba(0.043, 0.043, 0.055, 1.0),
    );
    band.setAutoresizingMask(pin_top(
        &frame_view,
        NSAutoresizingMaskOptions::ViewWidthSizable,
    ));
    frame_view.addSubview_positioned_relativeTo(&band, NSWindowOrderingMode::Below, Some(content));
    for (x, color) in [
        (10.0, rgba(0.35, 0.30, 0.55, 1.0)),
        (
            (width - ISLAND_WIDTH) / 2.0 + 40.0,
            rgba(0.75, 0.50, 0.25, 1.0),
        ),
    ] {
        let blob = solid_box(
            mtm,
            frame_from_top(&frame_view, x, 8.0, 60.0, 42.0),
            21.0,
            &color,
        );
        let mask = if x < 100.0 {
            NSAutoresizingMaskOptions::ViewMaxXMargin
        } else {
            NSAutoresizingMaskOptions::ViewMinXMargin | NSAutoresizingMaskOptions::ViewMaxXMargin
        };
        blob.setAutoresizingMask(pin_top(&frame_view, mask));
        frame_view.addSubview_positioned_relativeTo(
            &blob,
            NSWindowOrderingMode::Below,
            Some(content),
        );
    }

    // 2a. Island glass BELOW the (transparent) Slint surface: Slint text on top.
    let island = glass_view(
        mtm,
        frame_from_top(
            &frame_view,
            (width - ISLAND_WIDTH) / 2.0,
            PILL_TOP,
            ISLAND_WIDTH,
            PILL_HEIGHT,
        ),
        PILL_RADIUS,
        NSVisualEffectMaterial::HUDWindow,
    );
    island.setAutoresizingMask(pin_top(
        &frame_view,
        NSAutoresizingMaskOptions::ViewMinXMargin | NSAutoresizingMaskOptions::ViewMaxXMargin,
    ));
    frame_view.addSubview_positioned_relativeTo(
        &island,
        NSWindowOrderingMode::Below,
        Some(content),
    );

    // 1+2b. Left pill ABOVE the Slint surface, below the title bar container
    // that holds the window buttons.
    let (pill_x, pill_w) = left_pill_extent(&window);
    let left = glass_view(
        mtm,
        frame_from_top(&frame_view, pill_x, PILL_TOP, pill_w, PILL_HEIGHT),
        PILL_RADIUS,
        NSVisualEffectMaterial::HUDWindow,
    );
    left.setAutoresizingMask(pin_top(
        &frame_view,
        NSAutoresizingMaskOptions::ViewMaxXMargin,
    ));
    frame_view.addSubview_positioned_relativeTo(&left, NSWindowOrderingMode::Above, Some(content));
    describe("initial", &place_buttons(&window, &frame_view), &frame_view);

    // Re-place the buttons after every resize.
    {
        let (w, fv) = (window.clone(), frame_view.clone());
        let block = RcBlock::new(move |_n: NonNull<NSNotification>| {
            let _ = place_buttons(&w, &fv);
        });
        let center = NSNotificationCenter::defaultCenter();
        // SAFETY: the block runs on the main thread (posting thread of window
        // notifications) and only touches views kept alive by the clones above.
        let observers = unsafe {
            [
                center.addObserverForName_object_queue_usingBlock(
                    Some(NSWindowDidResizeNotification),
                    Some(&window),
                    None,
                    &block,
                ),
                center.addObserverForName_object_queue_usingBlock(
                    Some(NSWindowDidEndLiveResizeNotification),
                    Some(&window),
                    None,
                    &block,
                ),
            ]
        };
        // The observers live for the process lifetime.
        std::mem::forget(observers);
    }

    // 3. Overlay panel: a sibling above the page view, under the band, with
    // the page untouched. Added last, so it is the topmost subview.
    let panel_frame = frame_from_top(
        content,
        (content.bounds().size.width - PANEL_SIZE.0) / 2.0,
        BAND_HEIGHT + 6.0,
        PANEL_SIZE.0,
        PANEL_SIZE.1,
    );
    let panel = glass_view(mtm, panel_frame, 20.0, NSVisualEffectMaterial::Popover);
    panel.setAutoresizingMask(pin_top(
        content,
        NSAutoresizingMaskOptions::ViewMinXMargin | NSAutoresizingMaskOptions::ViewMaxXMargin,
    ));
    let rows = [
        ("EXAMPLE.COM · 3 tabs", 11.0, 0.6),
        ("Example Domain", 13.0, 1.0),
        ("Example Domain · more information", 13.0, 0.85),
        ("IANA-managed reserved domains", 13.0, 0.85),
        ("Overlay panel above the live page", 13.0, 0.6),
    ];
    for (i, (text, size, alpha)) in rows.iter().enumerate() {
        #[allow(clippy::cast_precision_loss)]
        let y = PANEL_SIZE.1 - 36.0 - 40.0 * i as f64;
        panel.addSubview(&label(
            mtm,
            text,
            NSRect::new(
                NSPoint::new(18.0, y),
                NSSize::new(PANEL_SIZE.0 - 36.0, 20.0),
            ),
            *size,
            *alpha,
        ));
    }
    content.addSubview_positioned_relativeTo(&panel, NSWindowOrderingMode::Above, Some(page));
    // Keep it above everything else added to the content view later.
    content.addSubview(&panel);
    std::mem::forget(panel);

    // Native glass class check (macOS 26 Liquid Glass): only detected, not used.
    println!(
        "spike: NSGlassEffectView class present: {}",
        AnyClass::get(c"NSGlassEffectView").is_some()
    );
    println!(
        "spike: page view frame after install: {:?}",
        (page.frame().origin, page.frame().size)
    );

    // Self-check without input: grow the window, report where the buttons are.
    {
        let (w, fv) = (window.clone(), frame_view.clone());
        after(8.0, move || {
            let mut f = w.frame();
            f.size.width += 160.0;
            f.size.height += 60.0;
            w.setFrame_display_animate(f, true, false);
            println!("spike: resized window by +160 x +60");
            let (w2, fv2) = (w.clone(), fv.clone());
            after(0.6, move || {
                // No place_buttons() here: this shows where AppKit left them.
                let frames: Vec<NSRect> = [
                    NSWindowButton::CloseButton,
                    NSWindowButton::MiniaturizeButton,
                    NSWindowButton::ZoomButton,
                ]
                .iter()
                .filter_map(|k| w2.standardWindowButton(*k))
                .map(|b| fv2.convertRect_fromView(b.frame(), superview_of(&b).as_deref()))
                .collect();
                describe("after resize (observer ran)", &frames, &fv2);
            });
        });
    }
    std::mem::forget(left);
    std::mem::forget(island);
    std::mem::forget(band);
}
