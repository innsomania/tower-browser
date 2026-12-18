//! Scheduled CEF message pump (CEF's "external message pump" pattern).
//!
//! CEF calls `on_schedule_message_pump_work(delay_ms)` from any thread when it
//! wants `do_message_loop_work` to run. The request is turned into a libdispatch
//! block on the main queue, so the work runs on the main thread after the delay.
//! The UI timer stays as a fallback (CEF's recommended maximum delay is 1/30 s).

use std::ffi::c_void;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use cef::*;

/// True from CEF's start until just before `cef::shutdown`.
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// True while `do_message_loop_work` runs (no re-entrant calls).
static RUNNING: AtomicBool = AtomicBool::new(false);
/// When the earliest scheduled pump is due; `None` if none is scheduled.
static PENDING: Mutex<Option<Instant>> = Mutex::new(None);

/// How long to wait before retrying when a pump arrives during another one.
const RETRY: Duration = Duration::from_millis(5);

type DispatchQueue = *const c_void;

unsafe extern "C" {
    static _dispatch_main_q: c_void;
    fn dispatch_time(when: u64, delta_ns: i64) -> u64;
    fn dispatch_after_f(
        when: u64,
        queue: DispatchQueue,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
    fn dispatch_async_f(
        queue: DispatchQueue,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
}

/// Allows scheduled pumps; call right after CEF started.
pub(crate) fn activate() {
    ACTIVE.store(true, Ordering::SeqCst);
}

/// Stops scheduled pumps; call before `cef::shutdown`.
pub(crate) fn deactivate() {
    ACTIVE.store(false, Ordering::SeqCst);
}

/// Runs one round of CEF work unless one is already running or CEF is not
/// active. Main thread only. Returns whether the work ran.
pub(crate) fn do_work() -> bool {
    if !ACTIVE.load(Ordering::SeqCst) || RUNNING.swap(true, Ordering::SeqCst) {
        return false;
    }
    cef::do_message_loop_work();
    RUNNING.store(false, Ordering::SeqCst);
    true
}

fn lock_pending() -> std::sync::MutexGuard<'static, Option<Instant>> {
    PENDING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Runs on the main queue when a scheduled pump is due.
extern "C" fn fire(_context: *mut c_void) {
    let now = Instant::now();
    {
        let mut pending = lock_pending();
        match *pending {
            // Due (or an earlier block already ran this request): run it.
            Some(due) if due <= now => *pending = None,
            // A later request is still waiting for its own block.
            _ => return,
        }
    }
    if !ACTIVE.load(Ordering::SeqCst) {
        return;
    }
    if !do_work() {
        schedule(RETRY);
    }
}

/// Asks the main thread to run `do_message_loop_work` after `delay`. Any thread.
fn schedule(delay: Duration) {
    if !ACTIVE.load(Ordering::SeqCst) {
        return;
    }
    let due = Instant::now() + delay;
    {
        let mut pending = lock_pending();
        // Coalesce: an earlier-or-equal pump is already scheduled.
        if pending.is_some_and(|p| p <= due) {
            return;
        }
        *pending = Some(due);
    }
    // SAFETY: `_dispatch_main_q` is libdispatch's main queue, valid for the
    // life of the process; `fire` ignores its context, which is null; the
    // block is called exactly once on the main thread.
    unsafe {
        let queue: DispatchQueue = std::ptr::addr_of!(_dispatch_main_q).cast();
        if delay.is_zero() {
            dispatch_async_f(queue, std::ptr::null_mut(), fire);
        } else {
            let ns = i64::try_from(delay.as_nanos()).unwrap_or(i64::MAX);
            dispatch_after_f(dispatch_time(0, ns), queue, std::ptr::null_mut(), fire);
        }
    }
}

wrap_browser_process_handler! {
    struct TowerBrowserProcessHandler;

    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            crate::widevine::request_widevine();
        }

        fn on_schedule_message_pump_work(&self, delay_ms: i64) {
            let delay = Duration::from_millis(u64::try_from(delay_ms).unwrap_or(0));
            schedule(delay);
        }
    }
}

wrap_app! {
    struct TowerApp;

    impl App {
        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(TowerBrowserProcessHandler::new())
        }
    }
}

/// The browser-process app that schedules the message pump.
pub(crate) fn app() -> App {
    TowerApp::new()
}
