//! The native part of the top bar (macOS; elsewhere only small no-op stand-ins).
//!
//! The Slint window is transparent. This module puts native views around its
//! surface, all inside the window's frame view:
//!
//! * BELOW the Slint surface: the band background (base color and two light
//!   blobs) and the glass (`NSVisualEffectView`) of the navigation pill, the
//!   pinned-tabs pill (hidden without pinned tabs), the island, the new-tab pill and the right pill (star, shield or zoom badge, private-window button, download, menu). Slint draws icons, tiles and
//!   text above them; the glass blurs the band under it.
//!   The two blobs drift slowly (the mockup's `drift`: 14 s, ease-in-out, endless, back and
//!   forth, centred on their resting place) with a Core Animation group on their layers, so
//!   the render server does the work and neither the UI thread nor a Slint timer draws a
//!   frame. The drift stops (the animation is removed: the blobs rest) when
//!   [`ui_shell::theme::band_motion_on`] says so: `appearance.band_motion` is off, macOS
//!   Reduce Motion is on, Low Power Mode is on, or the window is not visible
//!   (`NSWindow.occlusionState`, per window). Each window re-decides on occlusion, power-state
//!   and resize notifications and on every `apply` (which also runs when Reduce Motion
//!   changes); it starts again when all conditions are clear.
//! * ABOVE the Slint surface: the left pill, which holds the real window
//!   buttons (they cannot be drawn by Slint).
//! * The native page view (added by [`add_page_view`]) in the content view,
//!   below the band. It sits ABOVE the Slint surface, so it is hidden
//!   ([`set_page_blank`]) while the window's active tab is blank: the window's plain
//!   background shows in the page area then and the Launchpad opens over it. That is separate from full screen
//!   ([`set_page_fullscreen`]): a page in full screen always shows the page view, and
//!   leaving full screen puts back whatever the blank state says.
//! * The overlay host ([`panel_install`]): the suggestion panel's own Slint
//!   window, borderless and transparent, attached to the main window as a
//!   child window, so it is drawn above the live page (the page is a native
//!   view above the Slint surface, which hides anything Slint draws in the
//!   main window). Native glass sits under its Slint content and blurs what
//!   is behind it, the page included. The panel does not take the keyboard
//!   or the mouse: clicks and hover are caught by a local event monitor on
//!   the main window and reported by row; the address field keeps typing.
//! * The history / downloads host ([`pop_install`]): the same idea (its own
//!   transparent Slint window, native glass under it, attached to the main
//!   window only while a panel shows, never both panels at once with the
//!   suggestion panel), but an INTERACTIVE panel: it takes the mouse and the
//!   keyboard itself (it becomes the key window, so the history's search
//!   field can be typed in), and gives the keyboard back to the main window
//!   when it hides. Its place and size come from `panels::layout`; a click on
//!   the page outside it (below the band) is reported, so it can close.
//!
//! * The swipe indicator ([`swipe_install`]): a small glass circle with a chevron, added
//!   above the page view; one process-wide scroll monitor (never swallowing events) feeds
//!   `ui_shell::swipe` and finds the window and the page area from the event.
//!
//! Every window has its own set of views (and its own suggestion panel): the
//! calls that act on one window take the [`WindowKey`] [`install`] returned
//! for it. A private window's navigation pill starts further right, making
//! room for the "Private" marker the Slint surface draws.
//!
//! Sizes come from `design/tokens.md`. Every call must run on the main
//! thread; the functions say so and do nothing otherwise.

/// Height of the band in logical pixels (`tokens.md` section 4); equals
/// [`ui_shell::CHROME_HEIGHT`].
#[cfg(target_os = "macos")]
const BAND_HEIGHT: f64 = 58.0;

#[cfg(target_os = "macos")]
pub use imp::{
    Look, PanelEvents, PopEvents, SwipeEvents, WindowKey, add_page_view, apply, begin_window_drag,
    disable_window_tabbing, install, nav_pill_x, on_window_exit_fullscreen, panel_fade,
    panel_install, panel_set, pick_csv_file, pick_folder, pop_fade, pop_install, pop_pointer,
    pop_set, reduce_motion, reduce_transparency, set_island, set_page_blank, set_page_fullscreen,
    settings_attach, settings_detach, settings_install, settings_paint, swipe_install,
    swipe_remove, system_is_dark, toggle_window_fullscreen, utc_offset_ms, window_is_fullscreen,
    zoom_window,
};

#[cfg(target_os = "macos")]
pub use default_browser::{bundle_path, current_default_browser, set_default_browser};

#[cfg(not(target_os = "macos"))]
pub use fallback::{
    bundle_path, current_default_browser, disable_window_tabbing, pick_csv_file, pick_folder,
    reduce_motion, set_default_browser, system_is_dark, utc_offset_ms,
};

#[cfg(not(target_os = "macos"))]
mod fallback {
    /// Nothing to do off macOS.
    pub fn disable_window_tabbing() {}

    /// No system setting is read here: dark.
    pub fn system_is_dark() -> bool {
        true
    }

    pub fn reduce_motion() -> bool {
        false
    }

    /// No file chooser off macOS.
    pub fn pick_csv_file() -> Option<std::path::PathBuf> {
        None
    }

    /// No folder chooser off macOS.
    pub fn pick_folder() -> Option<std::path::PathBuf> {
        None
    }

    /// Not an app bundle off macOS.
    pub fn bundle_path() -> Option<String> {
        None
    }

    /// Unknown off macOS.
    pub fn current_default_browser() -> Option<String> {
        None
    }

    /// Cannot be done off macOS.
    pub fn set_default_browser(done: impl Fn(Result<(), String>) + Send + Sync + 'static) {
        done(Err("only available on macOS".to_owned()));
    }

