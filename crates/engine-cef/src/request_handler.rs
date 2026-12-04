//! Subresource privacy checks on real requests.
//!
//! Each view's client hands CEF a request handler. CEF asks it for a
//! resource request handler per request; `on_before_resource_load` then runs
//! the policy the app installed with `set_request_policy`. A blocked request
//! is cancelled; a request the policy answers with a stand-in resource
//! ([`RequestDecision::Substitute`], from uBO `$redirect=` rules) is not sent:
//! the same handler's `resource_handler` serves the stand-in locally. Main-frame navigations are never checked by that policy; iframes
//! are.
//!
//! Main-frame navigations go through the navigation guard instead, in
//! `RequestHandler::on_before_browse`. It is chosen over the `MAIN_FRAME` case of
//! `on_before_resource_load` because CEF calls it on the UI thread before the
//! request exists (no network traffic for a blocked page, redirects included),
//! it says whether the navigation was a user gesture (needed for "Continue
//! anyway", see `warning_page`) and cancelling there is the documented way to
//! stop a navigation.

use std::sync::{Arc, Mutex};

use cef::wrapper::stream_resource_handler::StreamResourceHandler;
use cef::{
    Browser, Callback, CefString, Frame, ImplBrowser, ImplFrame, ImplRequest, Request,
    RequestHandler, ResourceRequestHandler, ReturnValue, *,
};
use engine_api::{
    EngineEvent, NavigationGuard, RequestDecision, RequestPolicy, ResourceRequest, ResourceType,
    Substitute, Url, ViewId,
};

use crate::protection::RefuseCookies;
use crate::warning_page::{self, Gate, Verdict};
use crate::{Inner, lock};

/// Maps CEF's resource type. `None` for the main document, which is never
/// checked.
fn map_type(kind: cef::ResourceType) -> Option<ResourceType> {
    if kind == cef::ResourceType::MAIN_FRAME
        || kind == cef::ResourceType::NAVIGATION_PRELOAD_MAIN_FRAME
    {
        return None;
    }
    Some(
        if kind == cef::ResourceType::SUB_FRAME
            || kind == cef::ResourceType::NAVIGATION_PRELOAD_SUB_FRAME
        {
            ResourceType::Document
        } else if kind == cef::ResourceType::SCRIPT {
            ResourceType::Script
        } else if kind == cef::ResourceType::STYLESHEET {
            ResourceType::Stylesheet
        } else if kind == cef::ResourceType::IMAGE || kind == cef::ResourceType::FAVICON {
            ResourceType::Image
        } else if kind == cef::ResourceType::FONT_RESOURCE {
            ResourceType::Font
        } else if kind == cef::ResourceType::MEDIA {
            ResourceType::Media
        } else if kind == cef::ResourceType::XHR {
            ResourceType::Xhr
        } else {
            ResourceType::Other
        },
    )
}

/// Parses `url` and keeps only http(s) (`data:`, `blob:`, `chrome:`,
/// `devtools:` and the like are never checked).
fn checkable_url(url: &str) -> Option<Url> {
    let url = Url::parse(url).ok()?;
    matches!(url.scheme(), "http" | "https").then_some(url)
}

/// What to do with a subresource request.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    /// Load from the network.
    Allow,
    /// Cancel the request.
    Cancel,
    /// Do not send it; answer locally with this.
    Substitute(Substitute),
}

/// Runs `policy` once for a subresource and reports a block or substitution
/// through `emit` (one event either way).
fn check(
    policy: Option<Arc<dyn RequestPolicy>>,
    view: ViewId,
    url: &str,
    resource_type: Option<ResourceType>,
    first_party: impl FnOnce() -> Option<Url>,
    emit: impl FnOnce(EngineEvent),
) -> Outcome {
    let (Some(policy), Some(resource_type), Some(url)) =
        (policy, resource_type, checkable_url(url))
    else {
        return Outcome::Allow;
    };
    let request = ResourceRequest {
        view,
        url,
        resource_type,
        first_party: first_party(),
    };
    let outcome = match policy.decide(&request) {
        RequestDecision::Block => Outcome::Cancel,
        RequestDecision::Substitute(substitute) => Outcome::Substitute(substitute),
        _ => return Outcome::Allow,
    };
    crate::resource::diag(|| {
        let what = if matches!(outcome, Outcome::Cancel) {
            "blocked"
        } else {
            "redirected"
        };
        format!("{what} {resource_type:?} in {view:?}: {}", request.url)
    });
    emit(EngineEvent::ResourceBlocked {
        view,
        url: request.url,
    });
    outcome
}

