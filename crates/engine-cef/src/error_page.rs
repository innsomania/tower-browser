//! The page shown in a view whose main frame failed to load (no CEF types, so
//! it is unit-tested).
//!
//! The engine loads it as a `data:` URL into the failed frame. The core never
//! treats it as the tab's page (see `core-tabs`: `is_error_page_event`): the tab
//! keeps the failed URL. The "Try again" button is a plain link to the failed
//! URL, so it works without scripts.

use engine_api::Url;

/// A friendly sentence for a Chrome network error code, with its name.
/// `fallback` is the engine's own text for codes that are not listed.
pub(crate) fn describe(code: i32, fallback: &str) -> String {
    let (text, name) = match code {
        -105 => (
            "The server's address could not be found. Check it for typing mistakes.",
            "ERR_NAME_NOT_RESOLVED",
        ),
        -106 => (
            "There is no internet connection.",
            "ERR_INTERNET_DISCONNECTED",
        ),
        -102 => ("The site refused the connection.", "ERR_CONNECTION_REFUSED"),
        -101 => ("The connection was reset.", "ERR_CONNECTION_RESET"),
        -100 => ("The connection was closed.", "ERR_CONNECTION_CLOSED"),
        -7 | -118 => ("The site took too long to respond.", "ERR_TIMED_OUT"),
        -109 => (
            "The server could not be reached.",
            "ERR_ADDRESS_UNREACHABLE",
        ),
        -107 | -113 | -501 => (
            "A secure connection to the site could not be made.",
            "ERR_SSL_PROTOCOL_ERROR",
        ),
        -201 => (
            "The clock of this computer may be wrong, so the site's certificate is not valid.",
            "ERR_CERT_DATE_INVALID",
        ),
        -200 | -219..=-202 => (
            "The site's security certificate is not trusted.",
            "ERR_CERT_INVALID",
        ),
        -324 => ("The site sent no data.", "ERR_EMPTY_RESPONSE"),
        _ => ("", ""),
    };
    let fallback = fallback.trim();
    match (text.is_empty(), fallback.is_empty()) {
        (false, _) => format!("{text} ({name})"),
        (true, false) => format!("{fallback} ({code})"),
        (true, true) => format!("Error {code}"),
    }
}

pub(crate) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

/// The host shown on the page: the URL's host, else the whole address.
fn host_of(failed: &Url) -> String {
    failed
        .host_str()
        .map_or_else(|| failed.as_str().to_owned(), str::to_owned)
}

/// The HTML of the error page for `failed` with the error described by
/// `detail`. English, light and dark (`prefers-color-scheme`).
pub(crate) fn html(failed: &Url, detail: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<meta name=\"color-scheme\" content=\"light dark\">\
<title>This site can\u{2019}t be reached</title><style>\
:root{{--bg:#ffffff;--fg:#1d1d1f;--mute:rgba(29,29,31,.6);--btn:#1d1d1f;--btn-fg:#ffffff;--line:rgba(0,0,0,.12)}}\
@media (prefers-color-scheme:dark){{:root{{--bg:#141417;--fg:#f5f5f7;--mute:rgba(245,245,247,.6);--btn:#f5f5f7;--btn-fg:#141417;--line:rgba(255,255,255,.18)}}}}\
html,body{{height:100%;margin:0}}\
body{{background:var(--bg);color:var(--fg);font:14px/1.45 -apple-system,BlinkMacSystemFont,sans-serif;display:flex;align-items:center;justify-content:center}}\
main{{max-width:460px;padding:0 24px}}\
h1{{font-size:22px;font-weight:600;margin:0 0 6px}}\
.host{{font-size:15px;font-weight:600;margin:0 0 14px;word-break:break-all}}\
.why{{color:var(--mute);margin:0 0 22px}}\
a.try{{display:inline-block;background:var(--btn);color:var(--btn-fg);text-decoration:none;font-weight:500;padding:8px 18px;border-radius:15px}}\
a.try:focus-visible{{outline:2px solid var(--fg);outline-offset:2px}}\
</style></head><body><main>\
<h1>This site can\u{2019}t be reached</h1>\
<p class=\"host\">{host}</p>\
<p class=\"why\">{detail}</p>\
<a class=\"try\" href=\"{href}\">Try again</a>\
</main></body></html>",
        host = escape(&host_of(failed)),
        detail = escape(detail),
        href = escape(failed.as_str()),
    )
}

/// `html` as a `data:` URL (every byte outside the unreserved set is
/// percent-encoded, so the address is plain ASCII).
pub(crate) fn data_url(failed: &Url, detail: &str) -> String {
    to_data_url(&html(failed, detail))
}

/// Any page body as a plain-ASCII `data:` URL (see [`data_url`]).
pub(crate) fn to_data_url(body: &str) -> String {
    let mut out = String::from("data:text/html;charset=utf-8,");
    for b in body.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed() -> Url {
        Url::parse("https://does-not-exist.invalid/a?b=1&c=\"2\"").unwrap()
    }

    #[test]
    fn page_names_the_host_the_error_and_the_retry_link() {
        let h = html(&failed(), &describe(-105, ""));
        assert!(h.contains("This site can\u{2019}t be reached"));
        assert!(h.contains("does-not-exist.invalid"));
        assert!(h.contains("ERR_NAME_NOT_RESOLVED"));
        assert!(h.contains(">Try again</a>"));
        assert!(h.contains("prefers-color-scheme:dark"));
    }

    #[test]
    fn untrusted_text_is_escaped() {
        let url = Url::parse("https://a.test/\"><script>x</script>").unwrap();
        let h = html(&url, "<b>&\"");
        assert!(!h.contains("<script>x"));
        assert!(h.contains("&lt;b&gt;&amp;&quot;"));
        // The retry link keeps the whole address (quotes are percent-encoded
        // by the URL parser, the rest is escaped).
        assert!(h.contains("href=\"https://a.test/%22%3E%3Cscript%3Ex%3C/script%3E\""));
    }

    #[test]
    fn data_url_is_plain_ascii_and_decodes_back() {
        let url = data_url(&failed(), "x y");
        assert!(url.starts_with("data:text/html;charset=utf-8,"));
        assert!(url.is_ascii() && !url.contains(' ') && !url.contains('"'));
        let body = &url["data:text/html;charset=utf-8,".len()..];
        let mut bytes = Vec::new();
        let raw = body.as_bytes();
        let mut i = 0;
        while i < raw.len() {
            if raw[i] == b'%' {
                bytes.push(u8::from_str_radix(&body[i + 1..i + 3], 16).unwrap());
                i += 3;
            } else {
                bytes.push(raw[i]);
                i += 1;
            }
        }
        assert_eq!(String::from_utf8(bytes).unwrap(), html(&failed(), "x y"));
    }

    #[test]
    fn describe_uses_a_sentence_or_the_engines_text() {
        assert!(describe(-106, "").contains("no internet"));
        assert_eq!(describe(-9999, "net::ERR_X"), "net::ERR_X (-9999)");
        assert_eq!(describe(-9999, "  "), "Error -9999");
    }
}