    /// No time zone is read here: UTC.
    pub fn utc_offset_ms() -> i64 {
        0
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;
    use std::ptr::NonNull;
    use std::rc::{Rc, Weak};

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool, ProtocolObject};
    use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, Message, class, msg_send};
    use objc2_app_kit::{
        NSAnimatablePropertyContainer, NSAnimationContext, NSAppearance, NSAppearanceCustomization,
        NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication, NSAutoresizingMaskOptions,
        NSBox, NSBoxType, NSColor, NSEvent, NSEventMask, NSEventPhase, NSEventType, NSGradient,
        NSImage, NSImageScaling, NSImageSymbolConfiguration, NSImageView, NSModalResponseOK,
        NSOpenPanel, NSTitlePosition, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
        NSVisualEffectState, NSVisualEffectView, NSWindow, NSWindowButton,
        NSWindowCollectionBehavior, NSWindowDidBecomeKeyNotification,
        NSWindowDidChangeOcclusionStateNotification, NSWindowDidEndLiveResizeNotification,
        NSWindowDidEnterFullScreenNotification, NSWindowDidExitFullScreenNotification,
        NSWindowDidResizeNotification, NSWindowOcclusionState, NSWindowOrderingMode,
        NSWindowStyleMask, NSWindowTitleVisibility, NSWorkspace,
    };
    use objc2_foundation::{
        NSArray, NSNotification, NSNotificationCenter, NSNumber, NSObjectProtocol, NSPoint,
        NSProcessInfo, NSProcessInfoPowerStateDidChangeNotification, NSRect, NSRunLoop,
        NSRunLoopCommonModes, NSSize, NSString, NSTimeZone, NSTimer,
    };

    use super::BAND_HEIGHT;
    use ui_shell::panels::{self, PopMode};
    use ui_shell::suggest::{layout, release_row};
    use ui_shell::swipe::{
        Action as SwipeAction, Context as SwipeContext, Dir, Input as SwipeInput, Phase, Pinch,
        Swipe,
    };
    use ui_shell::theme::{ModeChoice, Palette, Rgba, band_motion_on};

    // Core Animation is reached through the Objective-C runtime (`class!`); make sure the
    // framework is linked and loaded.
    #[link(name = "QuartzCore", kind = "framework")]
    unsafe extern "C" {}

    const PILL_TOP: f64 = 10.0;
    const PILL_HEIGHT: f64 = 38.0;
    const PILL_RADIUS: f64 = 19.0;
    const WINDOW_EDGE: f64 = 10.0;
    /// Left pill: 12 px padding, buttons with 8 px between their visible circles.
    const LEFT_PAD: f64 = 12.0;
    const BUTTON_GAP: f64 = 8.0;
    /// Right pill: 30 (star button) + 14 + 15 (shield) + 14 + 15 (private window) + 14 + 19 (download) + 14 + 15 (menu) + 14 plus its 1 px border (mirrored in `ui/shell.slint`).
    const RIGHT_WIDTH: f64 = 166.0;
    /// Gap between the island and the round new-tab pill.
    const ROUND_GAP: f64 = 6.0;
    /// Navigation pill (back, forward, reload, fit to screen): 132 px wide,
    /// 6 px right of the left pill (mirrored by `NAV_W` and `NAV_GAP` in
    /// `groups.rs` and in `ui/shell.slint`).
    const NAV_WIDTH: f64 = 132.0;
    const NAV_GAP: f64 = 6.0;

    /// What the native views show.
    pub struct Look {
        pub palette: Palette,
        pub dark: bool,
        pub mode: ModeChoice,
        /// macOS "Reduce Transparency": opaque `glass-solid` instead of blur.
        pub reduce_transparency: bool,
        /// `appearance.band_motion`: the user lets the band background drift. Reduce Motion,
        /// Low Power Mode and window visibility are read natively ([`band_motion_on`]).
        pub band_motion: bool,
    }

    struct Glass {
        view: Retained<NSVisualEffectView>,
        tint: Retained<NSBox>,
    }

    /// Names one window's native views (the address of its `NSWindow`).
    pub type WindowKey = usize;

    fn window_key(window: &NSWindow) -> WindowKey {
        std::ptr::from_ref(window) as usize
    }

    struct Chrome {
        /// A private window leaves room for the "Private" marker left of the navigation pill.
        private: bool,
        window: Retained<NSWindow>,
        frame_view: Retained<NSView>,
        backdrop: Retained<NSBox>,
        base: Retained<NSBox>,
        blob_1: Retained<NSImageView>,
        blob_2: Retained<NSImageView>,
        motion: Rc<Motion>,
        nav: Glass,
        pinned: Glass,
        island: Glass,
        new_tab: Glass,
        right: Glass,
        left: Glass,
    }

    thread_local! {
        static CHROME: RefCell<HashMap<WindowKey, Chrome>> = RefCell::new(HashMap::new());
    }

    fn ns_color(c: Rgba) -> Retained<NSColor> {
        NSColor::colorWithSRGBRed_green_blue_alpha(
            f64::from(c.r) / 255.0,
            f64::from(c.g) / 255.0,
            f64::from(c.b) / 255.0,
            f64::from(c.a),
        )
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
    fn pin_top(
        parent: &NSView,
        horizontal: NSAutoresizingMaskOptions,
    ) -> NSAutoresizingMaskOptions {
        horizontal
            | if parent.isFlipped() {
                NSAutoresizingMaskOptions::ViewMaxYMargin
            } else {
                NSAutoresizingMaskOptions::ViewMinYMargin
            }
    }

    /// Rounds the view's own backing layer and clips to it.
    fn round_layer(view: &NSView, radius: f64) {
        view.setWantsLayer(true);
        // SAFETY: `layer` is the view's own backing CALayer (after setWantsLayer);
        // the selectors exist on CALayer and take CGFloat (f64) and BOOL; main thread.
        unsafe {
            let layer: Option<Retained<AnyObject>> = msg_send![view, layer];
            if let Some(layer) = layer {
                let _: () = msg_send![&layer, setCornerRadius: radius];
                let _: () = msg_send![&layer, setMasksToBounds: true];
            }
        }
    }

    /// A rounded glass view: blur of what is below it in the window, a tint
    /// and a 1 px border (`tokens.md` glass, glass-border).
    fn glass(mtm: MainThreadMarker, frame: NSRect, radius: f64) -> Glass {
        let view = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), frame);
        view.setBlendingMode(NSVisualEffectBlendingMode::WithinWindow);
        view.setState(NSVisualEffectState::Active);
        round_layer(&view, radius);
        let bounds = NSRect::new(NSPoint::new(0.0, 0.0), frame.size);
        let tint = NSBox::initWithFrame(NSBox::alloc(mtm), bounds);
        tint.setBoxType(NSBoxType::Custom);
        tint.setTitlePosition(NSTitlePosition::NoTitle);
        tint.setBorderWidth(1.0);
        tint.setCornerRadius(radius);
        tint.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        view.addSubview(&tint);
        Glass { view, tint }
    }

    fn paint_glass(g: &Glass, look: &Look) {
        let p = &look.palette;
        g.view.setMaterial(if look.dark {
            NSVisualEffectMaterial::HUDWindow
        } else {
            NSVisualEffectMaterial::Popover
        });
        // Reduce Transparency: an opaque fill hides the blur completely.
        let fill = if look.reduce_transparency {
            p.glass_solid
        } else {
            p.glass
        };
        g.tint.setFillColor(&ns_color(fill));
        g.tint.setBorderColor(&ns_color(p.glass_border));
    }

    /// A soft light blob: a radial gradient from the color to transparent,
    /// stretched over the view (the "band-blob" tokens).
    fn blob_image(color: Rgba) -> Retained<NSImage> {
        let start = ns_color(color);
        let end = ns_color(color.with_alpha(0.0));
        let block = RcBlock::new(move |rect: NSRect| -> Bool {
            let gradient =
                NSGradient::initWithStartingColor_endingColor(NSGradient::alloc(), &start, &end);
            if let Some(gradient) = gradient {
                gradient.drawInRect_relativeCenterPosition(rect, NSPoint::new(0.0, 0.0));
            }
            Bool::YES
        });
        NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(256.0, 64.0), false, &block)
    }

    fn blob_view(
        mtm: MainThreadMarker,
        band: &NSView,
        x_fraction: f64,
        centre_y: f64,
    ) -> Retained<NSImageView> {
        // The mockup's `radial-gradient(40% 60% at ...)` on a box 180 % of the
        // band: radii 0.72 W and 1.08 H. The flexible left, width and right
        // margins keep these proportions when the window is resized.
        let w = band.bounds().size.width;
        let (rx, ry) = (0.72 * w, 1.08 * BAND_HEIGHT);
        let frame = frame_from_top(band, x_fraction * w - rx, centre_y - ry, 2.0 * rx, 2.0 * ry);
        let view = NSImageView::initWithFrame(NSImageView::alloc(mtm), frame);
        view.setImageScaling(NSImageScaling::ScaleAxesIndependently);
        view.setEditable(false);
        // Layer-backed, so the drift can run as a layer animation.
        view.setWantsLayer(true);
        view.setAutoresizingMask(pin_top(
            band,
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewMinXMargin
                | NSAutoresizingMaskOptions::ViewMaxXMargin,
        ));
        view
    }

    /// Period of one drift leg, as in the mockup (`@keyframes drift`, 14 s).
    const DRIFT_SECONDS: f64 = 14.0;
    /// Drift distance as a part of the blob's own size, and its turn in degrees (the mockup's
    /// `translate(-6%,-4%)` to `translate(6%,4%)` and 8 degrees, here centred on the rest).
    const DRIFT_X: f64 = 0.06;
    const DRIFT_Y: f64 = 0.04;
    const DRIFT_TURN_DEGREES: f64 = 4.0;
    const DRIFT_KEY: &str = "tower.band.drift";

    /// macOS "Low Power Mode".
    fn low_power_mode() -> bool {
        NSProcessInfo::processInfo().isLowPowerModeEnabled()
    }

    /// One window's band animation: starts and stops the blobs' drift.
    struct Motion {
        window: Retained<NSWindow>,
        blobs: [Retained<NSImageView>; 2],
        /// `appearance.band_motion`.
        setting: Cell<bool>,
        /// The blob size (width, height) the running animation was made for; `None` while
        /// the blobs rest.
        running: Cell<Option<(f64, f64)>>,
    }

    impl Motion {
        /// Decides again (see [`band_motion_on`]) and starts, restarts for a new size, or
        /// stops the drift. Main thread.
        fn sync(&self) {
            let visible = self
                .window
                .occlusionState()
                .contains(NSWindowOcclusionState::Visible);
            let on = band_motion_on(
                self.setting.get(),
                reduce_motion(),
                low_power_mode(),
                visible,
            );
            let size = self.blobs[0].frame().size;
            match (on, self.running.get()) {
                (false, Some(_)) => self.stop(),
                (true, None) => self.start(size),
                (true, Some((w, h)))
                    if ((size.width - w).abs() > 0.5 || (size.height - h).abs() > 0.5)
                        && !self.window.inLiveResize() =>
                {
                    self.start(size);
                }
                _ => {}
            }
        }

        fn start(&self, size: NSSize) {
            for blob in &self.blobs {
                // SAFETY: `layer` is the view's own backing CALayer (set up by
                // `blob_view`); the animation is made by `drift_animation` for CALayer's
                // `addAnimation:forKey:` / `removeAnimationForKey:`; main thread.
                unsafe {
                    let layer: Option<Retained<AnyObject>> = msg_send![&**blob, layer];
                    if let Some(layer) = layer {
                        let key = NSString::from_str(DRIFT_KEY);
                        let _: () = msg_send![&layer, removeAnimationForKey: &*key];
                        let group = drift_animation(size.width, size.height);
                        let _: () = msg_send![&layer, addAnimation: &*group, forKey: &*key];
                    }
                }
            }
            self.running.set(Some((size.width, size.height)));
        }

        fn stop(&self) {
            for blob in &self.blobs {
                // SAFETY: as in `start`.
                unsafe {
                    let layer: Option<Retained<AnyObject>> = msg_send![&**blob, layer];
                    if let Some(layer) = layer {
                        let key = NSString::from_str(DRIFT_KEY);
                        let _: () = msg_send![&layer, removeAnimationForKey: &*key];
                    }
                }
            }
            self.running.set(None);
        }
    }

    /// The mockup's drift as one Core Animation group on a blob layer: x, y and turn move
    /// from one end to the other and back, ease-in-out, endlessly. It starts half way (the
    /// rest place), so starting and resuming does not jump.
    ///
    /// # Safety
    /// Calls CALayer animation classes through the Objective-C runtime; main thread.
    unsafe fn drift_animation(width: f64, height: f64) -> Retained<AnyObject> {
        // SAFETY (whole body): selectors and argument types are those of
        // CAMediaTimingFunction, CABasicAnimation and CAAnimationGroup (CGFloat = f64,
        // float = f32, BOOL, CFTimeInterval = f64); every object is retained.
        unsafe {
            // `kCAMediaTimingFunctionEaseInEaseOut` is the string "easeInEaseOut" (CSS
            // ease-in-out, cubic-bezier(.42, 0, .58, 1)).
            let timing: Retained<AnyObject> = msg_send![
                class!(CAMediaTimingFunction),
                functionWithName: &*NSString::from_str("easeInEaseOut")
            ];
            let leg = |path: &str, amount: f64| -> Retained<AnyObject> {
                let leg: Retained<AnyObject> = msg_send![
                    class!(CABasicAnimation),
                    animationWithKeyPath: &*NSString::from_str(path)
                ];
                let from = NSNumber::numberWithDouble(-amount);
                let to = NSNumber::numberWithDouble(amount);
                let _: () = msg_send![&leg, setFromValue: &*from];
                let _: () = msg_send![&leg, setToValue: &*to];
                let _: () = msg_send![&leg, setTimingFunction: &*timing];
                let _: () = msg_send![&leg, setDuration: DRIFT_SECONDS];
                leg
            };
            let legs = NSArray::from_retained_slice(&[
                leg("transform.translation.x", DRIFT_X * width),
                leg("transform.translation.y", DRIFT_Y * height),
                leg("transform.rotation.z", DRIFT_TURN_DEGREES.to_radians()),
            ]);
            let group: Retained<AnyObject> = msg_send![class!(CAAnimationGroup), animation];
            let _: () = msg_send![&group, setAnimations: &*legs];
            let _: () = msg_send![&group, setDuration: DRIFT_SECONDS];
            let _: () = msg_send![&group, setAutoreverses: true];
            let _: () = msg_send![&group, setRepeatCount: f32::INFINITY];
            let _: () = msg_send![&group, setTimeOffset: DRIFT_SECONDS / 2.0];
            group
        }
    }

    /// Re-decides the drift when the window's visibility, the power state or its size
    /// changes. The observers live for the process lifetime (like the other window ones).
    fn watch_motion(motion: &Rc<Motion>) {
        let weak: Weak<Motion> = Rc::downgrade(motion);
        let block = RcBlock::new(move |_n: NonNull<NSNotification>| {
            if let Some(m) = weak.upgrade() {
                m.sync();
            }
        });
        let center = NSNotificationCenter::defaultCenter();
        // SAFETY: the block runs on the main thread and only touches the `Motion` it holds
        // weakly; the notification names are valid constants.
        let observers = unsafe {
            let window_names = [
                NSWindowDidChangeOcclusionStateNotification,
                NSWindowDidResizeNotification,
                NSWindowDidEndLiveResizeNotification,
                NSWindowDidEnterFullScreenNotification,
                NSWindowDidExitFullScreenNotification,
            ]
            .map(|name| {
                center.addObserverForName_object_queue_usingBlock(
                    Some(name),
                    Some(&motion.window),
                    None,
                    &block,
                )
            });
            let power = center.addObserverForName_object_queue_usingBlock(
                Some(NSProcessInfoPowerStateDidChangeNotification),
                None,
                None,
                &block,
            );
            (window_names, power)
        };
        std::mem::forget(observers);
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

    /// Left edge of the navigation pill: right of the left pill (and of the
    /// "Private" marker in a private window).
    fn nav_x_of(window: &NSWindow, private: bool) -> f64 {
        let (x, w) = left_pill_extent(window);
        let marker = if private {
            ui_shell::ui::PRIVATE_MARKER_SPACE
        } else {
            0.0
        };
        x + w + NAV_GAP + marker
    }

    /// Left edge of the navigation pill in points; the Slint surface places
    /// its buttons there. `None` for an unknown window or off the main thread.
    pub fn nav_pill_x(key: WindowKey) -> Option<f64> {
        MainThreadMarker::new()?;
        CHROME.with(|c| {
            c.borrow()
                .get(&key)
                .map(|chrome| nav_x_of(&chrome.window, chrome.private))
        })
    }

    /// Moves the three window buttons into the left pill, vertically centred
    /// in the band. AppKit puts them back on its own layout passes, so this
    /// runs again after resizes and full-screen changes.
    fn place_buttons(window: &NSWindow, frame_view: &NSView) {
        let (pill_x, _) = left_pill_extent(window);
        let mut x = pill_x + LEFT_PAD;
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
            // SAFETY: plain getter on a live view; main thread.
            if let Some(parent) = unsafe { button.superview() } {
                let origin = parent.convertPoint_fromView(wanted.origin, Some(frame_view));
                button.setFrameOrigin(origin);
            }
            x += size.width + BUTTON_GAP - 2.0;
        }
        grow_button_ancestors(window, frame_view);
        if std::env::var_os("TOWER_CEF_DEBUG").is_some() {
            log_button_hits(window, frame_view);
        }
    }

    /// Smallest rectangle `(x, y, width, height)` that holds both `a` and `b`.
    fn union_rect(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> (f64, f64, f64, f64) {
        let x = a.0.min(b.0);
        let y = a.1.min(b.1);
        let right = (a.0 + a.2).max(b.0 + b.2);
        let top = (a.1 + a.3).max(b.1 + b.3);
        (x, y, right - x, top - y)
    }

    #[cfg(test)]
    mod button_geometry_tests {
        use super::union_rect;

        #[test]
        fn union_grows_a_short_title_bar_to_hold_a_lower_button() {
            // Title bar 28 pt tall at the top of a 760 pt window (y 732..760);
            // button frame 16 pt tall whose bottom is 9 pt below the bar.
            let bar = (0.0, 732.0, 1100.0, 28.0);
            let button = (22.0, 723.0, 14.0, 16.0);
            let grown = union_rect(bar, button);
            assert_eq!(grown, (0.0, 723.0, 1100.0, 37.0));
            // The button centre is inside the grown rectangle.
            let (cx, cy) = (button.0 + button.2 / 2.0, button.1 + button.3 / 2.0);
            assert!(cx >= grown.0 && cx <= grown.0 + grown.2);
            assert!(cy >= grown.1 && cy <= grown.1 + grown.3);
        }

        #[test]
        fn union_keeps_a_rectangle_that_already_holds_the_button() {
            let bar = (0.0, 700.0, 1100.0, 60.0);
            let button = (22.0, 723.0, 14.0, 16.0);
            assert_eq!(union_rect(bar, button), bar);
        }
    }

    fn rect_tuple(r: NSRect) -> (f64, f64, f64, f64) {
        (r.origin.x, r.origin.y, r.size.width, r.size.height)
    }

    /// The title bar views are only 28 pt tall, but the buttons sit centred in
    /// the 38 pt pill, so their lower part lies outside those views and a click
    /// there never reaches them (hit testing stops at a superview whose bounds
    /// do not hold the point). Grows every view between a button and the frame
    /// view just enough to hold all three buttons. The grown views pass clicks
    /// outside the buttons on to the Slint surface (the title bar views already
    /// did for their 28 pt), so nothing else changes.
    fn grow_button_ancestors(window: &NSWindow, frame_view: &NSView) {
        let buttons: Vec<_> = [
            NSWindowButton::CloseButton,
            NSWindowButton::MiniaturizeButton,
            NSWindowButton::ZoomButton,
        ]
        .into_iter()
        .filter_map(|kind| window.standardWindowButton(kind))
        .collect();
        let Some(first) = buttons.first() else {
            return;
        };
        // Ancestors, outermost first, so a grown container is in place before
        // the view inside it is measured.
        let mut chain = Vec::new();
        // SAFETY: plain getter on a live view; main thread.
        let mut view = unsafe { first.superview() };
        while let Some(v) = view {
            if std::ptr::eq(&*v, frame_view) {
                break;
            }
            // SAFETY: plain getter on a live view; main thread.
            view = unsafe { v.superview() };
            chain.push(v);
        }
        for v in chain.iter().rev() {
            let mut need = rect_tuple(v.convertRect_toView(v.bounds(), Some(frame_view)));
            for b in &buttons {
                need = union_rect(
                    need,
                    rect_tuple(b.convertRect_toView(b.bounds(), Some(frame_view))),
                );
            }
            let now = rect_tuple(v.convertRect_toView(v.bounds(), Some(frame_view)));
            if need == now {
                continue;
            }
            // SAFETY: plain getter on a live view; main thread.
            if let Some(parent) = unsafe { v.superview() } {
                let r = parent.convertRect_fromView(
                    NSRect::new(NSPoint::new(need.0, need.1), NSSize::new(need.2, need.3)),
                    Some(frame_view),
                );
                v.setFrame(r);
            }
        }
    }

    /// Debug only (`TOWER_CEF_DEBUG`): per window button, its frame in window
    /// coordinates, its superview class and the class of the view the theme
    /// frame's hit test returns at the button centre.
    fn log_button_hits(window: &NSWindow, frame_view: &NSView) {
        // Probe: a point in the title bar band, away from the buttons.
        let probe = NSPoint::new(
            frame_view.bounds().size.width / 2.0,
            frame_view.bounds().size.height - 5.0,
        );
        println!(
            "chrome: probe title bar band hit={}",
            frame_view.hitTest(probe).map_or_else(
                || "nil".to_string(),
                |h| h.class().name().to_string_lossy().into_owned()
            )
        );
        for (name, kind) in [
            ("close", NSWindowButton::CloseButton),
            ("minimize", NSWindowButton::MiniaturizeButton),
            ("zoom", NSWindowButton::ZoomButton),
        ] {
            let Some(button) = window.standardWindowButton(kind) else {
                continue;
            };
            let frame = button.convertRect_toView(button.bounds(), Some(frame_view));
            let centre = NSPoint::new(
                frame.origin.x + frame.size.width / 2.0,
                frame.origin.y + frame.size.height / 2.0,
            );
            // SAFETY: plain getter on a live view; main thread.
            let parent = unsafe { button.superview() };
            let parent_info = parent.map_or_else(
                || "none".to_string(),
                |p| {
                    let f = p.convertRect_toView(p.bounds(), Some(frame_view));
                    format!(
                        "{} frame=({:.0},{:.0} {:.0}x{:.0})",
                        p.class().name().to_string_lossy(),
                        f.origin.x,
                        f.origin.y,
                        f.size.width,
                        f.size.height
                    )
                },
            );
            let hit = frame_view.hitTest(centre);
            let (hit_class, is_button) = hit.map_or_else(
                || ("nil".to_string(), false),
                |h| {
                    let mut ok = false;
                    let mut v = Some(h.clone());
                    while let Some(cur) = v {
                        if std::ptr::eq(&*cur, &***button) {
                            ok = true;
                            break;
                        }
                        // SAFETY: plain getter on a live view; main thread.
                        v = unsafe { cur.superview() };
                    }
                    (h.class().name().to_string_lossy().into_owned(), ok)
                },
            );
            println!(
                "chrome: button {name} window-frame=({:.0},{:.0} {:.0}x{:.0}) superview={parent_info} hit={hit_class} hits_button={is_button}",
                frame.origin.x, frame.origin.y, frame.size.width, frame.size.height
            );
        }
    }

    /// Installs the band, the glass views and the left pill. `content` is the
    /// window's content view (winit's view). Returns the key of the window's
    /// views, or `None` (and changes nothing) when not called on the main
    /// thread or the view has no window.
    pub fn install(
        content: &NSView,
        look: &Look,
        island_x: f64,
        island_w: f64,
        private: bool,
    ) -> Option<WindowKey> {
        let Some(mtm) = MainThreadMarker::new() else {
            println!("chrome: not on main thread");
            return None;
        };
        let Some(window) = content.window() else {
            println!("chrome: view has no window");
            return None;
        };
        // SAFETY: plain getter on a live view; main thread.
        let Some(frame_view) = (unsafe { content.superview() }) else {
            println!("chrome: content view has no superview");
            return None;
        };

        // No visible title bar; the content runs under it.
        window.setStyleMask(window.styleMask() | NSWindowStyleMask::FullSizeContentView);
        window.setTitlebarAppearsTransparent(true);
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        let width = frame_view.bounds().size.width;

        // Backdrop: the band's base color behind the whole page area, so the
        // rounded corners of the page view (`PAGE_RADIUS`) show the band color,
        // not the transparent window.
        let backdrop = NSBox::initWithFrame(
            NSBox::alloc(mtm),
            frame_from_top(
                &frame_view,
                0.0,
                0.0,
                width,
                frame_view.bounds().size.height,
            ),
        );
        backdrop.setBoxType(NSBoxType::Custom);
        backdrop.setTitlePosition(NSTitlePosition::NoTitle);
        backdrop.setBorderWidth(0.0);
        backdrop.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        frame_view.addSubview_positioned_relativeTo(
            &backdrop,
            NSWindowOrderingMode::Below,
            Some(content),
        );

        // Band: a clipping container with the base color and the two blobs.
        let band = NSView::initWithFrame(
            NSView::alloc(mtm),
            frame_from_top(&frame_view, 0.0, 0.0, width, BAND_HEIGHT),
        );
        band.setAutoresizingMask(pin_top(
            &frame_view,
            NSAutoresizingMaskOptions::ViewWidthSizable,
        ));
        round_layer(&band, 0.0);
        let base = NSBox::initWithFrame(NSBox::alloc(mtm), band.bounds());
        base.setBoxType(NSBoxType::Custom);
        base.setTitlePosition(NSTitlePosition::NoTitle);
        base.setBorderWidth(0.0);
        base.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        band.addSubview(&base);
        let blob_1 = blob_view(mtm, &band, 0.104, 0.41 * BAND_HEIGHT);
        let blob_2 = blob_view(mtm, &band, 0.896, 0.59 * BAND_HEIGHT);
        band.addSubview(&blob_1);
        band.addSubview(&blob_2);
        frame_view.addSubview_positioned_relativeTo(
            &band,
            NSWindowOrderingMode::Below,
            Some(content),
        );

        // Glass under the Slint surface.
        let make_below = |x: f64, w: f64, right_pinned: bool| {
            let g = glass(
                mtm,
                frame_from_top(&frame_view, x, PILL_TOP, w, PILL_HEIGHT),
                PILL_RADIUS,
            );
            g.view.setAutoresizingMask(pin_top(
                &frame_view,
                if right_pinned {
                    NSAutoresizingMaskOptions::ViewMinXMargin
                } else {
                    NSAutoresizingMaskOptions::ViewMaxXMargin
                },
            ));
            frame_view.addSubview_positioned_relativeTo(
                &g.view,
                NSWindowOrderingMode::Below,
                Some(content),
            );
            g
        };
        let nav = make_below(nav_x_of(&window, private), NAV_WIDTH, false);
        // The pinned-tabs pill (right of the navigation pill) starts hidden;
        // `set_island` places and shows it while a tab is pinned.
        let pinned = make_below(
            nav_x_of(&window, private) + NAV_WIDTH + NAV_GAP,
            PILL_HEIGHT,
            false,
        );
        pinned.view.setHidden(true);
        let island = make_below(island_x, island_w, false);
        let new_tab = make_below(island_x + island_w + ROUND_GAP, PILL_HEIGHT, false);
        let right = make_below(width - WINDOW_EDGE - RIGHT_WIDTH, RIGHT_WIDTH, true);

        // Left pill ABOVE the Slint surface, below the title bar container
        // that holds the window buttons.
        let (pill_x, pill_w) = left_pill_extent(&window);
        let left = glass(
            mtm,
            frame_from_top(&frame_view, pill_x, PILL_TOP, pill_w, PILL_HEIGHT),
            PILL_RADIUS,
        );
        left.view.setAutoresizingMask(pin_top(
            &frame_view,
            NSAutoresizingMaskOptions::ViewMaxXMargin,
        ));
        frame_view.addSubview_positioned_relativeTo(
            &left.view,
            NSWindowOrderingMode::Above,
            Some(content),
        );
        place_buttons(&window, &frame_view);

        // Re-place the buttons after every resize and full-screen change; in
        // full screen the title bar (and the buttons) are gone, so the pill hides.
        {
            let (w, fv, pill) = (window.clone(), frame_view.clone(), left.view.clone());
            let block = RcBlock::new(move |_n: NonNull<NSNotification>| {
                let full = w.styleMask().contains(NSWindowStyleMask::FullScreen);
                // A page in full screen hides the whole top bar, also while
                // the window is not in macOS full screen (yet / any more).
                pill.setHidden(full || page_is_fullscreen(window_key(&w)));
                if !full {
                    place_buttons(&w, &fv);
                }
            });
            let center = NSNotificationCenter::defaultCenter();
            // SAFETY: the block runs on the main thread (the posting thread of
            // window notifications) and only touches views kept alive by the
            // clones above; the notification names are valid constants.
            let observers = unsafe {
                [
                    NSWindowDidResizeNotification,
                    NSWindowDidEndLiveResizeNotification,
                    NSWindowDidBecomeKeyNotification,
                    NSWindowDidEnterFullScreenNotification,
                    NSWindowDidExitFullScreenNotification,
                ]
                .map(|name| {
                    center.addObserverForName_object_queue_usingBlock(
                        Some(name),
                        Some(&window),
                        None,
                        &block,
                    )
                })
            };
            // The observers live for the process lifetime.
            std::mem::forget(observers);
            // AppKit lays the buttons out again shortly after the window
            // appears; put them back a few times during start-up.
            for seconds in [0.2, 0.6, 1.5] {
                let (w, fv) = (window.clone(), frame_view.clone());
                let again = RcBlock::new(move |_t: NonNull<NSTimer>| place_buttons(&w, &fv));
                // SAFETY: the timer copies the block and is added to the main
                // run loop, where install runs.
                unsafe {
                    let timer =
                        NSTimer::timerWithTimeInterval_repeats_block(seconds, false, &again);
                    NSRunLoop::currentRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
                }
            }
        }

        let motion = Rc::new(Motion {
            window: window.clone(),
            blobs: [blob_1.clone(), blob_2.clone()],
            setting: Cell::new(look.band_motion),
            running: Cell::new(None),
        });
        watch_motion(&motion);

        let key = window_key(&window);
        let chrome = Chrome {
            private,
            window,
            frame_view,
            backdrop,
            base,
            blob_1,
            blob_2,
            motion,
            nav,
            pinned,
            island,
            new_tab,
            right,
            left,
        };
        paint(&chrome, look);
        CHROME.with(|c| c.borrow_mut().insert(key, chrome));
        Some(key)
    }

    fn paint(c: &Chrome, look: &Look) {
        let p = &look.palette;
        c.base.setFillColor(&ns_color(p.band));
        c.backdrop.setFillColor(&ns_color(p.band));
        c.blob_1.setImage(Some(&blob_image(p.band_blob_1)));
        c.blob_2.setImage(Some(&blob_image(p.band_blob_2)));
        c.motion.setting.set(look.band_motion);
        c.motion.sync();
        for g in [&c.nav, &c.pinned, &c.island, &c.new_tab, &c.right, &c.left] {
            paint_glass(g, look);
        }
        // The window's look: light/dark forced by the setting, else the system's.
        let name = match look.mode {
            ModeChoice::Auto => None,
            ModeChoice::Light => Some(appearance_name(false)),
            ModeChoice::Dark => Some(appearance_name(true)),
        };
        let appearance = name.and_then(NSAppearance::appearanceNamed);
        c.window.setAppearance(appearance.as_deref());
    }

    fn appearance_name(dark: bool) -> &'static objc2_foundation::NSString {
        // SAFETY: AppKit's constant strings, valid for the process lifetime.
        unsafe {
            if dark {
                NSAppearanceNameDarkAqua
            } else {
                NSAppearanceNameAqua
            }
        }
    }

    /// Applies colors, glass material and the window's light/dark look to the
    /// views (and the suggestion panel) of one window. Does nothing for an
    /// unknown window or off the main thread.
    pub fn apply(key: WindowKey, look: &Look) {
        if MainThreadMarker::new().is_none() {
            return;
        }
        CHROME.with(|c| {
            if let Some(chrome) = c.borrow().get(&key) {
                paint(chrome, look);
            }
        });
        PANEL.with(|p| {
            if let Some(host) = p.borrow().get(&key) {
                paint_panel(&host.glass, look);
            }
        });
        POP.with(|p| {
            if let Some(host) = p.borrow().get(&key) {
                paint_panel(&host.glass, look);
            }
        });
    }

    /// The island is at `x` (left edge) with width `w`, in points: the island
    /// glass and the two round pills follow. The pinned-tabs pill is at
    /// `pinned_x` with width `pinned_w`; a width of 0 hides it.
    pub fn set_island(key: WindowKey, x: f64, w: f64, pinned_x: f64, pinned_w: f64) {
        if MainThreadMarker::new().is_none() {
            return;
        }
        CHROME.with(|c| {
            if let Some(chrome) = c.borrow().get(&key) {
                let fv = &chrome.frame_view;
                let set = |g: &Glass, x: f64, w: f64| {
                    g.view
                        .setFrame(frame_from_top(fv, x, PILL_TOP, w, PILL_HEIGHT));
                };
                set(&chrome.island, x, w);
                set(&chrome.new_tab, x + w + ROUND_GAP, PILL_HEIGHT);
                if !page_is_fullscreen(key) {
                    chrome.pinned.view.setHidden(pinned_w <= 0.0);
                }
                if pinned_w > 0.0 {
                    set(&chrome.pinned, pinned_x, pinned_w);
                }
            }
        });
    }

    /// Starts moving the window with the mouse, for the mouse-down that is
    /// being handled right now (the empty band acts as a title bar). The
    /// window is the one the event belongs to.
    pub fn begin_window_drag() {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let Some(event) = NSApplication::sharedApplication(mtm).currentEvent() else {
            return;
        };
        if let Some(window) = event.window(mtm) {
            window.performWindowDragWithEvent(&event);
        }
    }

    /// Whether macOS currently shows the dark appearance (false when unknown).
    pub fn system_is_dark() -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let appearance = NSApplication::sharedApplication(mtm).effectiveAppearance();
        // SAFETY: AppKit's constant strings, valid for the process lifetime.
        let names =
            unsafe { NSArray::from_slice(&[NSAppearanceNameAqua, NSAppearanceNameDarkAqua]) };
        appearance
            .bestMatchFromAppearancesWithNames(&names)
            .is_some_and(|m| m.isEqualToString(appearance_name(true)))
    }

    /// macOS "Reduce Transparency".
    pub fn reduce_transparency() -> bool {
        MainThreadMarker::new().is_some()
            && NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceTransparency()
    }

    /// Stops macOS from merging our windows into one native tabbed window (a second
    /// window would otherwise show a system tab bar titled with the window title).
    /// Call before the first window is created; main thread only.
    pub fn disable_window_tabbing() {
        if let Some(mtm) = MainThreadMarker::new() {
            NSWindow::setAllowsAutomaticWindowTabbing(false, mtm);
        }
    }

    /// macOS "Reduce Motion".
    pub fn reduce_motion() -> bool {
        MainThreadMarker::new().is_some()
            && NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
    }

    /// Corner radius of the suggestion panel (`tokens.md` section 3).
    const PANEL_RADIUS: f64 = 22.0;

    /// What the suggestion panel's native host reports (all on the main thread).
    pub struct PanelEvents {
        /// A click on row `n`.
        pub click: Box<dyn Fn(usize)>,
        /// The pointer moved onto row `n`, or off the rows.
        pub hover: Box<dyn Fn(Option<usize>)>,
        /// A click on the page while the panel shows (outside the panel).
        pub outside: Box<dyn Fn()>,
    }

    /// State the event monitor and the resize observers share.
    struct PanelShared {
        parent: Retained<NSWindow>,
        /// The main window's content view (winit's view, covers the window).
        content: Retained<NSView>,
        child: Retained<NSWindow>,
        /// Rows showing; 0 means hidden.
        rows: Cell<usize>,
        hover: Cell<Option<usize>>,
        /// The mouse-down that a row swallowed has its mouse-up (and drags) swallowed too.
        swallow_up: Cell<bool>,
        /// The row a swallowed mouse-down started on; a click needs the mouse-up on the same row.
        pressed: Cell<Option<usize>>,
        events: PanelEvents,
    }

    struct PanelHost {
        shared: Rc<PanelShared>,
        glass: Glass,
    }

    thread_local! {
        static PANEL: RefCell<HashMap<WindowKey, PanelHost>> = RefCell::new(HashMap::new());
    }

    fn paint_panel(g: &Glass, look: &Look) {
        let p = &look.palette;
        g.view.setMaterial(if look.dark {
            NSVisualEffectMaterial::HUDWindow
        } else {
            NSVisualEffectMaterial::Popover
        });
        let fill = if look.reduce_transparency {
            p.glass_solid
        } else {
            p.pop
        };
        g.tint.setFillColor(&ns_color(fill));
        g.tint.setBorderColor(&ns_color(p.pop_border));
    }

    /// Where the panel is in screen coordinates for `rows` rows: centred in
    /// the main window's content, `layout::TOP` below its top edge.
    fn panel_frame(shared: &PanelShared, rows: usize) -> NSRect {
        let bounds = shared.content.bounds();
        let in_window = shared.content.convertRect_toView(bounds, None);
        let screen = shared.parent.convertRectToScreen(in_window);
        let (w, h) = (layout::width(screen.size.width), layout::height(rows));
        let x = screen.origin.x + layout::left(screen.size.width);
        let top = screen.origin.y + screen.size.height - layout::TOP;
        NSRect::new(NSPoint::new(x, top - h), NSSize::new(w, h))
    }

    fn reposition(shared: &PanelShared) {
        let rows = shared.rows.get();
        if rows > 0 {
            shared
                .child
                .setFrame_display(panel_frame(shared, rows), true);
            shared.child.invalidateShadow();
        }
    }

    /// Shows the panel with `rows` rows (0 hides it). The first rows attach the
    /// panel window as a child above the main window and order it in (never
    /// key; if it still became key while the app is active, the main window
    /// gets the keyboard back); hiding detaches it and orders it out.
    pub fn panel_set(key: WindowKey, rows: usize) {
        if MainThreadMarker::new().is_none() {
            return;
        }
        PANEL.with(|p| {
            let Some(host) = p.borrow().get(&key).map(|h| h.shared.clone()) else {
                return;
            };
            let before = host.rows.get();
            host.rows.set(rows);
            if rows == 0 {
                if before != 0 {
                    host.parent.removeChildWindow(&host.child);
                    host.child.orderOut(None);
                    host.child.setIgnoresMouseEvents(true);
                    host.hover.set(None);
                    host.swallow_up.set(false);
                    host.pressed.set(None);
                }
            } else {
                if before == 0 {
                    // SAFETY: both are live windows of this application; main thread.
                    unsafe {
                        host.parent
                            .addChildWindow_ordered(&host.child, NSWindowOrderingMode::Above)
                    };
                    host.child.setAlphaValue(1.0);
                }
                reposition(&host);
                if before == 0 {
                    host.child.orderFront(None);
                    // The panel never takes the keyboard from the address field.
                    if let Some(mtm) = MainThreadMarker::new()
                        && host.child.isKeyWindow()
                        && NSApplication::sharedApplication(mtm).isActive()
                    {
                        host.parent.makeKeyWindow();
                    }
                }
            }
        });
    }

    /// Sets a panel window's opacity, over `over` (zero: at once, ending a running fade).
    fn window_alpha(child: &Retained<NSWindow>, alpha: f64, over: std::time::Duration) {
        let child = child.clone();
        let changes = RcBlock::new(move |context: NonNull<NSAnimationContext>| {
            // SAFETY: AppKit passes the live current context for this call.
            unsafe { context.as_ref() }.setDuration(over.as_secs_f64());
            child.animator().setAlphaValue(alpha);
        });
        NSAnimationContext::runAnimationGroup_completionHandler(&changes, None);
    }

    /// Fades the suggestion panel's window while it shows rows (glass and content together).
    pub fn panel_fade(key: WindowKey, fade: panels::PopFade) {
        if MainThreadMarker::new().is_none() {
            return;
        }
        let Some(host) = PANEL.with(|p| p.borrow().get(&key).map(|h| h.shared.clone())) else {
            return;
        };
        if host.rows.get() == 0 {
            return;
        }
        match fade {
            panels::PopFade::Clear => host.child.setAlphaValue(0.0),
            panels::PopFade::In(over) => window_alpha(&host.child, 1.0, over),
            panels::PopFade::Out(over) => window_alpha(&host.child, 0.0, over),
        }
    }

    /// Fades the shown history / downloads panel's window. [`panels::PopFade::Out`] also
    /// takes it out of use: no mouse, no keyboard, no "pointer in the menu"; the next
    /// [`pop_set`] with a panel brings it back, and `None` hides it.
    pub fn pop_fade(key: WindowKey, fade: panels::PopFade) {
        if MainThreadMarker::new().is_none() {
            return;
        }
        let Some(host) = POP.with(|p| p.borrow().get(&key).map(|h| h.shared.clone())) else {
            return;
        };
        if host.shown.get().is_none() {
            return;
        }
        match fade {
            panels::PopFade::Clear => host.child.setAlphaValue(0.0),
            panels::PopFade::In(over) => window_alpha(&host.child, 1.0, over),
            panels::PopFade::Out(over) => {
                host.closing.set(true);
                host.keyboard.set(false);
                host.child.setIgnoresMouseEvents(true);
                if host.child.isKeyWindow() {
                    host.parent.makeKeyWindow();
                }
                window_alpha(&host.child, 0.0, over);
            }
        }
    }

    /// Whether the event monitor swallows `event` (a mouse event on a row of
    /// the panel); also reports clicks, hover and outside clicks.
    fn monitor(shared: &PanelShared, event: &NSEvent) -> bool {
        let rows = shared.rows.get();
        if rows == 0
            || !event
                .window(shared.mtm())
                .is_some_and(|w| w == shared.parent)
        {
            return false;
        }
        let at = shared
            .content
            .convertPoint_fromView(event.locationInWindow(), None);
        let size = shared.content.bounds().size;
        let from_top = if shared.content.isFlipped() {
            at.y
        } else {
            size.height - at.y
        };
        let (panel_w, panel_h) = (layout::width(size.width), layout::height(rows));
        let (x, y) = (at.x - layout::left(size.width), from_top - layout::TOP);
        let inside = x >= 0.0 && x < panel_w && y >= 0.0 && y < panel_h;
        let row = if inside {
            layout::row_at(x, y, panel_w, rows)
        } else {
            None
        };
        let kind = event.r#type();
        if kind == NSEventType::MouseMoved {
            let hovered = row.filter(|_| inside);
            if hovered != shared.hover.get() {
                shared.hover.set(hovered);
                (shared.events.hover)(hovered);
            }
            return inside;
        }
        if kind == NSEventType::LeftMouseDown {
            if inside {
                // Only remembered here: the row opens on the mouse-up.
                shared.swallow_up.set(true);
                shared.pressed.set(row);
                return true;
            }
            if from_top > BAND_HEIGHT {
                (shared.events.outside)();
            }
            return false;
        }
        if kind == NSEventType::LeftMouseUp {
            let pressed = shared.pressed.take();
            let swallowed = shared.swallow_up.replace(false);
            if let Some(row) = release_row(pressed, row) {
                (shared.events.click)(row);
            }
            return swallowed;
        }
        if kind == NSEventType::LeftMouseDragged {
            return shared.swallow_up.get();
        }
        if kind == NSEventType::RightMouseDown || kind == NSEventType::ScrollWheel {
            return inside;
        }
        false
    }

    impl PanelShared {
        fn mtm(&self) -> MainThreadMarker {
            MainThreadMarker::new().expect("panel state lives on the main thread")
        }
    }

    /// Makes `panel_view` (the content view of the panel's own, already shown
    /// window) the overlay host: transparent, glass under it. The window is
    /// hidden (`orderOut`) and NOT attached to the main window until
    /// [`panel_set`] shows rows; nothing is ordered on the main window. Returns false (and changes
    /// nothing) off the main thread, before [`install`], or without a window.
    pub fn panel_install(
        key: WindowKey,
        panel_view: &NSView,
        look: &Look,
        events: PanelEvents,
    ) -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let Some(child) = panel_view.window() else {
            println!("panel: view has no window");
            return false;
        };
        // SAFETY: plain getter on a live view; main thread.
        let Some(frame_view) = (unsafe { panel_view.superview() }) else {
            println!("panel: content view has no superview");
            return false;
        };
        let Some(parent) = CHROME.with(|c| c.borrow().get(&key).map(|c| c.window.clone())) else {
            return false;
        };
        let Some(content) = parent.contentView() else {
            return false;
        };

        child.setOpaque(false);
        child.setBackgroundColor(Some(&NSColor::clearColor()));
        // No window shadow: the glass is not part of the window's own shape, so a
        // shadow would follow the row text instead of the panel.
        child.setHasShadow(false);
        child.setIgnoresMouseEvents(true);
        child.setAlphaValue(1.0);
        child.setCollectionBehavior(NSWindowCollectionBehavior::IgnoresCycle);

        // Native glass under the Slint content: it blurs what is behind the
        // window, the live page included.
        let g = glass(mtm, frame_view.bounds(), PANEL_RADIUS);
        g.view
            .setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        g.view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        frame_view.addSubview_positioned_relativeTo(
            &g.view,
            NSWindowOrderingMode::Below,
            Some(panel_view),
        );
        paint_panel(&g, look);

        // Slint showed the panel window; keep it out of the window list (and
        // detached from the main window) until it has rows.
        child.orderOut(None);
        parent.setAcceptsMouseMovedEvents(true);

        let shared = Rc::new(PanelShared {
            parent: parent.clone(),
            content,
            child,
            rows: Cell::new(0),
            hover: Cell::new(None),
            swallow_up: Cell::new(false),
            pressed: Cell::new(None),
            events,
        });

        // Follow the main window: it moves its children itself, but a resize
        // (or full screen) changes where the centre is.
        {
            let shared = shared.clone();
            let block = RcBlock::new(move |_n: NonNull<NSNotification>| reposition(&shared));
            let center = NSNotificationCenter::defaultCenter();
            // SAFETY: the block runs on the main thread (the posting thread of
            // window notifications) and only touches views and windows kept alive
            // by the clone above; the notification names are valid constants.
            let observers = unsafe {
                [
                    NSWindowDidResizeNotification,
                    NSWindowDidEndLiveResizeNotification,
                    NSWindowDidEnterFullScreenNotification,
                    NSWindowDidExitFullScreenNotification,
                ]
                .map(|name| {
                    center.addObserverForName_object_queue_usingBlock(
                        Some(name),
                        Some(&parent),
                        None,
                        &block,
                    )
                })
            };
            // The observers live for the process lifetime.
            std::mem::forget(observers);
        }

        // Mouse events over the panel's rows: reported by row and kept from the page.
        {
            let shared = shared.clone();
            let handler = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
                // SAFETY: AppKit passes a live event that stays valid for this call.
                let swallowed = monitor(&shared, unsafe { event.as_ref() });
                if swallowed {
                    std::ptr::null_mut()
                } else {
                    event.as_ptr()
                }
            });
            let mask = NSEventMask::LeftMouseDown
                | NSEventMask::LeftMouseUp
                | NSEventMask::LeftMouseDragged
                | NSEventMask::RightMouseDown
                | NSEventMask::MouseMoved
                | NSEventMask::ScrollWheel;
            // SAFETY: the block returns the event it was given or null, as required.
            let token =
                unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &handler) };
            // The monitor lives for the process lifetime.
            std::mem::forget(token);
        }

        PANEL.with(|p| p.borrow_mut().insert(key, PanelHost { shared, glass: g }));
        true
    }

    /// Shows the system "open" chooser for the password CSV file of another
    /// browser (CSV files only, one file, no folders) and returns the chosen
    /// path, or `None` when the user cancels (or off the main thread). It
    /// blocks until the panel closes, like any modal panel.
    pub fn pick_csv_file() -> Option<std::path::PathBuf> {
        let mtm = MainThreadMarker::new()?;
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setCanChooseFiles(true);
        panel.setCanChooseDirectories(false);
        panel.setAllowsMultipleSelection(false);
        panel.setMessage(Some(&NSString::from_str(
            "Choose the CSV file with the passwords exported from your other browser",
        )));
        panel.setPrompt(Some(&NSString::from_str("Import")));
        let types = NSArray::from_retained_slice(&[NSString::from_str("csv")]);
        // `allowedContentTypes` needs the UTType bindings; the file type
        // list is still supported and only narrows what can be chosen.
        #[allow(deprecated)]
        panel.setAllowedFileTypes(Some(&types));
        if panel.runModal() != NSModalResponseOK {
            return None;
        }
        let path = panel.URL()?.path()?;
        Some(std::path::PathBuf::from(path.to_string()))
    }

    /// A native chooser for one folder (the downloads folder); `None` when cancelled. Main thread only.
    pub fn pick_folder() -> Option<std::path::PathBuf> {
        let mtm = MainThreadMarker::new()?;
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setCanChooseFiles(false);
        panel.setCanChooseDirectories(true);
        panel.setCanCreateDirectories(true);
        panel.setAllowsMultipleSelection(false);
        panel.setMessage(Some(&NSString::from_str(
            "Choose the folder downloads are saved in",
        )));
        panel.setPrompt(Some(&NSString::from_str("Choose")));
        if panel.runModal() != NSModalResponseOK {
            return None;
        }
        let path = panel.URL()?.path()?;
        Some(std::path::PathBuf::from(path.to_string()))
    }

    /// The local time zone's offset from UTC in milliseconds (east is positive).
    pub fn utc_offset_ms() -> i64 {
        i64::try_from(NSTimeZone::localTimeZone().secondsFromGMT()).unwrap_or(0) * 1000
    }

    /// Corner radius of the history / downloads panel.
    const POP_RADIUS: f64 = 20.0;

    /// What the history / downloads panel's native host reports (main thread).
    pub struct PopEvents {
        /// A click on the page while the panel shows (outside the panel).
        pub outside: Box<dyn Fn()>,
    }

    struct PopShared {
        parent: Retained<NSWindow>,
        content: Retained<NSView>,
        child: Retained<NSWindow>,
        /// The blur under the panel: the whole window (hidden for the Launchpad, whose
        /// window is the dimmed page area and whose card is opaque).
        glass: Retained<NSVisualEffectView>,
        /// The panel showing and how many downloads it lists; `None` means hidden.
        shown: Cell<Option<(PopMode, usize)>>,
        /// The shown panel was given the keyboard (a hover-opened menu is not).
        keyboard: Cell<bool>,
        /// The panel is fading out ([`pop_fade`]): still on screen, no longer in use.
        closing: Cell<bool>,
        events: PopEvents,
    }

    struct PopHostState {
        shared: Rc<PopShared>,
        glass: Glass,
    }

    thread_local! {
        static POP: RefCell<HashMap<WindowKey, PopHostState>> = RefCell::new(HashMap::new());
    }

    /// Where the panel is in screen coordinates (see `panels::layout`).
    fn pop_frame(shared: &PopShared, mode: PopMode, rows: usize) -> NSRect {
        let bounds = shared.content.bounds();
        let in_window = shared.content.convertRect_toView(bounds, None);
        let screen = shared.parent.convertRectToScreen(in_window);
        let f = panels::layout::frame(mode, rows, screen.size.width, screen.size.height);
        let top = screen.origin.y + screen.size.height - f.top;
        NSRect::new(
            NSPoint::new(screen.origin.x + f.left, top - f.height),
            NSSize::new(f.width, f.height),
        )
    }

    fn pop_reposition(shared: &PopShared) {
        if let Some((mode, rows)) = shared.shown.get() {
            let frame = pop_frame(shared, mode, rows);
            shared.child.setFrame_display(frame, true);
            shared.child.invalidateShadow();
            // The Launchpad's card is opaque (drawn by Slint): no blur under it at all.
            shared.glass.setHidden(mode == PopMode::Launchpad);
            if mode == PopMode::Launchpad {
                // Nothing to size: the glass stays hidden.
            } else {
                shared.glass.setAutoresizingMask(
                    NSAutoresizingMaskOptions::ViewWidthSizable
                        | NSAutoresizingMaskOptions::ViewHeightSizable,
                );
                shared
                    .glass
                    .setFrame(NSRect::new(NSPoint::new(0.0, 0.0), frame.size));
            }
        }
    }

    /// Shows the history / downloads panel (`Some((panel, downloads listed))`)
    /// or hides it (`None`). Showing attaches the panel window as a child
    /// above the main window and, with `keyboard`, makes it the key window (the
    /// search field takes the keyboard; without it, a menu opened by hover, the
    /// main window keeps it until a later call asks for it); hiding detaches it, orders it out and gives the
    /// keyboard back to the main window. Called again with another size or
    /// panel it only moves and resizes. Does nothing off the main thread or
    /// for an unknown window.
    pub fn pop_set(key: WindowKey, state: Option<(PopMode, usize)>, keyboard: bool) {
        if MainThreadMarker::new().is_none() {
            return;
        }
        POP.with(|p| {
            let Some(host) = p.borrow().get(&key).map(|h| h.shared.clone()) else {
                return;
            };
            let before = host.shown.get();
            host.shown.set(state);
            match state {
                None => {
                    host.closing.set(false);
                    host.keyboard.set(false);
                    if before.is_some() {
                        let was_key = host.child.isKeyWindow();
                        host.parent.removeChildWindow(&host.child);
                        host.child.orderOut(None);
                        host.child.setIgnoresMouseEvents(true);
                        if was_key {
                            host.parent.makeKeyWindow();
                        }
                    }
                }
                Some(_) => {
                    if before.is_none() {
                        host.child.setIgnoresMouseEvents(false);
                        // SAFETY: both are live windows of this application; main thread.
                        unsafe {
                            host.parent
                                .addChildWindow_ordered(&host.child, NSWindowOrderingMode::Above)
                        };
                        host.child.setAlphaValue(1.0);
                    }
                    if host.closing.replace(false) {
                        // Opened again while fading out.
                        host.child.setIgnoresMouseEvents(false);
                        window_alpha(&host.child, 1.0, std::time::Duration::ZERO);
                    }
                    pop_reposition(&host);
                    if keyboard && !host.keyboard.replace(true) {
                        host.child.makeKeyAndOrderFront(None);
                    } else if before.is_none() {
                        host.child.orderFront(None);
                    }
                }
            }
        });
    }

    /// Where the pointer is: over the shown panel, or in the window's top bar.
    #[must_use]
    pub fn pop_pointer(key: WindowKey) -> panels::PopPointer {
        if MainThreadMarker::new().is_none() {
            return panels::PopPointer::default();
        }
        let Some(host) = POP.with(|p| p.borrow().get(&key).map(|h| h.shared.clone())) else {
            return panels::PopPointer::default();
        };
        let at = NSEvent::mouseLocation();
        let inside = |r: NSRect| {
            at.x >= r.origin.x
                && at.x <= r.origin.x + r.size.width
                && at.y >= r.origin.y
                && at.y <= r.origin.y + r.size.height
        };
        let in_window = host.content.convertRect_toView(host.content.bounds(), None);
        let screen = host.parent.convertRectToScreen(in_window);
        let band = NSRect::new(
            NSPoint::new(
                screen.origin.x,
                screen.origin.y + screen.size.height - BAND_HEIGHT,
            ),
            NSSize::new(screen.size.width, BAND_HEIGHT),
        );
        panels::PopPointer {
            in_menu: host.shown.get().is_some()
                && !host.closing.get()
                && inside(host.child.frame()),
            in_band: inside(band),
        }
    }

    /// Makes `view` (the content view of the panel's own, already shown
    /// window) the history / downloads host: transparent, glass under it, the
    /// window hidden and detached until [`pop_set`] shows it. Unlike the
    /// suggestion panel it takes mouse and keyboard itself. Returns false (and
    /// changes nothing) off the main thread, before [`install`], or without a window.
    pub fn pop_install(key: WindowKey, view: &NSView, look: &Look, events: PopEvents) -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let Some(child) = view.window() else {
            println!("pop panel: view has no window");
            return false;
        };
        // SAFETY: plain getter on a live view; main thread.
        let Some(frame_view) = (unsafe { view.superview() }) else {
            println!("pop panel: content view has no superview");
            return false;
        };
        let Some(parent) = CHROME.with(|c| c.borrow().get(&key).map(|c| c.window.clone())) else {
            return false;
        };
        let Some(content) = parent.contentView() else {
            return false;
        };

        child.setOpaque(false);
        child.setBackgroundColor(Some(&NSColor::clearColor()));
        child.setHasShadow(false);
        child.setIgnoresMouseEvents(true);
        child.setAlphaValue(1.0);
        child.setCollectionBehavior(NSWindowCollectionBehavior::IgnoresCycle);

        let g = glass(mtm, frame_view.bounds(), POP_RADIUS);
        g.view
            .setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        g.view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        frame_view.addSubview_positioned_relativeTo(
            &g.view,
            NSWindowOrderingMode::Below,
            Some(view),
        );
        paint_panel(&g, look);
        child.orderOut(None);

        let shared = Rc::new(PopShared {
            parent: parent.clone(),
            content,
            child,
            glass: g.view.clone(),
            shown: Cell::new(None),
            keyboard: Cell::new(false),
            closing: Cell::new(false),
            events,
        });

        // A resize of the main window moves the panel (it is placed from the window's corner).
        {
            let shared = shared.clone();
            let block = RcBlock::new(move |_n: NonNull<NSNotification>| pop_reposition(&shared));
            let center = NSNotificationCenter::defaultCenter();
            // SAFETY: as for the suggestion panel: the block runs on the main
            // thread and only touches views and windows kept alive by the clone.
            let observers = unsafe {
                [
                    NSWindowDidResizeNotification,
                    NSWindowDidEndLiveResizeNotification,
                    NSWindowDidEnterFullScreenNotification,
                    NSWindowDidExitFullScreenNotification,
                ]
                .map(|name| {
                    center.addObserverForName_object_queue_usingBlock(
                        Some(name),
                        Some(&parent),
                        None,
                        &block,
                    )
                })
            };
            std::mem::forget(observers);
        }

        // A click on the page (below the band) while the panel shows closes it;
        // the click itself still reaches the page. Clicks in the panel go to its own window.
        {
            let shared = shared.clone();
            let handler = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
                // SAFETY: AppKit passes a live event that stays valid for this call.
                let ev = unsafe { event.as_ref() };
                if shared.shown.get().is_some()
                    && !shared.closing.get()
                    && let Some(mtm) = MainThreadMarker::new()
                    && ev.window(mtm).is_some_and(|w| w == shared.parent)
                {
                    let at = shared
                        .content
                        .convertPoint_fromView(ev.locationInWindow(), None);
                    let height = shared.content.bounds().size.height;
                    let from_top = if shared.content.isFlipped() {
                        at.y
                    } else {
                        height - at.y
                    };
                    if from_top > BAND_HEIGHT {
                        (shared.events.outside)();
                    }
                }
                event.as_ptr()
            });
            let mask = NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown;
            // SAFETY: the block returns the event it was given, as required.
            let token =
                unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &handler) };
            std::mem::forget(token);
        }

        POP.with(|p| {
            p.borrow_mut()
                .insert(key, PopHostState { shared, glass: g })
        });
        true
    }

    /// Duration of the settings panel's slide, in seconds.
    const SETTINGS_SLIDE_S: f64 = 0.2;
    /// How far right of its place the panel starts (and ends) its slide, fading.
    const SETTINGS_SLIDE_BY: f64 = 48.0;

    /// The window the settings panel is docked in, and what watches that window's size.
    struct SettingsDock {
        key: WindowKey,
        parent: Retained<NSWindow>,
        observers: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
    }

    /// The settings panel's native host: one window for the app, a child of the window it shows in.
    struct SettingsHost {
        child: Retained<NSWindow>,
        glass: Glass,
        dock: RefCell<Option<SettingsDock>>,
        /// The slide out is running.
        closing: Cell<bool>,
        /// Grows with every attach and detach, so a finished slide out knows it is still wanted.
        generation: Cell<u64>,
    }

    thread_local! {
        static SETTINGS_HOST: RefCell<Option<Rc<SettingsHost>>> = const { RefCell::new(None) };
    }

    fn settings_host() -> Option<Rc<SettingsHost>> {
        SETTINGS_HOST.with(|h| h.borrow().clone())
    }

    /// The panel's place in screen coordinates (`panels::layout::settings_frame`).
    fn settings_place(parent: &NSWindow) -> Option<NSRect> {
        let content = parent.contentView()?;
        let in_window = content.convertRect_toView(content.bounds(), None);
        let screen = parent.convertRectToScreen(in_window);
        let f = panels::layout::settings_frame(screen.size.width, screen.size.height);
        let top = screen.origin.y + screen.size.height - f.top;
        Some(NSRect::new(
            NSPoint::new(screen.origin.x + f.left, top - f.height),
            NSSize::new(f.width, f.height),
        ))
    }

    fn settings_reposition() {
        let Some(host) = settings_host() else {
            return;
        };
        let parent = host.dock.borrow().as_ref().map(|d| d.parent.clone());
        if let Some(frame) = parent.and_then(|p| settings_place(&p)) {
            host.child.setFrame_display(frame, true);
        }
    }

    fn slid(frame: NSRect) -> NSRect {
        NSRect::new(
            NSPoint::new(frame.origin.x + SETTINGS_SLIDE_BY, frame.origin.y),
            frame.size,
        )
    }

    /// Animates the panel window to `frame` and `alpha`, then calls `done`.
    fn settings_slide(
        child: &Retained<NSWindow>,
        frame: NSRect,
        alpha: f64,
        done: impl Fn() + 'static,
    ) {
        let child = child.clone();
        let changes = RcBlock::new(move |context: NonNull<NSAnimationContext>| {
            // SAFETY: AppKit passes the live current context for this call.
            unsafe { context.as_ref() }.setDuration(SETTINGS_SLIDE_S);
            let animator = child.animator();
            animator.setFrame_display(frame, true);
            animator.setAlphaValue(alpha);
        });
        let done = RcBlock::new(done);
        NSAnimationContext::runAnimationGroup_completionHandler(&changes, Some(&done));
    }

    /// Takes the panel out of its window at once; the window gets the keyboard back.
    fn settings_undock(host: &SettingsHost) {
        let Some(dock) = host.dock.borrow_mut().take() else {
            return;
        };
        host.closing.set(false);
        let center = NSNotificationCenter::defaultCenter();
        for observer in &dock.observers {
            // SAFETY: a token this center returned; removed once.
            unsafe { center.removeObserver(observer.as_ref()) };
        }
        let was_key = host.child.isKeyWindow();
        dock.parent.removeChildWindow(&host.child);
        host.child.orderOut(None);
        host.child.setIgnoresMouseEvents(true);
        if was_key {
            dock.parent.makeKeyWindow();
        }
    }

    /// Makes `view` (the content view of the settings component's own, already shown window) the
    /// settings panel: no window of its own any more, glass under it, hidden until
    /// [`settings_attach`]. Returns false (and changes nothing) off the main thread or without a
    /// window.
    pub fn settings_install(view: &NSView, look: &Look) -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let Some(child) = view.window() else {
            println!("settings panel: view has no window");
            return false;
        };
        // SAFETY: plain getter on a live view; main thread.
        let Some(frame_view) = (unsafe { view.superview() }) else {
            println!("settings panel: content view has no superview");
            return false;
        };
        child.setOpaque(false);
        child.setBackgroundColor(Some(&NSColor::clearColor()));
        child.setHasShadow(false);
        child.setIgnoresMouseEvents(true);
        child.setCollectionBehavior(NSWindowCollectionBehavior::IgnoresCycle);
        let g = glass(mtm, frame_view.bounds(), POP_RADIUS);
        g.view
            .setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        g.view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        frame_view.addSubview_positioned_relativeTo(
            &g.view,
            NSWindowOrderingMode::Below,
            Some(view),
        );
        paint_panel(&g, look);
        child.orderOut(None);
        let host = Rc::new(SettingsHost {
            child,
            glass: g,
            dock: RefCell::new(None),
            closing: Cell::new(false),
            generation: Cell::new(0),
        });
        SETTINGS_HOST.with(|h| *h.borrow_mut() = Some(host));
        true
    }

    /// Repaints the settings panel's glass (never with a private look).
    pub fn settings_paint(look: &Look) {
        if MainThreadMarker::new().is_none() {
            return;
        }
        if let Some(host) = settings_host() {
            paint_panel(&host.glass, look);
        }
    }

    /// Docks the settings panel in the window `key` (moving it from another one) and gives it the
    /// keyboard. A panel that was not showing there slides in from the right; at once with Reduce
    /// Motion. False before [`settings_install`] or for an unknown window.
    pub fn settings_attach(key: WindowKey) -> bool {
        if MainThreadMarker::new().is_none() {
            return false;
        }
        let Some(host) = settings_host() else {
            return false;
        };
        let Some(parent) = CHROME.with(|c| c.borrow().get(&key).map(|c| c.window.clone())) else {
            return false;
        };
        let Some(place) = settings_place(&parent) else {
            return false;
        };
        host.generation.set(host.generation.get() + 1);
        let there =
            host.dock.borrow().as_ref().is_some_and(|d| d.key == key) && !host.closing.get();
        if !there {
            settings_undock(&host);
            // SAFETY: both are live windows of this application; main thread.
            unsafe { parent.addChildWindow_ordered(&host.child, NSWindowOrderingMode::Above) };
            let block = RcBlock::new(|_n: NonNull<NSNotification>| settings_reposition());
            let center = NSNotificationCenter::defaultCenter();
            // SAFETY: the names are AppKit's constants.
            let names = unsafe {
                [
                    NSWindowDidResizeNotification,
                    NSWindowDidEndLiveResizeNotification,
                    NSWindowDidEnterFullScreenNotification,
                    NSWindowDidExitFullScreenNotification,
                ]
            };
            let observers = names
                .map(|name| {
                    // SAFETY: the block runs on the posting (main) thread and captures nothing.
                    unsafe {
                        center.addObserverForName_object_queue_usingBlock(
                            Some(name),
                            Some(&parent),
                            None,
                            &block,
                        )
                    }
                })
                .into();
            *host.dock.borrow_mut() = Some(SettingsDock {
                key,
                parent: parent.clone(),
                observers,
            });
        }
        host.child.setIgnoresMouseEvents(false);
        if there || reduce_motion() {
            host.child.setFrame_display(place, true);
            host.child.setAlphaValue(1.0);
            host.child.makeKeyAndOrderFront(None);
        } else {
            host.child.setFrame_display(slid(place), true);
            host.child.setAlphaValue(0.0);
            host.child.makeKeyAndOrderFront(None);
            settings_slide(&host.child, place, 1.0, || {});
        }
        true
    }

    /// Closes the settings panel: it slides out to the right (`animate`, unless Reduce Motion)
    /// or goes at once (its window is closing). Does nothing when it is not docked.
    pub fn settings_detach(animate: bool) {
        if MainThreadMarker::new().is_none() {
            return;
        }
        let Some(host) = settings_host() else {
            return;
        };
        let Some(parent) = host.dock.borrow().as_ref().map(|d| d.parent.clone()) else {
            return;
        };
        let generation = host.generation.get() + 1;
        host.generation.set(generation);
        if !animate || reduce_motion() {
            settings_undock(&host);
            return;
        }
        host.closing.set(true);
        host.child.setIgnoresMouseEvents(true);
        if host.child.isKeyWindow() {
            parent.makeKeyWindow();
        }
        let out = slid(host.child.frame());
        settings_slide(&host.child, out, 0.0, move || {
            if let Some(host) = settings_host()
                && host.generation.get() == generation
            {
                settings_undock(&host);
            }
        });
    }

    /// Corner radius of the page area (`tokens.md` section 3, equals the window's).
    const PAGE_RADIUS: f64 = 14.0;

    /// The page view of a window and what a page's full screen changed.
    struct PageView {
        view: Retained<NSView>,
        /// Logical pixels between the top of the window and the page view.
        chrome_height: f64,
        /// The top-bar views and whether each was hidden before full screen;
        /// `Some` while the page is in full screen.
        hidden: Option<Vec<(Retained<NSView>, bool)>>,
        /// The window's active tab is blank: no page shows (the window's plain
        /// background does, the Launchpad opens over it): this view is hidden, unless the page
        /// is in full screen.
        blank: bool,
    }

    thread_local! {
        static PAGES: RefCell<HashMap<WindowKey, PageView>> = RefCell::new(HashMap::new());
    }

    /// Where the page view sits in `parent`: below the top bar.
    fn page_frame(parent: &NSView, chrome_height: f64) -> NSRect {
        let bounds = parent.bounds();
        // winit's content view is flipped (origin at the top), so the page
        // view must start below the chrome; unflipped views count from the bottom.
        let y = if parent.isFlipped() {
            chrome_height
        } else {
            0.0
        };
        NSRect::new(
            NSPoint::new(0.0, y),
            NSSize::new(
                bounds.size.width,
                (bounds.size.height - chrome_height).max(0.0),
            ),
        )
    }

    /// Whether the page of this window is in full screen.
    fn page_is_fullscreen(key: WindowKey) -> bool {
        PAGES.with(|p| p.borrow().get(&key).is_some_and(|v| v.hidden.is_some()))
    }

    /// Every view of the top bar of `chrome`.
    fn bar_views(chrome: &Chrome) -> Vec<Retained<NSView>> {
        let mut views: Vec<Retained<NSView>> = Vec::new();
        let mut add = |v: &NSView| views.push(v.retain());
        add(&chrome.backdrop);
        add(&chrome.base);
        add(&chrome.blob_1);
        add(&chrome.blob_2);
        for g in [
            &chrome.nav,
            &chrome.pinned,
            &chrome.island,
            &chrome.new_tab,
            &chrome.right,
            &chrome.left,
        ] {
            add(&g.view);
        }
        views
    }

    /// The page of the window `key` enters (`on`) or leaves full screen.
    ///
    /// On: the page view fills the whole content view (no top inset, no
    /// rounded corners) and the native top bar is hidden. Off: the frame, the
    /// corners and the top bar come back as they were. The engine's browser
    /// view follows the page view (width and height autoresizing). Does
    /// nothing for an unknown window, when the state is the same, or off the
    /// main thread. The macOS window itself is not touched here (see
    /// [`toggle_window_fullscreen`]).
    pub fn set_page_fullscreen(key: WindowKey, on: bool) {
        if MainThreadMarker::new().is_none() {
            return;
        }
        PAGES.with(|p| {
            let mut pages = p.borrow_mut();
            let Some(page) = pages.get_mut(&key) else {
                return;
            };
            // SAFETY: plain getter on a live view; main thread.
            let Some(parent) = (unsafe { page.view.superview() }) else {
                return;
            };
            if on {
                if page.hidden.is_some() {
                    return;
                }
                let saved = CHROME.with(|c| {
                    c.borrow()
                        .get(&key)
                        .map(bar_views)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|v| {
                            let was = v.isHidden();
                            v.setHidden(true);
                            (v, was)
                        })
                        .collect::<Vec<_>>()
                });
                page.hidden = Some(saved);
                // A page in full screen is never hidden for a blank tab.
                page.view.setHidden(false);
                page.view.setFrame(parent.bounds());
                round_layer(&page.view, 0.0);
            } else {
                let Some(saved) = page.hidden.take() else {
                    return;
                };
                for (view, was_hidden) in saved {
                    view.setHidden(was_hidden);
                }
                page.view.setFrame(page_frame(&parent, page.chrome_height));
                round_layer(&page.view, PAGE_RADIUS);
                page.view.setHidden(page.blank);
            }
        });
    }

    /// The page area of the window `key` is blank (`blank`: its active tab is blank) or
    /// not. While it is, the native page view is hidden so the window's background below it
    /// shows (and the Launchpad opens over it); otherwise the page view shows again. Independent of
    /// full screen ([`set_page_fullscreen`]): during a page's full screen the view stays
    /// shown and the state is applied when it ends. Does nothing for an unknown window
    /// or off the main thread.
    pub fn set_page_blank(key: WindowKey, blank: bool) {
        if MainThreadMarker::new().is_none() {
            return;
        }
        PAGES.with(|p| {
            if let Some(page) = p.borrow_mut().get_mut(&key) {
                page.blank = blank;
                if page.hidden.is_none() {
                    page.view.setHidden(blank);
                }
            }
        });
    }

    /// Whether the macOS window `key` is in full screen.
    pub fn window_is_fullscreen(key: WindowKey) -> bool {
        CHROME.with(|c| {
            c.borrow()
                .get(&key)
                .is_some_and(|c| c.window.styleMask().contains(NSWindowStyleMask::FullScreen))
        })
    }

    /// The standard macOS zoom ("fit to screen") of the window `key`; again,
    /// it returns to the previous size. Not full screen (a no-op there).
    pub fn zoom_window(key: WindowKey) {
        if MainThreadMarker::new().is_none() {
            return;
        }
        let window = CHROME.with(|c| c.borrow().get(&key).map(|c| c.window.clone()));
        if let Some(window) = window {
            window.performZoom(None);
        }
    }

    /// Enters or leaves macOS full screen of the window `key` (the same as
    /// the green button).
    pub fn toggle_window_fullscreen(key: WindowKey) {
        if MainThreadMarker::new().is_none() {
            return;
        }
        let window = CHROME.with(|c| c.borrow().get(&key).map(|c| c.window.clone()));
        if let Some(window) = window {
            window.toggleFullScreen(None);
        }
    }

    /// Calls `callback` every time the macOS window `key` has left full screen
    /// (whoever asked for it). Lives for the process lifetime. Does nothing for
    /// an unknown window or off the main thread.
    pub fn on_window_exit_fullscreen(key: WindowKey, callback: Box<dyn Fn()>) {
        if MainThreadMarker::new().is_none() {
            return;
        }
        let Some(window) = CHROME.with(|c| c.borrow().get(&key).map(|c| c.window.clone())) else {
            return;
        };
        let block = RcBlock::new(move |_n: NonNull<NSNotification>| callback());
        // SAFETY: the block runs on the main thread (the posting thread of
        // window notifications); the notification name is a valid constant.
        let observer = unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(NSWindowDidExitFullScreenNotification),
                Some(&window),
                None,
                &block,
            )
        };
        // The observer lives for the process lifetime.
        std::mem::forget(observer);
    }

    /// Adds a plain native view below the chrome (`chrome_height` logical pixels
    /// from the top) in the window's content view. Its layer clips to a
    /// rounded rectangle on all four corners (`PAGE_RADIUS`), which also clips
    /// the engine's child views; the band color behind it is the backdrop
    /// that [`install`] adds.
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
        let frame = page_frame(parent, chrome_height);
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
        round_layer(&child, PAGE_RADIUS);
        parent.addSubview(&child);
        if let Some(window) = parent.window() {
            PAGES.with(|p| {
                p.borrow_mut().insert(
                    window_key(&window),
                    PageView {
                        view: child.clone(),
                        chrome_height,
                        hidden: None,
                        blank: false,
                    },
                );
            });
        }
        let size = frame.size;
        #[allow(clippy::cast_possible_truncation)]
        Some((child, size.width as i32, size.height as i32))
    }

    // ---- Swipe between pages: the arrow indicator and the scroll monitor ----

    /// Diameter of the indicator circle.
    const SWIPE_SIZE: f64 = 36.0;
    /// Gap between the circle and the page edge when it is fully in.
    const SWIPE_EDGE: f64 = 12.0;
    /// Slide back after a release before the commit point.
    const SWIPE_SLIDE_S: f64 = 0.2;
    /// Fade out after a navigating release.
    const SWIPE_FADE_S: f64 = 0.18;

    /// What the swipe needs from the window's shell.
    pub struct SwipeEvents {
        /// Whether the active tab can go back and forward.
        pub history: Box<dyn Fn() -> (bool, bool)>,
        /// Goes back or forward in the active tab.
        pub go: Box<dyn Fn(Dir)>,
        /// A pinch or smart zoom happened over the page.
        pub pinch: Box<dyn Fn(Pinch)>,
        /// Whether the page is pinch-zoomed in (an estimate).
        pub zoomed: Box<dyn Fn() -> bool>,
    }

    struct SwipeHost {
        events: Rc<SwipeEvents>,
        swipe: Swipe,
        glass: Glass,
        arrow: Retained<NSImageView>,
        /// The direction the indicator shows now (`None`: hidden or leaving).
        shown: Option<Dir>,
        armed: bool,
        /// Raised by every show, so a late animation end cannot hide a new one.
        generation: u64,
    }

    thread_local! {
        static SWIPES: RefCell<HashMap<WindowKey, SwipeHost>> = RefCell::new(HashMap::new());
        static SWIPE_MONITOR: Cell<bool> = const { Cell::new(false) };
    }

    fn swipe_arrow(dir: Dir, armed: bool) -> Option<Retained<NSImage>> {
        let name = NSString::from_str(match dir {
            Dir::Back => "chevron.left",
            Dir::Forward => "chevron.right",
        });
        let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(&name, None)?;
        // Medium weight; bold once the commit point is passed.
        let config = NSImageSymbolConfiguration::configurationWithPointSize_weight(
            15.0,
            if armed { 0.56 } else { 0.23 },
        );
        image.imageWithSymbolConfiguration(&config)
    }

    /// Fill, arrow weight and arrow color for the armed / not armed look.
    fn swipe_paint(host: &SwipeHost, dir: Dir, armed: bool) {
        host.glass.view.setMaterial(NSVisualEffectMaterial::Popover);
        if armed {
            host.glass.tint.setFillColor(&NSColor::controlAccentColor());
            host.arrow.setContentTintColor(Some(&NSColor::whiteColor()));
        } else {
            host.glass
                .tint
                .setFillColor(&NSColor::controlBackgroundColor().colorWithAlphaComponent(0.6));
            host.arrow.setContentTintColor(Some(&NSColor::labelColor()));
        }
        host.glass.tint.setBorderColor(&NSColor::separatorColor());
        host.arrow.setImage(swipe_arrow(dir, armed).as_deref());
    }

    /// The circle's frame at `progress` (0 outside the page edge, 1 fully in).
    fn swipe_frame(page: NSRect, dir: Dir, progress: f64) -> NSRect {
        let travel = SWIPE_SIZE + SWIPE_EDGE;
        let x = match dir {
            Dir::Back => page.origin.x - SWIPE_SIZE + progress * travel,
            Dir::Forward => page.origin.x + page.size.width - progress * travel,
        };
        let y = page.origin.y + (page.size.height - SWIPE_SIZE) / 2.0;
        NSRect::new(NSPoint::new(x, y), NSSize::new(SWIPE_SIZE, SWIPE_SIZE))
    }

    /// Adds the swipe indicator above the page view of window `key` and starts
    /// the (process-wide) scroll and pinch monitor on first use. Call after
    /// [`add_page_view`] and [`install`]. Main thread only.
    pub fn swipe_install(key: WindowKey, events: SwipeEvents) -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            return false;
        };
        let Some((page, parent)) = PAGES.with(|p| {
            p.borrow().get(&key).and_then(|v| {
                // SAFETY: plain getter on a live view; main thread.
                let parent = unsafe { v.view.superview() }?;
                Some((v.view.clone(), parent))
            })
        }) else {
            return false;
        };
        let size = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(SWIPE_SIZE, SWIPE_SIZE));
        let glass = glass(mtm, size, SWIPE_SIZE / 2.0);
        let arrow = NSImageView::initWithFrame(NSImageView::alloc(mtm), size);
        arrow.setImageScaling(NSImageScaling::ScaleNone);
        glass.view.addSubview(&arrow);
        glass.view.setHidden(true);
        // Above the page view (and so above the engine's views inside it).
        parent.addSubview_positioned_relativeTo(
            &glass.view,
            NSWindowOrderingMode::Above,
            Some(&page),
        );
        let host = SwipeHost {
            events: Rc::new(events),
            swipe: Swipe::new(),
            glass,
            arrow,
            shown: None,
            armed: false,
            generation: 0,
        };
        SWIPES.with(|s| s.borrow_mut().insert(key, host));
        if !SWIPE_MONITOR.with(|m| m.replace(true)) {
            let handler = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
                // SAFETY: AppKit passes a live event that stays valid for this call.
                let ev = unsafe { event.as_ref() };
                let kind = ev.r#type();
                if kind == NSEventType::Magnify {
                    pinch_event(ev, Pinch::Magnify(ev.magnification()));
                } else if kind == NSEventType::SmartMagnify {
                    pinch_event(ev, Pinch::Smart);
                } else {
                    swipe_event(ev);
                }
                // Never swallowed: the page scrolls and zooms by itself.
                event.as_ptr()
            });
            // SAFETY: the block returns the event it was given, as required.
            let token = unsafe {
                NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                    NSEventMask::ScrollWheel | NSEventMask::Magnify | NSEventMask::SmartMagnify,
                    &handler,
                )
            };
            // The monitor lives for the process lifetime.
            std::mem::forget(token);
        }
        true
    }

    /// Forgets the swipe state of a closed window and removes its indicator.
    pub fn swipe_remove(key: WindowKey) {
        if MainThreadMarker::new().is_none() {
            return;
        }
        if let Some(host) = SWIPES.with(|s| s.borrow_mut().remove(&key)) {
            host.glass.view.removeFromSuperview();
        }
    }

    fn swipe_phase(phase: NSEventPhase) -> Option<Phase> {
        if phase.contains(NSEventPhase::Began) {
            Some(Phase::Began)
        } else if phase.contains(NSEventPhase::Cancelled) {
            Some(Phase::Cancelled)
        } else if phase.contains(NSEventPhase::Ended) {
            Some(Phase::Ended)
        } else if phase.contains(NSEventPhase::Changed) {
            Some(Phase::Changed)
        } else {
            None
        }
    }

    /// Whether the event's pointer is within `view`'s bounds.
    fn over_view(event: &NSEvent, view: &NSView) -> bool {
        let local = view.convertPoint_fromView(event.locationInWindow(), None);
        let b = view.bounds();
        local.x >= b.origin.x
            && local.x <= b.origin.x + b.size.width
            && local.y >= b.origin.y
            && local.y <= b.origin.y + b.size.height
    }

    /// One pinch or smart zoom event: over a page it updates the zoom estimate
    /// and cancels a running swipe.
    fn pinch_event(event: &NSEvent, pinch: Pinch) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let Some(window) = event.window(mtm) else {
            return;
        };
        let key = window_key(&window);
        let Some(events) = SWIPES.with(|s| s.borrow().get(&key).map(|h| h.events.clone())) else {
            return;
        };
        let Some(view) = PAGES.with(|p| p.borrow().get(&key).map(|v| v.view.clone())) else {
            return;
        };
        if view.isHidden() || !over_view(event, &view) {
            return;
        }
        (events.pinch)(pinch);
        let action = SWIPES.with(|s| {
            s.borrow_mut()
                .get_mut(&key)
                .map_or(SwipeAction::Nothing, |h| h.swipe.abort())
        });
        if let SwipeAction::Release { dir, navigate } = action {
            swipe_release(key, &view, dir, navigate);
        }
    }

    /// One trackpad scroll event anywhere in the app. The window is found
    /// from the event (an open panel or pop window is another window, so it
    /// never matches); the page area is the page view's bounds.
    fn swipe_event(event: &NSEvent) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        if !event.hasPreciseScrollingDeltas() {
            return;
        }
        let Some(phase) = swipe_phase(event.phase()) else {
            return;
        };
        let Some(window) = event.window(mtm) else {
            return;
        };
        let key = window_key(&window);
        let Some(events) = SWIPES.with(|s| s.borrow().get(&key).map(|h| h.events.clone())) else {
            return;
        };
        let Some((view, fullscreen)) = PAGES.with(|p| {
            p.borrow()
                .get(&key)
                .map(|v| (v.view.clone(), v.hidden.is_some()))
        }) else {
            return;
        };
        let inside = over_view(event, &view);
        let (can_back, can_forward) = (events.history)();
        let ctx = SwipeContext {
            // Only read when the gesture begins.
            enabled: inside
                && !fullscreen
                && !view.isHidden()
                && NSEvent::isSwipeTrackingFromScrollEventsEnabled(),
            can_back,
            can_forward,
            zoomed: (events.zoomed)(),
            width: view.frame().size.width,
        };
        let input = SwipeInput {
            phase: Some(phase),
            dx: event.scrollingDeltaX(),
            dy: event.scrollingDeltaY(),
            natural: event.isDirectionInvertedFromDevice(),
            time: event.timestamp(),
        };
        let action = SWIPES.with(|s| {
            s.borrow_mut()
                .get_mut(&key)
                .map_or(SwipeAction::Nothing, |h| h.swipe.feed(input, ctx))
        });
        match action {
            SwipeAction::Nothing => {}
            SwipeAction::Show { dir, progress } => swipe_show(key, &view, dir, progress),
            SwipeAction::Release { dir, navigate } => {
                swipe_release(key, &view, dir, navigate);
                if navigate {
                    (events.go)(dir);
                }
            }
        }
    }

    /// Moves the indicator with the fingers.
    fn swipe_show(key: WindowKey, page: &NSView, dir: Dir, progress: f64) {
        let armed = progress >= 1.0;
        // With reduced motion the circle does not slide: it is fully in.
        let slide = if reduce_motion() { 1.0 } else { progress };
        let frame = swipe_frame(page.frame(), dir, slide);
        let fresh = SWIPES.with(|s| {
            let mut s = s.borrow_mut();
            let h = s.get_mut(&key)?;
            let fresh = h.shown != Some(dir);
            if fresh || h.armed != armed {
                swipe_paint(h, dir, armed);
            }
            h.shown = Some(dir);
            h.armed = armed;
            h.generation += 1;
            Some((fresh, h.glass.view.clone()))
        });
        let Some((fresh, view)) = fresh else {
            return;
        };
        if fresh {
            // Ends a leaving animation that may still run.
            let anim_view = view.clone();
            let changes = RcBlock::new(move |context: NonNull<NSAnimationContext>| {
                // SAFETY: AppKit passes the live current context for this call.
                unsafe { context.as_ref() }.setDuration(0.0);
                let animator = anim_view.animator();
                animator.setAlphaValue(1.0);
                animator.setFrame(frame);
            });
            NSAnimationContext::runAnimationGroup_completionHandler(&changes, None);
        }
        view.setAlphaValue(1.0);
        view.setFrame(frame);
        view.setHidden(false);
    }

    /// The gesture ended: fade out (navigated) or slide back (not).
    fn swipe_release(key: WindowKey, page: &NSView, dir: Dir, navigate: bool) {
        let Some((view, generation)) = SWIPES.with(|s| {
            let mut s = s.borrow_mut();
            let h = s.get_mut(&key)?;
            h.shown = None;
            h.armed = false;
            h.generation += 1;
            Some((h.glass.view.clone(), h.generation))
        }) else {
            return;
        };
        let done = move || {
            SWIPES.with(|s| {
                if let Some(h) = s.borrow().get(&key)
                    && h.generation == generation
                {
                    h.glass.view.setHidden(true);
                    h.glass.view.setAlphaValue(1.0);
                }
            });
        };
        if reduce_motion() {
            done();
            return;
        }
        let target = swipe_frame(page.frame(), dir, 0.0);
        let anim_view = view.clone();
        let changes = RcBlock::new(move |context: NonNull<NSAnimationContext>| {
            // SAFETY: AppKit passes the live current context for this call.
            let context = unsafe { context.as_ref() };
            let animator = anim_view.animator();
            if navigate {
                context.setDuration(SWIPE_FADE_S);
                animator.setAlphaValue(0.0);
            } else {
                context.setDuration(SWIPE_SLIDE_S);
                animator.setFrame(target);
            }
        });
        let done = RcBlock::new(done);
        NSAnimationContext::runAnimationGroup_completionHandler(&changes, Some(&done));
    }
}

