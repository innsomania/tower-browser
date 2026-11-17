//! The only native (Objective-C) call the engine makes itself.

use std::ffi::c_void;
use std::ptr::NonNull;

use objc2_app_kit::{NSAutoresizingMaskOptions, NSView};

/// Shows or hides a browser's native view.
///
/// `handle` is what `BrowserHost::window_handle` returns: the browser's
/// `NSView*`. A null handle is ignored.
///
/// # Safety
/// `handle` must be null or the live `NSView*` of a browser that is still
/// open. Must be called on the main thread.
pub unsafe fn set_hidden(handle: *mut c_void, hidden: bool) {
    let Some(ptr) = NonNull::new(handle) else {
        return;
    };
    // SAFETY: the caller guarantees `handle` is a live `NSView*` on the main thread.
    let view: &NSView = unsafe { ptr.cast::<NSView>().as_ref() };
    view.setHidden(hidden);
}

/// Removes a browser's native view from its parent view (the window's
/// view hierarchy tear-down that CEF's `DoClose` requires). A null handle is
/// ignored.
///
/// # Safety
/// `handle` must be null or the live `NSView*` of a browser whose close is in
/// progress. Must be called on the main thread.
pub unsafe fn remove_from_superview(handle: *mut c_void) {
    let Some(ptr) = NonNull::new(handle) else {
        return;
    };
    // SAFETY: the caller guarantees `handle` is a live `NSView*` on the main thread.
    let view: &NSView = unsafe { ptr.cast::<NSView>().as_ref() };
    view.removeFromSuperview();
}

/// Replaces the general pasteboard's contents with plain `text`. Returns
/// whether the pasteboard took it (false off the main thread, or if the text
/// cannot be made into a string).
pub fn copy_text(text: &str) -> bool {
    use std::ffi::CString;

    use objc2::rc::Retained;
    use objc2::{class, msg_send};
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};

    if MainThreadMarker::new().is_none() {
        return false;
    }
    // An interior NUL cannot be part of a C string; drop such bytes.
    let Ok(c_text) = CString::new(text.replace('\0', "")) else {
        return false;
    };
    // SAFETY: `+[NSString stringWithUTF8String:]` takes a NUL-terminated UTF-8
    // C string that outlives the call, and returns an autoreleased NSString
    // (or nil), retained here.
    let string: Option<Retained<AnyObject>> =
        unsafe { msg_send![class!(NSString), stringWithUTF8String: c_text.as_ptr()] };
    let Some(string) = string else {
        return false;
    };
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    // SAFETY: `-[NSPasteboard setString:forType:]` takes an NSString and a
    // pasteboard type (an NSString constant) and returns BOOL; both arguments
    // are live objects, and this runs on the main thread (checked above).
    let ok: Bool =
        unsafe { msg_send![&*pasteboard, setString: &*string, forType: NSPasteboardTypeString] };
    ok.as_bool()
}

/// Current size of a view's bounds in whole points.
///
/// A null handle gives `None`.
///
/// # Safety
/// `view` must be null or a live `NSView*`. Must be called on the main thread.
pub unsafe fn view_size(view: *mut c_void) -> Option<(i32, i32)> {
    let ptr = NonNull::new(view)?;
    // SAFETY: the caller guarantees `view` is a live `NSView*` on the main thread.
    let view: &NSView = unsafe { ptr.cast::<NSView>().as_ref() };
    let size = view.bounds().size;
    #[allow(clippy::cast_possible_truncation)]
    Some((size.width as i32, size.height as i32))
}

/// Makes a browser's native view fill its parent now and follow every later
/// parent resize: width and height autoresizing, frame equal to the parent's
/// bounds. A null handle, or a view without a parent, is ignored.
///
/// # Safety
/// `handle` must be null or the live `NSView*` of a browser that is still
/// open. Must be called on the main thread.
pub unsafe fn fill_parent(handle: *mut c_void) {
    let Some(ptr) = NonNull::new(handle) else {
        return;
    };
    // SAFETY: the caller guarantees `handle` is a live `NSView*` on the main thread.
    let view: &NSView = unsafe { ptr.cast::<NSView>().as_ref() };
    let Some(parent) = (unsafe { view.superview() }) else {
        return;
    };
    view.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    view.setFrame(parent.bounds());
}

// ---- CefAppProtocol -------------------------------------------------------
//
// CEF on macOS requires the shared application object to implement
// `CefAppProtocol` (`isHandlingSendEvent` / `setHandlingSendEvent:`) and to
// set the flag while `sendEvent:` dispatches. Slint/winit create a plain
// `NSApplication`, so the methods are added to its class at run time.

