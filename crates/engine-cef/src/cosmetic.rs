//! Hiding the gaps blocked ads leave (cosmetic filtering), page side.
//!
//! Like the login bridge (see `login_bridge`) this has no renderer-process
//! code: two browser-side pieces and a request policy that knows the rules.
//!
//! - **Host rules.** When the main frame of a view starts loading (and again
//!   when it ends, in case the document did not exist yet) the engine asks
//!   [`RequestPolicy::cosmetic_hiding`](engine_api::RequestPolicy) for the
//!   page and puts ONE `<style id="__oxira_cosmetic__">` element into the
//!   page with a `display: none !important` rule per selector. An element that
//!   already exists is left as it is, so nothing is added twice.
//! - **Generic rules.** Unless the page opted out (`generichide`), a small
//!   script (injected when the load ends) collects the class and id names of
//!   the page, and of nodes added later (`MutationObserver`, batched, capped)
//!   and reports them with `console.log` as `__oxira_cosmetic__:<nonce>:<json>`.
//!   `DisplayHandler::on_console_message` swallows those messages (never
//!   logged), checks the nonce of the view's current load, asks
//!   `RequestPolicy::generic_hiding` and appends the rules for the returned
//!   selectors to the same style element.
//! - **Scriptlets.** The `injected_script` of the policy's answer (uBlock
//!   Origin style scriptlets, already wrapped in `try/catch` by the engine) is
//!   run as is, once, at the START of the load in the main frame, before the
//!   host CSS script and never again at the end of the load. It runs even when
//!   there are no hide selectors, under the same gates as below. Subframes
//!   are not covered yet.
//!
//! Where it runs: the MAIN frame of `http` and `https` pages in normal,
//! private and protected views ([`should_inject`]); not for the error page,
//! the warning page (both `data:` pages), the PDF viewer, other schemes, or
//! when no policy is installed. A page can read the nonce and forge reports;
//! that can only make the engine hide more elements of that same page, never
//! reveal anything. CSS text reaches the page only as a JSON string literal
//! ([`login_bridge::js_literal`]) set with `textContent`, never by plain
//! string formatting into a script or markup. Nothing here is logged or kept.

use engine_api::{CosmeticHiding, Url};

use crate::login_bridge::js_literal;

/// Start of every report of the page script.
pub(crate) const PREFIX: &str = "__oxira_cosmetic__:";

/// Longest report accepted, in bytes; longer ones are ignored.
pub(crate) const MAX_MESSAGE: usize = 32 * 1024;

/// Most class plus id names accepted in one report.
pub(crate) const MAX_NAMES: usize = 300;

/// Longest class or id name accepted, in characters.
pub(crate) const MAX_NAME_LEN: usize = 100;

/// Most CSS text, in bytes, put into one page by one call.
pub(crate) const MAX_CSS: usize = 512 * 1024;

/// Id of the style element in the page.
const STYLE_ID: &str = "__oxira_cosmetic__";

/// What a console message is, for cosmetic filtering.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Report {
    /// Not ours: normal console behaviour.
    NotOurs,
    /// Ours but unusable (wrong or no nonce, bad JSON, too large): swallowed.
    Ignored,
    /// Class and id names the page uses.
    Names {
        /// Class names (without the dot).
        classes: Vec<String>,
        /// Id names (without the hash).
        ids: Vec<String>,
    },
}

/// Whether the engine hides elements in a main frame at `url`: `http` and
/// `https` pages, except the PDF viewer (a `.pdf` address).
pub(crate) fn should_inject(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https") && !url.path().to_ascii_lowercase().ends_with(".pdf")
}

/// Reads a console message. `nonce` is the nonce of the view's current load
/// (`None` when no collector was injected: every report is then ignored).
pub(crate) fn parse_message(text: &str, nonce: Option<&str>) -> Report {
    let Some(rest) = text.strip_prefix(PREFIX) else {
        return Report::NotOurs;
    };
    if text.len() > MAX_MESSAGE {
        return Report::Ignored;
    }
    let Some(nonce) = nonce.filter(|n| !n.is_empty()) else {
        return Report::Ignored;
    };
    let Some((given, json)) = rest.split_once(':') else {
        return Report::Ignored;
    };
    if given != nonce {
        return Report::Ignored;
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return Report::Ignored;
    };
    let (Some(classes), Some(ids)) = (names(value.get("c")), names(value.get("i"))) else {
        return Report::Ignored;
    };
    if classes.len() + ids.len() > MAX_NAMES || classes.is_empty() && ids.is_empty() {
        return Report::Ignored;
    }
    Report::Names { classes, ids }
}