/// A CEF resource handler answering with `substitute` (status 200, its MIME
/// type, readable cross-origin).
fn substitute_handler(substitute: &Substitute) -> Option<ResourceHandler> {
    let mut body = substitute.body.clone();
    // CEF copies the bytes into the reader; `body` lives until after the call.
    let stream = stream_reader_create_for_data(body.as_mut_ptr(), body.len())?;
    let mut headers = CefStringMultimap::new();
    headers.append("Access-Control-Allow-Origin", "*");
    Some(StreamResourceHandler::new(
        200,
        "OK".to_owned(),
        substitute.mime.clone(),
        Some(headers),
        Some(stream),
    ))
}

/// The URL to warn about when a main-frame navigation to `url` is dangerous
/// and not allowed by the user; `None` to let it proceed. Only `http(s)` is
/// checked.
fn warn_url(
    guard: Option<Arc<dyn NavigationGuard>>,
    gate: &Mutex<Gate>,
    view: ViewId,
    url: &str,
    user_gesture: bool,
    from_warning: bool,
) -> Option<Url> {
    let (guard, url) = (guard?, checkable_url(url)?);
    let dangerous = guard.is_dangerous(&url);
    let verdict = lock(gate).decide(view, &url, dangerous, user_gesture, from_warning);
    (verdict == Verdict::Warn).then_some(url)
}

wrap_resource_request_handler! {
    struct TowerResourceRequestHandler {
        view: ViewId,
        inner: Arc<Inner>,
        // Set by `on_before_resource_load`, served by `resource_handler`.
        substitute: Arc<Mutex<Option<Substitute>>>,
    }

    impl ResourceRequestHandler {
        // A protected window never sends or saves a cookie (see `protection`).
        fn cookie_access_filter(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
        ) -> Option<CookieAccessFilter> {
            self.inner
                .is_protected_view(self.view)
                .then(|| RefuseCookies::new(true))
        }

        fn on_before_resource_load(
            &self,
            browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _callback: Option<&mut Callback>,
        ) -> ReturnValue {
            let Some(request) = request else {
                return ReturnValue::CONTINUE;
            };
            // Clone the policy out so `decide` runs without the lock held.
            let policy = lock(&self.inner.policy).clone();
            let url = CefString::from(&request.url()).to_string();
            let outcome = check(
                policy,
                self.view,
                &url,
                map_type(request.resource_type()),
                || {
                    let frame = browser.and_then(|b| b.main_frame())?;
                    Url::parse(&CefString::from(&frame.url()).to_string()).ok()
                },
                |event| self.inner.emit(event),
            );
            match outcome {
                Outcome::Cancel => ReturnValue::CANCEL,
                Outcome::Substitute(substitute) => {
                    *lock(&self.substitute) = Some(substitute);
                    ReturnValue::CONTINUE
                }
                Outcome::Allow => ReturnValue::CONTINUE,
            }
        }

        // The stand-in for a substituted request; `None` loads normally.
        fn resource_handler(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
        ) -> Option<ResourceHandler> {
            let substitute = lock(&self.substitute).take()?;
            substitute_handler(&substitute)
        }
    }
}