use std::mem;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use objc2::ffi::class_addMethod;
use objc2::runtime::{AnyObject, Bool, Imp, Sel};
use objc2::{MainThreadMarker, sel};
use objc2_app_kit::{NSApplication, NSEvent};

/// The one application's "handling sendEvent:" flag.
static HANDLING_SEND_EVENT: AtomicBool = AtomicBool::new(false);

type SendEvent = unsafe extern "C-unwind" fn(&AnyObject, Sel, &NSEvent);

/// The `sendEvent:` implementation that was installed before ours.
static ORIGINAL_SEND_EVENT: OnceLock<SendEvent> = OnceLock::new();

extern "C" fn is_handling_send_event(_this: &AnyObject, _sel: Sel) -> Bool {
    Bool::new(HANDLING_SEND_EVENT.load(Ordering::Relaxed))
}

extern "C" fn set_handling_send_event(_this: &AnyObject, _sel: Sel, value: Bool) {
    HANDLING_SEND_EVENT.store(value.as_bool(), Ordering::Relaxed);
}

extern "C-unwind" fn send_event(this: &AnyObject, sel: Sel, event: &NSEvent) {
    let previous = HANDLING_SEND_EVENT.swap(true, Ordering::Relaxed);
    // Restores the flag even if the original unwinds.
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            HANDLING_SEND_EVENT.store(self.0, Ordering::Relaxed);
        }
    }
    let _restore = Restore(previous);
    if let Some(original) = ORIGINAL_SEND_EVENT.get() {
        // SAFETY: `original` is the previous `sendEvent:` implementation of
        // this class, with the same signature, called with the same arguments.
        unsafe { original(this, sel, event) };
    }
}

/// Makes the shared `NSApplication` implement CEF's `CefAppProtocol`.
///
/// Adds `isHandlingSendEvent` and `setHandlingSendEvent:` to the application's
/// class (a method that already exists is left alone) and wraps `sendEvent:`
/// so the flag is set while an event is dispatched. The wrapper calls the
/// implementation that was installed before it (winit's, if it ran first),
/// and winit chains onto it if winit installs its override later. Safe to call
/// more than once. Call it before CEF is initialized.
pub fn install_app_protocol(mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    let class = app.class();
    let class_ptr = std::ptr::from_ref(class).cast_mut();

    // SAFETY (all three transmutes): the function items have exactly the
    // signature of the method they implement, as the type encodings below say.
    let getter = unsafe {
        mem::transmute::<extern "C" fn(&AnyObject, Sel) -> Bool, Imp>(is_handling_send_event)
    };
    let setter = unsafe {
        mem::transmute::<extern "C" fn(&AnyObject, Sel, Bool), Imp>(set_handling_send_event)
    };
    let wrapper = unsafe {
        mem::transmute::<extern "C-unwind" fn(&AnyObject, Sel, &NSEvent), Imp>(send_event)
    };

    if class.instance_method(sel!(isHandlingSendEvent)).is_none() {
        // SAFETY: `class_ptr` is a live class, the selector and encoding match
        // the implementation (`BOOL (id, SEL)`).
        unsafe {
            class_addMethod(
                class_ptr,
                sel!(isHandlingSendEvent),
                getter,
                c"c@:".as_ptr(),
            )
        };
    }
    if class.instance_method(sel!(setHandlingSendEvent:)).is_none() {
        // SAFETY: as above, for `void (id, SEL, BOOL)`.
        unsafe {
            class_addMethod(
                class_ptr,
                sel!(setHandlingSendEvent:),
                setter,
                c"v@:c".as_ptr(),
            )
        };
    }

    if let Some(method) = class.instance_method(sel!(sendEvent:)) {
        // SAFETY: reading the current implementation to compare it.
        let current = method.implementation();
        #[allow(unknown_lints, unpredictable_function_pointer_comparisons)]
        if current != wrapper && ORIGINAL_SEND_EVENT.get().is_none() {
            // SAFETY: `wrapper` has the signature of `sendEvent:` and calls the
            // previous implementation, so it is not less safe than it.
            let original = unsafe { method.set_implementation(wrapper) };
            // SAFETY: `original` is a `sendEvent:` implementation.
            let original = unsafe { mem::transmute::<Imp, SendEvent>(original) };
            let _ = ORIGINAL_SEND_EVENT.set(original);
        }
    }
}
