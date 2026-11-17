//! The page bridge of the password manager: detects a login form and a login
//! submit in a page, and fills a saved login on the user's explicit choice.
//!
//! There is no renderer-process code in this engine, so the bridge is made of
//! two browser-side pieces:
//!
//! - **Injection.** When the main frame of a view finishes loading, the engine
//!   runs a small script in the page (`Frame::execute_java_script`) with a
//!   random per-load nonce. The script watches for a visible password field
//!   and for a submit (form `submit`, a click on a submit-like button, Enter
//!   in a password field), and reports through `console.log` with the format
//!   `__oxira_login__:<nonce>:<json>`.
//! - **Reports.** `DisplayHandler::on_console_message` gets every console
//!   message of every frame. A message with our prefix is parsed by
//!   [`parse_message`] and ALWAYS swallowed (the handler returns true), so
//!   CEF never prints or logs it: it carries a password. A message without
//!   our prefix is not ours and keeps its normal behaviour. The text of a
//!   bridge message is never logged.
//!
//! Where it runs: only the MAIN frame of `http` and `https` pages in normal
//! and private views ([`should_inject`]); never in a protected view; iframes
//! are skipped (a login form inside an iframe is not seen, not saved, not
//! filled).
//!
//! What a page can do: the script runs in the page's own JavaScript world, so
//! page scripts can read the nonce, replace `console.log` or send fake
//! reports. That is accepted: the origin of a login always comes from the
//! main frame URL the ENGINE reads on the browser side (never from the
//! message), so a forged report can only make the app offer to save a login
//! for the page's OWN origin; the user still has to press "Save", and the
//! app never fills without the user's choice. A report from an old page can
//! arrive after a navigation started; the origin is then the new page's.
//!
//! Filling: `FillLogin` is the only way a value gets into a page. The engine
//! re-reads the main frame URL and fills only when its origin equals the
//! origin of the command ([`fill_script_for`]), and never in a protected
//! view. Values are put into the script as JSON string literals with the
//! characters that could end a literal or a script escaped, then set on the
//! first visible password field and its username field, followed by `input`
//! and `change` events. The form is never submitted.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};

use engine_api::{Secret, Url};

/// Start of every message of the bridge.
pub(crate) const PREFIX: &str = "__oxira_login__:";

/// Longest bridge message accepted, in bytes; longer ones are ignored.
pub(crate) const MAX_MESSAGE: usize = 4096;

/// What a console message is, for the bridge.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Message {
    /// Not a bridge message: normal console behaviour.
    NotOurs,
    /// Ours, but wrong nonce, bad, empty or too large: swallowed, no effect.
    Ignored,
    /// The page has a visible password field.
    FormSeen,
    /// A login was submitted.
    Submit {
        /// Username as typed (may be empty).
        username: String,
        /// Password as typed (not empty).
        password: Secret,
    },
}

/// Reads a console message. `nonce` is the nonce of the view's current page
/// (`None` when no script was injected: every bridge message is then ignored).
pub(crate) fn parse_message(text: &str, nonce: Option<&str>) -> Message {
    let Some(rest) = text.strip_prefix(PREFIX) else {
        return Message::NotOurs;
    };
    if text.len() > MAX_MESSAGE {
        return Message::Ignored;
    }
    let Some(nonce) = nonce.filter(|n| !n.is_empty()) else {
        return Message::Ignored;
    };
    let Some((given, json)) = rest.split_once(':') else {
        return Message::Ignored;
    };
    if given != nonce {
        return Message::Ignored;
    }
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(json) else {
        return Message::Ignored;
    };
    // Values are moved out, not copied, so no stray copy of the password stays.
    let mut take = |key: &str| match value.get_mut(key).map(serde_json::Value::take) {
        Some(serde_json::Value::String(text)) => Some(text),
        _ => None,
    };
    match take("t").as_deref() {
        Some("seen") => Message::FormSeen,
        Some("submit") => {
            let username = take("u").unwrap_or_default();
            match take("p").filter(|p| !p.is_empty()) {
                Some(password) => Message::Submit {
                    username,
                    password: Secret::new(password),
                },
                None => Message::Ignored,
            }
        }
        _ => Message::Ignored,
    }
}

