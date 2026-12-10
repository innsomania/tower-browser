//! Address, title, favicon and full-screen changes of a view.
//!
//! Full screen: when the page asks for it (a video's full-screen button,
//! `requestFullscreen()`), CEF calls `on_fullscreen_mode_change`; the engine
//! only reports `FullscreenChanged`. The app makes the page fill the window
//! and hides its own chrome; `ExitFullscreen` (see `command_handler`) makes the
//! page leave full screen again.

use std::sync::Arc;

use cef::{
    Browser, CefString, CefStringList, DisplayHandler, Frame, ImplBrowser, ImplBrowserHost,
    ImplDisplayHandler, WrapDisplayHandler, *,
};
use engine_api::{EngineEvent, Url, ViewId};

use crate::cosmetic::{self, Report};
use crate::favicon::{self, FaviconDownload};
use crate::login_bridge::{self, Message};
use crate::{Inner, lock};

impl TowerDisplayHandler {
    /// A console message that is not the login bridge's: swallowed (1) when it
    /// is a report of the cosmetic collector, otherwise normal handling (0).
    /// A report is answered only when its nonce is the one of the view's
    /// current load; the page address is read from the main frame here.
    fn on_cosmetic_report(&self, browser: Option<&mut Browser>, text: &str) -> i32 {
        let nonce = lock(&self.inner.cosmetic_nonces).get(&self.view).cloned();
        match cosmetic::parse_message(text, nonce.as_deref()) {
            Report::NotOurs => 0,
            Report::Ignored => 1,
            Report::Names { classes, ids } => {
                let Some(frame) = browser.and_then(|b| b.main_frame()) else {
                    return 1;
                };
                let policy = lock(&self.inner.policy).clone();
                if let (Some(policy), Some(url)) = (policy, login_bridge::frame_url(&frame))
                    && cosmetic::should_inject(&url)
                {
                    let selectors = policy.generic_hiding(&url, &classes, &ids);
                    if let Some(script) = cosmetic::append_script(&cosmetic::rules(&selectors)) {
                        frame.execute_java_script(Some(&CefString::from(script.as_str())), None, 0);
                    }
                }
                1
            }
        }
    }
}

/// The whole-number percent (0..=100) of CEF's progress (0.0..=1.0), or `None`
/// when it equals the percent `last` sent for the view (no repeated events).
/// A value that is not a number counts as 0; out-of-range values are clamped.
fn next_percent(last: Option<u8>, progress: f64) -> Option<u8> {
    let progress = if progress.is_nan() { 0.0 } else { progress };
    // Clamped to 0..=100 first, so the cast cannot truncate or wrap.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let percent = (progress * 100.0).round().clamp(0.0, 100.0) as u8;
    (last != Some(percent)).then_some(percent)
}

