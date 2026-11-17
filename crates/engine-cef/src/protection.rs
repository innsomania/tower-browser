//! The limits of a protected window (the opt-in "protected room").
//!
//! A protected window is a private window (in-memory store, see `windows`)
//! plus these limits, applied to every view in it:
//!
//! - **Cookies:** every request gets a cookie access filter that refuses to
//!   send and to save any cookie, for the page and for all its subresources
//!   and redirects. `document.cookie` and web storage are NOT blocked: CEF
//!   cannot change a content setting's default in an incognito context
//!   (`RequestContext::set_content_setting` needs a non-incognito context for
//!   the default scope). What a page stores that way stays in memory, is never
//!   sent with a request (the filter above) and is dropped with the window.
//! - **Permissions:** camera, microphone, location, notifications and the
//!   like are denied without asking (`PermissionHandler`). Other windows keep
//!   CEF's default handling.
//!
//! There is no password manager and no extension system in the app, so there
//! is nothing to turn off for them. Downloads, history and the session are
//! handled by the app core (see `app-core`'s windows module).

use std::sync::Arc;

use cef::{
    Browser, CefString, Frame, ImplMediaAccessCallback, ImplPermissionPromptCallback,
    MediaAccessCallback, PermissionHandler, PermissionPromptCallback, PermissionRequestResult,
    Request, Response, *,
};
use engine_api::ViewId;

use crate::Inner;

/// Whether cookies may be sent or saved for a view: never in a protected one.
pub(crate) fn may_use_cookies(protected: bool) -> bool {
    !protected
}

// Refuses every cookie of a protected view.
wrap_cookie_access_filter! {
    pub struct RefuseCookies {
        protected: bool,
    }

    impl CookieAccessFilter {
        fn can_send_cookie(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            _cookie: Option<&Cookie>,
        ) -> ::std::os::raw::c_int {
            i32::from(may_use_cookies(self.protected))
        }

        fn can_save_cookie(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            _response: Option<&mut Response>,
            _cookie: Option<&Cookie>,
        ) -> ::std::os::raw::c_int {
            i32::from(may_use_cookies(self.protected))
        }
    }
}

// Denies every permission request of a protected view; for any other view it
// does nothing (CEF's default handling).
wrap_permission_handler! {
    pub struct OxiraPermissionHandler {
        view: ViewId,
        inner: Arc<Inner>,
    }

    impl PermissionHandler {
        fn on_request_media_access_permission(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _requesting_origin: Option<&CefString>,
            _requested_permissions: u32,
            callback: Option<&mut MediaAccessCallback>,
        ) -> ::std::os::raw::c_int {
            if !self.inner.is_protected_view(self.view) {
                return 0;
            }
            if let Some(callback) = callback {
                callback.cancel();
            }
            1
        }

        fn on_show_permission_prompt(
            &self,
            _browser: Option<&mut Browser>,
            _prompt_id: u64,
            _requesting_origin: Option<&CefString>,
            _requested_permissions: u32,
            callback: Option<&mut PermissionPromptCallback>,
        ) -> ::std::os::raw::c_int {
            if !self.inner.is_protected_view(self.view) {
                return 0;
            }
            if let Some(callback) = callback {
                callback.cont(PermissionRequestResult::DENY);
            }
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_protected_view_never_sends_or_saves_cookies() {
        assert!(!may_use_cookies(true));
    }

    #[test]
    fn other_views_keep_their_cookies() {
        assert!(may_use_cookies(false));
    }
}