/// Whether the bridge script goes into a main frame at `url` of a view:
/// `http` and `https` pages, never in a protected view.
pub(crate) fn should_inject(protected: bool, url: &Url) -> bool {
    !protected && matches!(url.scheme(), "http" | "https")
}

/// A fresh random nonce (32 hex digits). It comes from the standard
/// library's randomly keyed hasher, which the operating system seeds.
pub(crate) fn new_nonce() -> String {
    let mut out = String::with_capacity(32);
    for _ in 0..2 {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u8(0);
        out.push_str(&format!("{:016x}", hasher.finish()));
    }
    out
}

/// A string as a JavaScript literal that is safe inside any script: JSON
/// escaping plus `<`, `>`, `&` and the line separators U+2028 / U+2029.
pub(crate) fn js_literal(value: &str) -> String {
    let json = serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned());
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        match c {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c => out.push(c),
        }
    }
    out
}

/// The script that fills `username` and `password`, or `None` when the fill
/// is refused: the main frame URL (read by the engine, just now) must have
/// the origin `origin`, and the view must not be protected.
pub(crate) fn fill_script_for(
    frame_url: &str,
    origin: &str,
    protected: bool,
    username: &str,
    password: &Secret,
) -> Option<String> {
    if protected || core_passwords::origin_of(frame_url).as_deref() != Some(origin) {
        return None;
    }
    // One pass over the fixed template: a value that contains a placeholder
    // text must not be replaced again.
    let (head, rest) = FILL_JS.split_once("%USER%")?;
    let (middle, tail) = rest.split_once("%PASS%")?;
    Some(format!(
        "{head}{}{middle}{}{}",
        js_literal(username),
        js_literal(password.expose()),
        tail.replace("%HELPERS%", HELPERS_JS)
    ))
}

/// The bridge script for a page whose reports use `nonce` (hex digits only).
pub(crate) fn bridge_script(nonce: &str) -> String {
    BRIDGE_JS
        .replace("%HELPERS%", HELPERS_JS)
        .replace("%NONCE%", nonce)
        .replace("%PREFIX%", PREFIX)
}

/// The main frame's URL, read from the frame itself.
pub(crate) fn frame_url(frame: &cef::Frame) -> Option<Url> {
    use cef::ImplFrame;
    Url::parse(&cef::CefString::from(&frame.url()).to_string()).ok()
}

/// Shared by both scripts: which fields are visible and which is the username.
const HELPERS_JS: &str = r#"
function vis(e) {
  var r = e.getBoundingClientRect();
  var s = getComputedStyle(e);
  return r.width > 0 && r.height > 0 && s.visibility !== 'hidden' && s.display !== 'none';
}
function visiblePasswords(root) {
  return Array.prototype.filter.call(root.querySelectorAll('input[type=password]'), vis);
}
function textLike(i) {
  var t = (i.getAttribute('type') || 'text').toLowerCase();
  return t === 'text' || t === 'email' || t === 'tel' || t === 'search' || t === 'url';
}
function usernameFor(pw, scope) {
  var roots = [scope, document];
  for (var k = 0; k < roots.length; k++) {
    var all = Array.prototype.filter.call(roots[k].querySelectorAll('input'), function (i) {
      return textLike(i) && vis(i);
    });
    var auto = all.filter(function (i) {
      return /(^|\s)(username|email)(\s|$)/i.test(i.getAttribute('autocomplete') || '');
    });
    if (auto.length) return auto[0];
    var before = all.filter(function (i) {
      return pw.compareDocumentPosition(i) & Node.DOCUMENT_POSITION_PRECEDING;
    });
    if (before.length) return before[before.length - 1];
  }
  return null;
}
"#;