wrap_request_handler! {
    pub struct TowerRequestHandler {
        view: ViewId,
        inner: Arc<Inner>,
    }

    impl RequestHandler {
        fn on_before_browse(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            user_gesture: ::std::os::raw::c_int,
            _is_redirect: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            let (Some(frame), Some(request)) = (frame, request) else {
                return 0;
            };
            if frame.is_main() != 1 {
                return 0;
            }
            // Clone the guard out so `is_dangerous` runs without the lock held.
            let guard = lock(&self.inner.guard).clone();
            let target = CefString::from(&request.url()).to_string();
            let from_warning = CefString::from(&frame.url()).to_string().starts_with("data:");
            let Some(blocked) = warn_url(
                guard,
                &self.inner.gate,
                self.view,
                &target,
                user_gesture == 1,
                from_warning,
            ) else {
                return 0;
            };
            crate::resource::diag(|| format!("dangerous site in {:?}: {blocked}", self.view));
            // The warning page is not the tab's page (see `error_page`): the
            // tab keeps the blocked URL.
            let page = warning_page::data_url(&blocked);
            lock(&self.inner.error_pages).insert(self.view, blocked);
            frame.load_url(Some(&CefString::from(page.as_str())));
            1
        }

        fn resource_request_handler(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            _is_navigation: ::std::os::raw::c_int,
            _is_download: ::std::os::raw::c_int,
            _request_initiator: Option<&CefString>,
            _disable_default_handling: Option<&mut ::std::os::raw::c_int>,
        ) -> Option<ResourceRequestHandler> {
            Some(TowerResourceRequestHandler::new(self.view, self.inner.clone(), Arc::default()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Counting {
        calls: AtomicUsize,
        answer: fn() -> RequestDecision,
        seen: Mutex<Vec<ResourceRequest>>,
    }

    impl Counting {
        fn new(block: bool) -> Arc<Self> {
            Self::answering(if block {
                || RequestDecision::Block
            } else {
                || RequestDecision::Allow
            })
        }

        fn answering(answer: fn() -> RequestDecision) -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                answer,
                seen: Mutex::new(Vec::new()),
            })
        }
    }

    impl RequestPolicy for Counting {
        fn decide(&self, request: &ResourceRequest) -> RequestDecision {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.seen.lock().unwrap().push(request.clone());
            (self.answer)()
        }
    }

    fn run(
        policy: Option<Arc<dyn RequestPolicy>>,
        url: &str,
        kind: cef::ResourceType,
    ) -> (Outcome, Vec<EngineEvent>) {
        let mut events = Vec::new();
        let outcome = check(
            policy,
            ViewId(3),
            url,
            map_type(kind),
            || None,
            |e| events.push(e),
        );
        (outcome, events)
    }

    struct DangerHost(&'static str);
    impl NavigationGuard for DangerHost {
        fn is_dangerous(&self, url: &Url) -> bool {
            url.host_str() == Some(self.0)
        }
    }

    #[test]
    fn navigation_guard_warns_once_per_dangerous_http_navigation() {
        let guard: Arc<dyn NavigationGuard> = Arc::new(DangerHost("bad.test"));
        let gate = Mutex::new(Gate::default());
        let warn = |url: &str, gesture, from_warning| {
            warn_url(
                Some(guard.clone()),
                &gate,
                ViewId(1),
                url,
                gesture,
                from_warning,
            )
        };
        assert_eq!(
            warn("https://bad.test/x", false, false),
            Some(Url::parse("https://bad.test/x").unwrap())
        );
        assert_eq!(warn("https://ok.test/", false, false), None);
        assert_eq!(warn("data:text/html,bad.test", false, false), None);
        assert_eq!(warn("about:blank", true, false), None);
        // Continue anyway: a click on the warning for exactly that URL.
        assert_eq!(warn("https://bad.test/x", true, true), None);
        assert_eq!(warn("https://bad.test/y", false, false), None);
        // No guard installed: everything proceeds.
        assert_eq!(
            warn_url(None, &gate, ViewId(2), "https://bad.test/", false, false),
            None
        );
    }

    #[test]
    fn maps_resource_types() {
        use cef::ResourceType as C;
        assert_eq!(map_type(C::MAIN_FRAME), None);
        assert_eq!(map_type(C::SUB_FRAME), Some(ResourceType::Document));
        assert_eq!(map_type(C::SCRIPT), Some(ResourceType::Script));
        assert_eq!(map_type(C::STYLESHEET), Some(ResourceType::Stylesheet));
        assert_eq!(map_type(C::IMAGE), Some(ResourceType::Image));
        assert_eq!(map_type(C::FONT_RESOURCE), Some(ResourceType::Font));
        assert_eq!(map_type(C::MEDIA), Some(ResourceType::Media));
        assert_eq!(map_type(C::XHR), Some(ResourceType::Xhr));
        assert_eq!(map_type(C::PING), Some(ResourceType::Other));
        assert_eq!(map_type(C::SUB_RESOURCE), Some(ResourceType::Other));
    }

    #[test]
    fn only_http_and_https_are_checked() {
        assert!(checkable_url("https://a.test/x.js").is_some());
        assert!(checkable_url("http://a.test/").is_some());
        for u in [
            "data:text/plain,hi",
            "blob:https://a.test/1",
            "chrome://x",
            "devtools://y",
            "not a url",
        ] {
            assert!(checkable_url(u).is_none(), "{u}");
        }
    }

    #[test]
    fn main_frame_and_other_schemes_skip_the_policy() {
        let p = Counting::new(true);
        let (outcome, events) = run(
            Some(p.clone()),
            "https://a.test/",
            cef::ResourceType::MAIN_FRAME,
        );
        assert!(outcome == Outcome::Allow && events.is_empty());
        let (outcome, events) = run(Some(p.clone()), "data:,x", cef::ResourceType::IMAGE);
        assert!(outcome == Outcome::Allow && events.is_empty());
        assert_eq!(p.calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn no_policy_allows() {
        let (outcome, events) = run(None, "https://a.test/x.js", cef::ResourceType::SCRIPT);
        assert!(outcome == Outcome::Allow && events.is_empty());
    }

    #[test]
    fn block_decides_once_and_emits_once() {
        let p = Counting::new(true);
        let (outcome, events) = run(
            Some(p.clone()),
            "https://t.test/ad.js",
            cef::ResourceType::SCRIPT,
        );
        assert_eq!(outcome, Outcome::Cancel);
        assert_eq!(p.calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            events,
            vec![EngineEvent::ResourceBlocked {
                view: ViewId(3),
                url: Url::parse("https://t.test/ad.js").unwrap()
            }]
        );
        let seen = p.seen.lock().unwrap();
        assert_eq!(seen[0].resource_type, ResourceType::Script);
        assert_eq!(seen[0].view, ViewId(3));
    }

    #[test]
    fn substitute_decides_once_and_emits_once() {
        let p = Counting::answering(|| {
            RequestDecision::Substitute(Substitute {
                mime: "application/javascript".to_owned(),
                body: b"/*noop*/".to_vec(),
            })
        });
        let (outcome, events) = run(
            Some(p.clone()),
            "https://t.test/ima.js",
            cef::ResourceType::SCRIPT,
        );
        assert_eq!(
            outcome,
            Outcome::Substitute(Substitute {
                mime: "application/javascript".to_owned(),
                body: b"/*noop*/".to_vec(),
            })
        );
        assert_eq!(p.calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            events,
            vec![EngineEvent::ResourceBlocked {
                view: ViewId(3),
                url: Url::parse("https://t.test/ima.js").unwrap()
            }]
        );
    }

    #[test]
    fn allow_emits_nothing_and_iframes_are_documents() {
        let p = Counting::new(false);
        let (outcome, events) = run(
            Some(p.clone()),
            "https://a.test/f.html",
            cef::ResourceType::SUB_FRAME,
        );
        assert!(outcome == Outcome::Allow && events.is_empty());
        assert_eq!(p.calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            p.seen.lock().unwrap()[0].resource_type,
            ResourceType::Document
        );
    }
}