/// The default browser (macOS): which app opens `https` links, which app this is, and the call that
/// makes this app the default. Main thread only.
#[cfg(target_os = "macos")]
mod default_browser {
    use std::ptr::NonNull;

    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSBundle, NSError, NSString, NSURL};

    /// The path of this app's bundle (`.../Tower Browser.app`), or `None` when the program does not run
    /// from an app bundle (a development run).
    pub fn bundle_path() -> Option<String> {
        let path = NSBundle::mainBundle().bundlePath().to_string();
        path.ends_with(".app").then_some(path)
    }

    /// The path of the app that opens `https` links now, or `None` when none is known.
    pub fn current_default_browser() -> Option<String> {
        MainThreadMarker::new()?;
        let probe = NSURL::URLWithString(&NSString::from_str("https://example.com"))?;
        let app = NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&probe)?;
        Some(app.path()?.to_string())
    }

    /// Asks macOS to make this app the handler of `http` and then `https` (macOS shows its own
    /// confirmation dialog for each). `done` gets the result of the last step, possibly from
    /// another thread.
    pub fn set_default_browser(done: impl Fn(Result<(), String>) + Send + Sync + 'static) {
        let Some(path) = bundle_path() else {
            done(Err("not running from an app bundle".to_owned()));
            return;
        };
        if MainThreadMarker::new().is_none() {
            done(Err("must run on the main thread".to_owned()));
            return;
        }
        let app: Retained<NSURL> = NSURL::fileURLWithPath(&NSString::from_str(&path));
        let workspace = NSWorkspace::sharedWorkspace();
        let done = std::sync::Arc::new(done);
        // `http` first; its answer starts `https`; the answer of `https` is the result.
        let https_app = app.clone();
        let https_done = std::sync::Arc::clone(&done);
        let after_http = RcBlock::new(move |error: *mut NSError| {
            if let Some(error) = NonNull::new(error) {
                // SAFETY: AppKit passes a valid NSError, alive for the call.
                let text = unsafe { error.as_ref() }.localizedDescription().to_string();
                https_done(Err(text));
                return;
            }
            let done = std::sync::Arc::clone(&https_done);
            let after_https = RcBlock::new(move |error: *mut NSError| {
                if let Some(error) = NonNull::new(error) {
                    // SAFETY: as above.
                    let text = unsafe { error.as_ref() }.localizedDescription().to_string();
                    done(Err(text));
                } else {
                    done(Ok(()));
                }
            });
            NSWorkspace::sharedWorkspace()
                .setDefaultApplicationAtURL_toOpenURLsWithScheme_completionHandler(
                    &https_app,
                    &NSString::from_str("https"),
                    Some(&after_https),
                );
        });
        workspace.setDefaultApplicationAtURL_toOpenURLsWithScheme_completionHandler(
            &app,
            &NSString::from_str("http"),
            Some(&after_http),
        );
    }
}