/// Injected into the main frame of a page. `%NONCE%`, `%PREFIX%` and
/// `%HELPERS%` are filled in by [`bridge_script`].
const BRIDGE_JS: &str = r#"
(function () {
  'use strict';
  if (window !== window.top) return;
  try {
    if (document.__oxiraLogin) return;
    Object.defineProperty(document, '__oxiraLogin', { value: true });
  } catch (e) { return; }
  var log = console.log.bind(console);
  function send(o) {
    try { log('%PREFIX%%NONCE%:' + JSON.stringify(o)); } catch (e) {}
  }
  %HELPERS%
  var seen = false;
  var timer = 0;
  var observer = null;
  function check() {
    timer = 0;
    if (seen) return;
    if (visiblePasswords(document).length) {
      seen = true;
      if (observer) observer.disconnect();
      send({ t: 'seen' });
    }
  }
  function later() {
    if (!timer && !seen) timer = setTimeout(check, 400);
  }
  check();
  if (!seen && window.MutationObserver) {
    observer = new MutationObserver(later);
    observer.observe(document.documentElement, { childList: true, subtree: true, attributes: true });
  }
  var last = '';
  var lastAt = 0;
  function report(scope) {
    if (!scope) return;
    var filled = visiblePasswords(scope).filter(function (p) { return p.value; });
    if (!filled.length) return;
    var pw = filled.length >= 3 ? filled[1] : filled[0];
    var user = usernameFor(pw, scope);
    var u = user ? String(user.value || '').trim().slice(0, 256) : '';
    var key = u + '\n' + pw.value;
    var now = Date.now();
    if (key === last && now - lastAt < 1500) return;
    last = key;
    lastAt = now;
    send({ t: 'submit', u: u, p: pw.value });
  }
  function scopeOf(el) {
    if (el.form) return el.form;
    var f = el.closest && el.closest('form');
    if (f) return f;
    var n = el.parentElement;
    for (var i = 0; n && i < 8; i++, n = n.parentElement) {
      if (n.querySelector('input[type=password]')) return n;
    }
    return null;
  }
  document.addEventListener('submit', function (e) {
    if (e.target && e.target.querySelector) report(e.target);
  }, true);
  var loginWord = /log\s?-?in|sign\s?-?in|submit|continue|next|giri[sş]|oturum/i;
  document.addEventListener('click', function (e) {
    var t = e.target;
    var b = t && t.closest && t.closest('button, input[type=submit], input[type=button], input[type=image], [role=button]');
    if (!b) return;
    var type = (b.getAttribute('type') || '').toLowerCase();
    var inForm = !!(b.form || b.closest('form'));
    var submitLike = inForm
      ? (type === 'submit' || type === 'image' || (b.tagName === 'BUTTON' && type === ''))
      : loginWord.test((b.textContent || '') + ' ' + (b.getAttribute('aria-label') || '') + ' ' + (b.value || ''));
    if (submitLike) report(scopeOf(b));
  }, true);
  document.addEventListener('keydown', function (e) {
    var t = e.target;
    if (e.key === 'Enter' && t && t.tagName === 'INPUT' && (t.getAttribute('type') || '').toLowerCase() === 'password') {
      report(scopeOf(t));
    }
  }, true);
})();
"#;

/// Run by `FillLogin`. `%USER%`, `%PASS%` (JavaScript string literals) and
/// `%HELPERS%` are filled in by [`fill_script_for`].
const FILL_JS: &str = r#"
(function () {
  'use strict';
  var u = %USER%;
  var p = %PASS%;
  %HELPERS%
  var pws = visiblePasswords(document);
  if (!pws.length) return;
  var pw = pws[0];
  function put(el, value) {
    var setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
    setter.call(el, value);
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
  }
  var user = u ? usernameFor(pw, pw.form || document) : null;
  if (user) put(user, u);
  put(pw, p);
})();
"#;

#[cfg(test)]
mod tests {
    use super::*;

    const NONCE: &str = "0123456789abcdef0123456789abcdef";

    fn msg(body: &str) -> String {
        format!("{PREFIX}{NONCE}:{body}")
    }

