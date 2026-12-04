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
//!   like are denied without asking (`PermissionHandler`, never reported to
//!   the app). Normal and private windows ask the user through the app
//!   instead, see `permissions`.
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
use crate::permissions::{self, Answer, Decision};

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

// Permission requests (see `permissions`): a protected view denies every one
// without asking; any other view hands camera, microphone, location and
// notification requests to the app and denies everything else.
wrap_permission_handler! {
    pub struct TowerPermissionHandler {
        view: ViewId,
        inner: Arc<Inner>,
    }

    impl PermissionHandler {
        fn on_request_media_access_permission(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            requesting_origin: Option<&CefString>,
            requested_permissions: u32,
            callback: Option<&mut MediaAccessCallback>,
        ) -> ::std::os::raw::c_int {
            let Some(callback) = callback else {
                return 0;
            };
            let origin = requesting_origin.map(ToString::to_string).unwrap_or_default();
            let decision = permissions::decide(
                self.inner.is_protected_view(self.view),
                &origin,
                permissions::media_kinds(requested_permissions),
            );
            match decision {
                Decision::Deny => callback.cancel(),
                Decision::Ask { origin, kinds } => self.inner.ask_permission(
                    self.view,
                    origin,
                    kinds,
                    Answer::Media {
                        callback: callback.clone(),
                        bits: requested_permissions,
                    },
                    None,
                ),
            }
            1
        }

        fn on_show_permission_prompt(
            &self,
            _browser: Option<&mut Browser>,
            prompt_id: u64,
            requesting_origin: Option<&CefString>,
            requested_permissions: u32,
            callback: Option<&mut PermissionPromptCallback>,
        ) -> ::std::os::raw::c_int {
            let Some(callback) = callback else {
                return 0;
            };
            let origin = requesting_origin.map(ToString::to_string).unwrap_or_default();
            let decision = permissions::decide(
                self.inner.is_protected_view(self.view),
                &origin,
                permissions::prompt_kinds(requested_permissions),
            );
            match decision {
                Decision::Deny => callback.cont(PermissionRequestResult::DENY),
                Decision::Ask { origin, kinds } => self.inner.ask_permission(
                    self.view,
                    origin,
                    kinds,
                    Answer::Prompt {
                        callback: callback.clone(),
                    },
                    Some(prompt_id),
                ),
            }
            1
        }

        fn on_dismiss_permission_prompt(
            &self,
            _browser: Option<&mut Browser>,
            prompt_id: u64,
            _result: PermissionRequestResult,
        ) {
            self.inner.dismiss_permission_prompt(prompt_id);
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
