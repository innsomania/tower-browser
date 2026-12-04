//! The warning shown instead of a dangerous site (no CEF types, so it is
//! unit-tested), and the in-memory "continue anyway" gate.
//!
//! `RequestHandler::on_before_browse` asks the app's [`NavigationGuard`]
//! about every main-frame navigation; a dangerous one is cancelled (so no
//! request for it is ever made) and this page is loaded into the frame as a
//! `data:` URL. Like the error page it is hidden from the core: the tab keeps
//! the blocked URL.
//!
//! "Go back" is a link with a tiny inline `history.back()`; without history it
//! opens `about:blank`. "Continue anyway" is a plain link to exactly the blocked
//! URL. There is no script bridge to Rust: the [`Gate`] allows that navigation
//! only when the view currently shows the warning for that exact URL, the
//! navigation starts from the warning page itself (a `data:` frame) and has a
//! user gesture. The allowance is the host, for that view only, kept in
//! memory for the session and never stored.
//!
//! [`NavigationGuard`]: engine_api::NavigationGuard

use std::collections::{HashMap, HashSet};

use engine_api::{Url, ViewId};

use crate::error_page::escape;

/// What to do with a main-frame navigation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// Let it proceed.
    Allow,
    /// Cancel it and show the warning page.
    Warn,
}

/// Per-view state of the warning: the URL whose warning is showing and the
/// hosts the user chose to continue to. In memory only.
#[derive(Debug, Default)]
pub(crate) struct Gate {
    warned: HashMap<ViewId, Url>,
    allowed: HashMap<ViewId, HashSet<String>>,
}

impl Gate {
    /// Decides one main-frame navigation of `view` to `url`. `dangerous` is the
    /// guard's answer; `user_gesture` and `from_warning` (the frame currently
    /// shows a `data:` page) say whether it was a click on our own page.
    pub(crate) fn decide(
        &mut self,
        view: ViewId,
        url: &Url,
        dangerous: bool,
        user_gesture: bool,
        from_warning: bool,
    ) -> Verdict {
        let host = url.host_str().unwrap_or_default();
        if !dangerous || self.allowed.get(&view).is_some_and(|h| h.contains(host)) {
            return Verdict::Allow;
        }
        if user_gesture && from_warning && self.warned.get(&view) == Some(url) {
            self.warned.remove(&view);
            self.allowed
                .entry(view)
                .or_default()
                .insert(host.to_owned());
            return Verdict::Allow;
        }
        self.warned.insert(view, url.clone());
        Verdict::Warn
    }

    /// Forgets everything about a closed view.
    pub(crate) fn forget(&mut self, view: ViewId) {
        self.warned.remove(&view);
        self.allowed.remove(&view);
    }
}

/// The host shown on the page: the URL's host, else the whole address.
fn host_of(url: &Url) -> String {
    url.host_str()
        .map_or_else(|| url.as_str().to_owned(), str::to_owned)
}

/// The HTML of the warning page for `blocked`. English, light and dark.
pub(crate) fn html(blocked: &Url) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<meta name=\"color-scheme\" content=\"light dark\">\
<title>Dangerous site blocked</title><style>\
:root{{--bg:#ffffff;--fg:#1d1d1f;--mute:rgba(29,29,31,.6);--btn:#1d1d1f;--btn-fg:#ffffff;--warn:#c4271b}}\
@media (prefers-color-scheme:dark){{:root{{--bg:#141417;--fg:#f5f5f7;--mute:rgba(245,245,247,.6);--btn:#f5f5f7;--btn-fg:#141417;--warn:#ff6a5e}}}}\
html,body{{height:100%;margin:0}}\
body{{background:var(--bg);color:var(--fg);font:14px/1.45 -apple-system,BlinkMacSystemFont,sans-serif;display:flex;align-items:center;justify-content:center}}\
main{{max-width:480px;padding:0 24px}}\
h1{{font-size:22px;font-weight:600;margin:0 0 6px;color:var(--warn)}}\
.host{{font-size:15px;font-weight:600;margin:0 0 14px;word-break:break-all}}\
.why{{color:var(--mute);margin:0 0 22px}}\
a.back{{display:inline-block;background:var(--btn);color:var(--btn-fg);text-decoration:none;font-weight:500;padding:8px 18px;border-radius:15px}}\
a.go{{display:block;margin-top:26px;color:var(--mute);font-size:12px}}\
a:focus-visible{{outline:2px solid var(--fg);outline-offset:2px}}\
</style></head><body><main>\
<h1>Dangerous site blocked</h1>\
<p class=\"host\">{host}</p>\
<p class=\"why\">{product} blocked this site because it is on a list of known phishing / harmful sites. \
It may try to steal your passwords or other personal information.</p>\
<a class=\"back\" href=\"about:blank\" onclick=\"if(history.length>1){{history.back();return false}}\">Go back</a>\
<a class=\"go\" rel=\"noreferrer\" href=\"{href}\">Continue anyway</a>\
</main></body></html>",
        product = engine_api::brand::PRODUCT_NAME,
        host = escape(&host_of(blocked)),
        href = escape(blocked.as_str()),
    )
}