/// A JSON array of valid names; `None` when it is anything else.
fn names(value: Option<&serde_json::Value>) -> Option<Vec<String>> {
    let list = value?.as_array()?;
    if list.len() > MAX_NAMES {
        return None;
    }
    list.iter()
        .map(|v| v.as_str().filter(|s| valid_name(s)).map(ToOwned::to_owned))
        .collect()
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= MAX_NAME_LEN
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Whether a selector is acceptable in a rule of the page. The policy has
/// checked its selectors already; this keeps a policy that did not from
/// ending the rule, opening a comment or a tag.
fn plausible_selector(selector: &str) -> bool {
    !selector.trim().is_empty()
        && !selector.ends_with('\\')
        && !selector.contains("/*")
        && !selector
            .chars()
            .any(|c| c.is_control() || matches!(c, '{' | '}' | '<' | ';'))
}

/// One `display: none !important` rule per selector (one each, so a selector
/// the browser cannot parse only drops itself), at most [`MAX_CSS`] bytes.
pub(crate) fn rules<S: AsRef<str>>(selectors: &[S]) -> String {
    let mut css = String::new();
    for selector in selectors.iter().map(AsRef::as_ref) {
        if !plausible_selector(selector) {
            continue;
        }
        if css.len() + selector.len() + 32 > MAX_CSS {
            break;
        }
        css.push_str(selector);
        css.push_str("{display:none!important}\n");
    }
    css
}

/// The scriptlet script to run in the main frame, if any: only at the start of
/// a load (`finished == false`, so it runs once per load) and only when the
/// policy returned a non-empty script. The text is used as is.
pub(crate) fn scriptlet_script(hiding: &CosmeticHiding, finished: bool) -> Option<&str> {
    if finished || hiding.injected_script.is_empty() {
        return None;
    }
    Some(hiding.injected_script.as_str())
}

/// Script that puts `css` into the page's style element, creating it when it
/// does not exist (an existing one is left alone, so a second call at the
/// end of the load adds nothing twice). `None` when there is nothing to do.
pub(crate) fn host_script(css: &str) -> Option<String> {
    if css.is_empty() {
        return None;
    }
    Some(format!(
        "(function(){{var d=document,r=d.head||d.documentElement;\
if(!r||d.getElementById({id}))return;\
var s=d.createElement('style');s.id={id};s.textContent={css};r.appendChild(s);}})();",
        id = js_literal(STYLE_ID),
        css = js_literal(css),
    ))
}

/// Script that appends `css` to the page's style element (created when it is
/// missing). `None` when there is nothing to do.
pub(crate) fn append_script(css: &str) -> Option<String> {
    if css.is_empty() {
        return None;
    }
    Some(format!(
        "(function(){{var d=document,r=d.head||d.documentElement;if(!r)return;\
var s=d.getElementById({id});\
if(!s){{s=d.createElement('style');s.id={id};r.appendChild(s);}}\
s.textContent+={css};}})();",
        id = js_literal(STYLE_ID),
        css = js_literal(css),
    ))
}

/// The collector script for a load whose reports use `nonce` (hex digits only).
pub(crate) fn collector_script(nonce: &str) -> String {
    COLLECTOR_JS
        .replace("%NONCE%", nonce)
        .replace("%PREFIX%", PREFIX)
        .replace("%MAX_NAMES%", &MAX_NAMES.to_string())
        .replace("%MAX_LEN%", &MAX_NAME_LEN.to_string())
}

const COLLECTOR_JS: &str = r#"
(function () {
  var NONCE = '%NONCE%', PREFIX = '%PREFIX%', BATCH = %MAX_NAMES%, MAXLEN = %MAX_LEN%;
  var TOTAL = 5000, seen = Object.create(null), count = 0, wc = [], wi = [], timer = 0;
  var ok = /^[A-Za-z0-9_-]+$/;
  try { if (window.__oxiraCosmeticObserver) window.__oxiraCosmeticObserver.disconnect(); } catch (e) {}
  function add(kind, name) {
    if (count >= TOTAL || !name || name.length > MAXLEN || !ok.test(name)) return;
    var key = kind + name;
    if (seen[key]) return;
    seen[key] = 1; count++;
    (kind === 'c' ? wc : wi).push(name);
  }
  function scan(el) {
    if (!el || el.nodeType !== 1) return;
    if (el.id) add('i', el.id);
    var cl = el.classList;
    if (cl) for (var k = 0; k < cl.length; k++) add('c', cl[k]);
  }
  function scanTree(root) {
    scan(root);
    if (root.querySelectorAll) {
      var all = root.querySelectorAll('[class],[id]');
      for (var n = 0; n < all.length && count < TOTAL; n++) scan(all[n]);
    }
  }
  function flush() {
    timer = 0;
    while (wc.length || wi.length) {
      var c = wc.splice(0, BATCH), i = wi.splice(0, Math.max(0, BATCH - c.length));
      try { console.log(PREFIX + NONCE + ':' + JSON.stringify({ c: c, i: i })); } catch (e) {}
    }
  }
  function later() { if (!timer && (wc.length || wi.length)) timer = setTimeout(flush, 400); }
  try {
    scanTree(document.documentElement);
    flush();
    var obs = new MutationObserver(function (list) {
      for (var m = 0; m < list.length && count < TOTAL; m++) {
        var r = list[m];
        if (r.type === 'attributes') scan(r.target);
        for (var a = 0; a < r.addedNodes.length; a++) scanTree(r.addedNodes[a]);
      }
      later();
    });
    obs.observe(document.documentElement, {
      subtree: true, childList: true, attributes: true, attributeFilter: ['class', 'id']
    });
    window.__oxiraCosmeticObserver = obs;
  } catch (e) {}
})();
"#;

#[cfg(test)]
mod tests {
    use super::*;

    const NONCE: &str = "0123456789abcdef0123456789abcdef";

    fn msg(body: &str) -> String {
        format!("{PREFIX}{NONCE}:{body}")
    }

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn a_report_with_the_right_prefix_and_nonce_is_read() {
        assert_eq!(
            parse_message(&msg(r#"{"c":["ad-slot","x_1"],"i":["top"]}"#), Some(NONCE)),
            Report::Names {
                classes: vec!["ad-slot".into(), "x_1".into()],
                ids: vec!["top".into()],
            }
        );
        assert!(matches!(
            parse_message(&msg(r#"{"c":[],"i":["a"]}"#), Some(NONCE)),
            Report::Names { .. }
        ));
    }

    #[test]
    fn other_messages_are_not_ours() {
        assert_eq!(parse_message("hello", Some(NONCE)), Report::NotOurs);
        assert_eq!(
            parse_message(&format!("__oxira_login__:{NONCE}:{{}}"), Some(NONCE)),
            Report::NotOurs
        );
        assert_eq!(parse_message("", None), Report::NotOurs);
    }

    #[test]
    fn bad_reports_are_swallowed_and_ignored() {
        let good = r#"{"c":["a"],"i":[]}"#;
        // Wrong nonce, no nonce known, empty nonce.
        assert_eq!(
            parse_message(&format!("{PREFIX}ffff:{good}"), Some(NONCE)),
            Report::Ignored
        );
        assert_eq!(parse_message(&msg(good), None), Report::Ignored);
        assert_eq!(parse_message(&msg(good), Some("")), Report::Ignored);
        assert_eq!(
            parse_message(&format!("{PREFIX}{good}"), Some(NONCE)),
            Report::Ignored
        );
        // Malformed JSON and wrong shapes.
        for body in [
            "not json",
            r#"{"c":"a","i":[]}"#,
            r#"{"c":["a"]}"#,
            r#"{"c":[1],"i":[]}"#,
            r#"{"c":[],"i":[]}"#,
            "[]",
            "null",
        ] {
            assert_eq!(
                parse_message(&msg(body), Some(NONCE)),
                Report::Ignored,
                "{body}"
            );
        }
    }

    #[test]
    fn oversize_reports_and_names_are_ignored() {
        let many: Vec<String> = (0..=MAX_NAMES).map(|i| format!("\"n{i}\"")).collect();
        let body = format!("{{\"c\":[{}],\"i\":[]}}", many.join(","));
        assert_eq!(parse_message(&msg(&body), Some(NONCE)), Report::Ignored);
        let split = format!(
            "{{\"c\":[{}],\"i\":[{}]}}",
            many[..MAX_NAMES / 2 + 1].join(","),
            many[..MAX_NAMES / 2].join(",")
        );
        assert_eq!(parse_message(&msg(&split), Some(NONCE)), Report::Ignored);
        let long = "a".repeat(MAX_NAME_LEN + 1);
        assert_eq!(
            parse_message(
                &msg(&format!("{{\"c\":[\"{long}\"],\"i\":[]}}")),
                Some(NONCE)
            ),
            Report::Ignored
        );
        let huge = format!(
            "{{\"c\":[\"a\"],\"i\":[],\"x\":\"{}\"}}",
            "z".repeat(MAX_MESSAGE)
        );
        assert_eq!(parse_message(&msg(&huge), Some(NONCE)), Report::Ignored);
        // Names with characters that are not plain are refused.
        for bad in ["a b", "a.b", "a{", "a\\\"", "é", ""] {
            let body = serde_json::json!({ "c": [bad], "i": [] }).to_string();
            assert_eq!(
                parse_message(&msg(&body), Some(NONCE)),
                Report::Ignored,
                "{bad:?}"
            );
        }
    }

    #[test]
    fn only_web_pages_get_hiding() {
        assert!(should_inject(&u("https://example.com/a")));
        assert!(should_inject(&u("http://example.com/")));
        for url in [
            "file:///tmp/a.html",
            "data:text/html,hi",
            "about:blank",
            "chrome-extension://abc/index.html",
            "ftp://example.com/",
            "https://example.com/paper.PDF",
        ] {
            assert!(!should_inject(&u(url)), "{url}");
        }
    }

    #[test]
    fn the_style_script_escapes_script_ends_quotes_and_backslashes() {
        let css = rules(&["a[title=\"x\\\"y\"]", ".x'y", "</script>.z"]);
        // `</script>.z` has '<' and is refused; the others are kept.
        assert!(!css.contains("</script>"));
        let script = host_script(&css).unwrap();
        assert!(!script.contains("</script>"));
        assert!(!script.to_ascii_lowercase().contains("</"));
        // The CSS travels as one JSON literal that decodes back to the CSS.
        let start = script.find("s.textContent=").unwrap() + "s.textContent=".len();
        let end = script.find(";r.appendChild").unwrap();
        let literal = script[start..end]
            .replace("\\u003c", "<")
            .replace("\\u003e", ">");
        let back: String = serde_json::from_str(&literal).unwrap();
        assert_eq!(back, css);
        // A tag-ending text inside a value is escaped, not copied.
        let sneaky = append_script("a[x=\"</script><b>&\"]{display:none}").unwrap();
        assert!(!sneaky.contains("</script>"));
        assert!(sneaky.contains("\\u003c/script\\u003e"));
        assert!(sneaky.contains("\\u0026"));
    }

    #[test]
    fn backslashes_survive_one_level_of_escaping() {
        let css = rules(&[".w-1\\/2"]);
        let script = append_script(&css).unwrap();
        assert!(script.contains("\\\\/2"));
    }

    #[test]
    fn rules_are_one_per_selector_and_refuse_breakouts() {
        let css = rules(&[
            ".a", "#b > i", "x{y}", "p}q", "a/*", "ab\\", "", "t;u", "l\nm",
        ]);
        assert_eq!(
            css,
            ".a{display:none!important}\n#b > i{display:none!important}\n"
        );
        assert_eq!(rules::<&str>(&[]), "");
        assert!(host_script("").is_none());
        assert!(append_script("").is_none());
    }

    #[test]
    fn rules_are_capped() {
        let selectors: Vec<String> = (0..60_000).map(|i| format!(".cls-{i}")).collect();
        let css = rules(&selectors);
        assert!(css.len() <= MAX_CSS);
        assert!(css.len() > MAX_CSS - 100);
    }

    #[test]
    fn the_scriptlet_script_runs_only_at_load_start_when_not_empty() {
        let hiding = CosmeticHiding {
            injected_script: "try{a();}catch(e){}".into(),
            ..CosmeticHiding::default()
        };
        assert_eq!(
            scriptlet_script(&hiding, false),
            Some("try{a();}catch(e){}")
        );
        assert_eq!(scriptlet_script(&hiding, true), None);
        let empty = CosmeticHiding::default();
        assert_eq!(scriptlet_script(&empty, false), None);
        assert_eq!(scriptlet_script(&empty, true), None);
    }

    #[test]
    fn the_collector_script_has_its_nonce_and_prefix_only() {
        let script = collector_script(NONCE);
        assert!(script.contains(NONCE));
        assert!(script.contains(PREFIX));
        assert!(!script.contains('%'));
    }
}