wrap_display_handler! {
    pub struct TowerDisplayHandler {
        view: ViewId,
        inner: Arc<Inner>,
    }

    impl DisplayHandler {
        fn on_address_change(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            url: Option<&CefString>,
        ) {
            // Subframes do not change the address bar.
            let main = frame.is_some_and(|f| f.is_main() == 1);
            if let (true, Some(url)) = (main, url)
                && let Ok(url) = Url::parse(&url.to_string())
            {
                // The error page's own address is not the tab's address.
                let hidden = url.scheme() == "data"
                    && lock(&self.inner.error_pages).contains_key(&self.view);
                if !hidden {
                    self.inner.emit(EngineEvent::UrlChanged { view: self.view, url });
                }
            }
        }

        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            // The error page's own title is not the tab's title.
            if let Some(title) = title
                && !lock(&self.inner.error_pages).contains_key(&self.view)
            {
                self.inner.emit(EngineEvent::TitleChanged {
                    view: self.view,
                    title: title.to_string(),
                });
            }
        }

        /// A console message of any frame. Messages of the login bridge (see
        /// `login_bridge`) are always swallowed (they carry a password) and
        /// never logged; every other message keeps CEF's normal handling.
        fn on_console_message(
            &self,
            browser: Option<&mut Browser>,
            _level: LogSeverity,
            message: Option<&CefString>,
            _source: Option<&CefString>,
            _line: i32,
        ) -> i32 {
            let Some(message) = message else {
                return 0;
            };
            let mut text = message.to_string();
            let nonce = lock(&self.inner.login_nonces).get(&self.view).cloned();
            let parsed = login_bridge::parse_message(&text, nonce.as_deref());
            if parsed == Message::NotOurs {
                return self.on_cosmetic_report(browser, &text);
            }
            zeroize::Zeroize::zeroize(&mut text);
            // The origin comes from the main frame, read here, never from the page.
            let url = browser
                .and_then(|b| b.main_frame())
                .and_then(|f| login_bridge::frame_url(&f))
                .filter(|u| {
                    login_bridge::should_inject(self.inner.is_protected_view(self.view), u)
                });
            match (parsed, url) {
                (Message::FormSeen, Some(_)) => {
                    self.inner.emit(EngineEvent::LoginFormSeen { view: self.view });
                }
                (Message::Submit { username, password }, Some(url)) => {
                    self.inner.emit(EngineEvent::LoginSubmitted {
                        view: self.view,
                        url,
                        username,
                        password,
                    });
                }
                _ => {}
            }
            1
        }

        /// The load progress of the view changed (0.0 to 1.0); sent as a whole
        /// percent, and only when that percent changed.
        fn on_loading_progress_change(&self, _browser: Option<&mut Browser>, progress: f64) {
            let percent = {
                let mut last = lock(&self.inner.load_percents);
                let Some(percent) = next_percent(last.get(&self.view).copied(), progress) else {
                    return;
                };
                last.insert(self.view, percent);
                percent
            };
            self.inner.emit(EngineEvent::LoadProgress { view: self.view, percent });
        }

        /// The page entered or left full screen.
        fn on_fullscreen_mode_change(&self, _browser: Option<&mut Browser>, fullscreen: i32) {
            self.inner.emit(EngineEvent::FullscreenChanged {
                view: self.view,
                fullscreen: fullscreen != 0,
            });
        }

        /// The page announced its icons. The best candidate is downloaded by
        /// the browser host; the answer arrives later in `FaviconDownload`.
        fn on_favicon_urlchange(
            &self,
            browser: Option<&mut Browser>,
            icon_urls: Option<&mut CefStringList>,
        ) {
            let (Some(browser), Some(icon_urls)) = (browser, icon_urls) else {
                return;
            };
            // Read the list in place: the borrowed handle is not freed.
            let list: *mut cef::sys::_cef_string_list_t = icon_urls.into();
            let urls: Vec<String> = CefStringList::from(list).into_iter().collect();
            let Some(url) = favicon::pick(&urls) else {
                return;
            };
            if let Some(host) = browser.host() {
                let mut callback = FaviconDownload::new(self.view, self.inner.clone());
                host.download_image(
                    Some(&CefString::from(url.as_str())),
                    1,
                    favicon::MAX_SIZE,
                    0,
                    Some(&mut callback),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::next_percent;

    #[test]
    fn converts_to_whole_percent_and_clamps() {
        assert_eq!(next_percent(None, 0.0), Some(0));
        assert_eq!(next_percent(None, 0.404), Some(40));
        assert_eq!(next_percent(None, 1.0), Some(100));
        assert_eq!(next_percent(None, 1.7), Some(100));
        assert_eq!(next_percent(None, -0.3), Some(0));
        assert_eq!(next_percent(None, f64::NAN), Some(0));
    }

    #[test]
    fn sends_only_when_the_percent_changes() {
        assert_eq!(next_percent(Some(40), 0.401), None);
        assert_eq!(next_percent(Some(40), 0.41), Some(41));
        assert_eq!(next_percent(Some(100), 1.0), None);
    }
}