/// `html` as a `data:` URL (plain ASCII, like the error page's).
pub(crate) fn data_url(blocked: &Url) -> String {
    crate::error_page::to_data_url(&html(blocked))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn page_names_the_host_and_has_both_actions() {
        let h = html(&u("https://phish.example/login"));
        assert!(h.contains("phish.example"));
        assert!(h.contains("known phishing / harmful sites"));
        assert!(h.contains(">Go back</a>"));
        assert!(h.contains("history.back()"));
        assert!(h.contains("href=\"https://phish.example/login\">Continue anyway</a>"));
        assert!(h.contains("prefers-color-scheme:dark"));
    }

    #[test]
    fn host_and_address_are_escaped() {
        // The URL parser percent-encodes quotes and angle brackets in the
        // path; the page escapes whatever is left (and a non-host address).
        let h = html(&u("https://a.test/\"><script>x</script>?q=<b>&r='"));
        assert!(!h.contains("<script>x"));
        assert!(!h.contains("<b>"));
        let odd = html(&u("data:text/html,<script>x</script>&\"'"));
        assert!(!odd.contains("<script>x"));
        assert!(odd.contains("&lt;script&gt;x&lt;/script&gt;&amp;&quot;"));
    }

    #[test]
    fn data_url_is_plain_ascii() {
        let url = data_url(&u("https://phish.example/"));
        assert!(url.starts_with("data:text/html;charset=utf-8,"));
        assert!(url.is_ascii() && !url.contains(' ') && !url.contains('"'));
    }

    #[test]
    fn safe_sites_are_allowed_and_dangerous_ones_warn() {
        let mut g = Gate::default();
        let v = ViewId(1);
        assert_eq!(
            g.decide(v, &u("https://ok.test/"), false, false, false),
            Verdict::Allow
        );
        assert_eq!(
            g.decide(v, &u("https://bad.test/"), true, false, false),
            Verdict::Warn
        );
    }

    #[test]
    fn continue_anyway_needs_the_warning_a_gesture_and_the_same_url() {
        let mut g = Gate::default();
        let v = ViewId(1);
        let bad = u("https://bad.test/a");
        // No warning shown yet: a gesture from a data page does not allow it.
        assert_eq!(g.decide(v, &bad, true, true, true), Verdict::Warn);
        // Reload / script navigation (no gesture) or from a normal page: warns.
        assert_eq!(g.decide(v, &bad, true, false, true), Verdict::Warn);
        assert_eq!(g.decide(v, &bad, true, true, false), Verdict::Warn);
        // A different URL of the same host is not the one on the warning page.
        assert_eq!(
            g.decide(v, &u("https://bad.test/other"), true, true, true),
            Verdict::Warn
        );
        // A click on the warning for exactly that URL is allowed.
        assert_eq!(
            g.decide(v, &u("https://bad.test/other"), true, true, true),
            Verdict::Allow
        );
    }

    #[test]
    fn continue_anyway_allows_only_that_host_in_that_view() {
        let mut g = Gate::default();
        let (v1, v2) = (ViewId(1), ViewId(2));
        let bad = u("https://bad.test/");
        assert_eq!(g.decide(v1, &bad, true, false, false), Verdict::Warn);
        assert_eq!(g.decide(v1, &bad, true, true, true), Verdict::Allow);
        // Later navigations to that host in that view pass, any path.
        assert_eq!(
            g.decide(v1, &u("https://bad.test/page"), true, false, false),
            Verdict::Allow
        );
        // Another dangerous host in the same view still warns.
        assert_eq!(
            g.decide(v1, &u("https://worse.test/"), true, false, false),
            Verdict::Warn
        );
        // The same host in another view still warns.
        assert_eq!(g.decide(v2, &bad, true, false, false), Verdict::Warn);
        // A closed view forgets the allowance.
        g.forget(v1);
        assert_eq!(g.decide(v1, &bad, true, false, false), Verdict::Warn);
    }
}
