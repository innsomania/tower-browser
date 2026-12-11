//! Load start, end and failure of a view's main frame.

use std::sync::Arc;

use cef::{Browser, CefString, Errorcode, Frame, ImplFrame, LoadHandler, TransitionType, *};
use engine_api::{EngineEvent, Url, ViewId};

use crate::{Inner, cosmetic, error_page, lock, login_bridge};

fn main_frame_url(frame: &Frame) -> Option<Url> {
    Url::parse(&CefString::from(&frame.url()).to_string()).ok()
}

impl TowerLoadHandler {
    /// Puts the login bridge script into the main frame of a web page of an
    /// unprotected view, with a new nonce; any other page gets no script and
    /// no nonce (its bridge messages are then ignored).
    fn inject_login_bridge(&self, frame: &Frame, url: &Url) {
        if !login_bridge::should_inject(self.inner.is_protected_view(self.view), url) {
            lock(&self.inner.login_nonces).remove(&self.view);
            return;
        }
        let nonce = login_bridge::new_nonce();
        let script = login_bridge::bridge_script(&nonce);
        lock(&self.inner.login_nonces).insert(self.view, nonce);
        frame.execute_java_script(Some(&CefString::from(script.as_str())), None, 0);
    }
}

impl TowerLoadHandler {
    /// Cosmetic hiding for a main frame at `url`: puts the host rules into the
    /// page (once; a style element that exists is kept) and, at the end of
    /// the load (`finished`), starts the collector of class and id names with
    /// a new nonce. At the start of a load the old nonce is dropped first, so
    /// reports of the previous page are ignored. Nothing is injected without
    /// a policy or for a page that gets no hiding.
    ///
    /// Scriptlets: at the start of the load only (never at the end), the
    /// policy's `injected_script` runs as is in the main frame before the host
    /// rules, even when there are no hide selectors; same gates as the rules.
    /// Subframes are not covered yet.
    fn inject_cosmetic(&self, frame: &Frame, url: &Url, finished: bool) {
        if !finished {
            lock(&self.inner.cosmetic_nonces).remove(&self.view);
        }
        let policy = lock(&self.inner.policy).clone();
        let Some(policy) = policy.filter(|_| cosmetic::should_inject(url)) else {
            lock(&self.inner.cosmetic_nonces).remove(&self.view);
            return;
        };
        let Some(hiding) = policy.cosmetic_hiding(url) else {
            lock(&self.inner.cosmetic_nonces).remove(&self.view);
            return;
        };
        if let Some(script) = cosmetic::scriptlet_script(&hiding, finished) {
            frame.execute_java_script(Some(&CefString::from(script)), None, 0);
        }
        if let Some(script) = cosmetic::host_script(&cosmetic::rules(&hiding.hide_selectors)) {
            frame.execute_java_script(Some(&CefString::from(script.as_str())), None, 0);
        }
        if finished && !hiding.generichide {
            let nonce = login_bridge::new_nonce();
            let script = cosmetic::collector_script(&nonce);
            lock(&self.inner.cosmetic_nonces).insert(self.view, nonce);
            frame.execute_java_script(Some(&CefString::from(script.as_str())), None, 0);
        } else if finished {
            lock(&self.inner.cosmetic_nonces).remove(&self.view);
        }
    }
}

wrap_load_handler! {
    pub struct TowerLoadHandler {
        view: ViewId,
        inner: Arc<Inner>,
    }

    impl LoadHandler {
        fn on_loading_state_change(
            &self,
            _browser: Option<&mut Browser>,
            _is_loading: ::std::os::raw::c_int,
            can_go_back: ::std::os::raw::c_int,
            can_go_forward: ::std::os::raw::c_int,
        ) {
            self.inner.emit(EngineEvent::NavigationStateChanged {
                view: self.view,
                can_go_back: can_go_back == 1,
                can_go_forward: can_go_forward == 1,
            });
        }

        fn on_load_start(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _transition_type: TransitionType,
        ) {
            if let Some(frame) = frame
                && frame.is_main() == 1
                && let Some(url) = main_frame_url(frame)
            {
                // A new page ends the requests the old one still had waiting.
                self.inner.deny_view_permissions(self.view);
                // The error page starting is not a load of the tab; any other
                // start (a retry, a new address) ends the error page.
                let mut pages = lock(&self.inner.error_pages);
                if pages.contains_key(&self.view) {
                    if url.scheme() == "data" {
                        return;
                    }
                    pages.remove(&self.view);
                }
                drop(pages);
                lock(&self.inner.load_percents).remove(&self.view);
                self.inject_cosmetic(frame, &url, false);
                self.inner.emit(EngineEvent::LoadStarted { view: self.view, url });
            }
        }

        fn on_load_end(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _http_status_code: ::std::os::raw::c_int,
        ) {
            if let Some(frame) = frame
                && frame.is_main() == 1
                && let Some(url) = main_frame_url(frame)
            {
                // CEF also ends the load that just failed; neither that nor
                // the error page's own end is a finished page.
                let hidden = lock(&self.inner.error_pages)
                    .get(&self.view)
                    .is_some_and(|failed| url.scheme() == "data" || url == *failed);
                if !hidden {
                    self.inject_login_bridge(frame, &url);
                    self.inject_cosmetic(frame, &url, true);
                    self.inner.emit(EngineEvent::LoadFinished { view: self.view, url });
                }
            }
        }

        fn on_load_error(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            error_code: Errorcode,
            error_text: Option<&CefString>,
            failed_url: Option<&CefString>,
        ) {
            // A navigation replaced by a newer one is not an error.
            if error_code == Errorcode::ABORTED {
                return;
            }
            let Some(frame) = frame.filter(|f| f.is_main() == 1) else {
                return;
            };
            if let Some(url) = failed_url.and_then(|u| Url::parse(&u.to_string()).ok()) {
                let text = error_text.map(ToString::to_string).unwrap_or_default();
                self.inner.emit(EngineEvent::LoadFailed {
                    view: self.view,
                    url: url.clone(),
                    error: format!("{text} ({})", error_code.get_raw()),
                });
                // Show the error page in the frame; the core keeps the failed
                // URL (this page's address, title and load are hidden).
                let detail = error_page::describe(error_code.get_raw(), &text);
                let page = error_page::data_url(&url, &detail);
                lock(&self.inner.error_pages).insert(self.view, url);
                frame.load_url(Some(&CefString::from(page.as_str())));
            }
        }
    }
}