    #[test]
    fn our_messages_are_read() {
        assert_eq!(
            parse_message(&msg(r#"{"t":"seen"}"#), Some(NONCE)),
            Message::FormSeen
        );
        assert_eq!(
            parse_message(&msg(r#"{"t":"submit","u":"ann","p":"pw:1"}"#), Some(NONCE)),
            Message::Submit {
                username: "ann".into(),
                password: Secret::new("pw:1"),
            }
        );
        // A username may be missing.
        assert!(matches!(
            parse_message(&msg(r#"{"t":"submit","p":"x"}"#), Some(NONCE)),
            Message::Submit { username, .. } if username.is_empty()
        ));
    }

    #[test]
    fn other_console_messages_are_not_ours() {
        for text in ["hello", "", "__oxira_login_:x", "[oxira] __oxira_login__:"] {
            assert_eq!(parse_message(text, Some(NONCE)), Message::NotOurs, "{text}");
        }
    }

    #[test]
    fn bad_ours_are_swallowed_and_ignored() {
        let long = format!(
            r#"{{"t":"submit","u":"{}","p":"x"}}"#,
            "a".repeat(MAX_MESSAGE)
        );
        for text in [
            // Wrong nonce.
            format!(r#"{PREFIX}other:{{"t":"seen"}}"#),
            // Bad JSON, unknown kind, empty password, missing separator.
            msg("not json"),
            msg(r#"{"t":"nope"}"#),
            msg(r#"{"t":"submit","u":"a","p":""}"#),
            format!("{PREFIX}{NONCE}"),
            // Too large.
            msg(&long),
        ] {
            assert_eq!(parse_message(&text, Some(NONCE)), Message::Ignored);
        }
        // No script was injected: every bridge message is ignored.
        assert_eq!(
            parse_message(&msg(r#"{"t":"seen"}"#), None),
            Message::Ignored
        );
        assert_eq!(
            parse_message(&format!("{PREFIX}:{{\"t\":\"seen\"}}"), Some("")),
            Message::Ignored
        );
    }

    #[test]
    fn the_script_goes_only_into_web_pages_of_unprotected_views() {
        let u = |s: &str| Url::parse(s).unwrap();
        assert!(should_inject(false, &u("https://example.com/")));
        assert!(should_inject(false, &u("http://localhost:8080/")));
        assert!(!should_inject(true, &u("https://example.com/")));
        for url in [
            "file:///tmp/a.html",
            "data:text/html,hi",
            "about:blank",
            "chrome://version",
        ] {
            assert!(!should_inject(false, &u(url)), "{url}");
        }
    }

    #[test]
    fn nonces_are_long_hex_and_differ() {
        let (a, b) = (new_nonce(), new_nonce());
        assert_eq!(a.len(), 32);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
        let script = bridge_script(&a);
        assert!(script.contains(&a));
        assert!(!script.contains("%NONCE%") && !script.contains("%HELPERS%"));
        assert!(script.contains(PREFIX) && !script.contains("%PREFIX%"));
    }

    #[test]
    fn values_are_escaped_in_the_fill_script() {
        let tricky = "a\"b\\c</script>\u{2028}\u{2029}'`${x}\n";
        let script = fill_script_for(
            "https://example.com/login",
            "https://example.com",
            false,
            "us\"er",
            &Secret::new(tricky),
        )
        .expect("origin matches");
        assert!(!script.contains("</script>"));
        assert!(!script.contains('\u{2028}') && !script.contains('\u{2029}'));
        assert!(script.contains("\\\"b\\\\c\\u003c/script\\u003e\\u2028\\u2029"));
        assert!(script.contains(r#"var u = "us\"er";"#));
        assert!(!script.contains("%USER%") && !script.contains("%PASS%"));
        // A value that looks like a placeholder is not replaced again.
        let odd = fill_script_for(
            "https://example.com/",
            "https://example.com",
            false,
            "%PASS%",
            &Secret::new("%HELPERS%"),
        )
        .unwrap();
        assert!(odd.contains(r#"var u = "%PASS%";"#) && odd.contains(r#"var p = "%HELPERS%";"#));
        // The literal reads back as the original text.
        let literal = js_literal(tricky);
        let back: String = serde_json::from_str(&literal).unwrap();
        assert_eq!(back, tricky);
    }

    #[test]
    fn the_fill_is_refused_when_the_frame_origin_differs() {
        let pw = Secret::new("x");
        let go = |url: &str, origin: &str, protected: bool| {
            fill_script_for(url, origin, protected, "u", &pw).is_some()
        };
        assert!(go(
            "https://example.com/a?b=1",
            "https://example.com",
            false
        ));
        assert!(!go("https://evil.example/", "https://example.com", false));
        assert!(!go(
            "https://example.com:8443/",
            "https://example.com",
            false
        ));
        assert!(!go("http://example.com/", "https://example.com", false));
        assert!(!go(
            "https://sub.example.com/",
            "https://example.com",
            false
        ));
        assert!(!go("data:text/html,x", "https://example.com", false));
        // Never in a protected view.
        assert!(!go("https://example.com/", "https://example.com", true));
    }
}
