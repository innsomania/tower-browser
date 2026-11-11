//! The only native (Objective-C) call the engine makes itself.

use std::ffi::c_void;
use std::ptr::NonNull;

use objc2_app_kit::NSView;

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
