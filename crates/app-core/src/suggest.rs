//! Search suggestions for the address bar: which request each built-in
//! engine gets, how its answer is read, and the one network call.
//!
//! Privacy: the typed text goes to the CHOSEN built-in engine only, over HTTPS,
//! and only when the setting `search.suggestions` is `on`. With `off`, with a
//! custom engine or an engine without a public suggest endpoint, nothing is
//! sent. Text that is an address (`https://…`, `example.com`) or longer than
//! [`MAX_QUERY_CHARS`] is never sent. No cookies, no referrer, no redirects.

use std::sync::OnceLock;
use std::time::Duration;

use engine_api::Url;

use crate::search::SearchChoice;
use crate::settings::SUGGEST_KEY;
use crate::{AppError, BrowserHandle, input_is_address};

/// Longest text sent to an engine, in characters.
pub const MAX_QUERY_CHARS: usize = 100;
/// Longest answer read, in bytes; a larger answer is dropped.
const MAX_BODY_BYTES: usize = 64 * 1024;
/// Most suggestions kept from one answer.
const MAX_SUGGESTIONS: usize = 10;
/// A request that takes longer is dropped.
pub const REQUEST_TIMEOUT: Duration = Duration::from_millis(1500);

/// Suggest request of a built-in engine (checked 2026-11-16); `{}` is the encoded text.
/// Engines not listed have no public endpoint that answers without a session
/// (Qwant answers 403, Kagi is a paid account): they get no web suggestions.
const ENDPOINTS: &[(&str, &str)] = &[
    ("duckduckgo", "https://duckduckgo.com/ac/?type=list&q={}"),
    (
        "google",
        "https://suggestqueries.google.com/complete/search?client=firefox&q={}",
    ),
    ("bing", "https://api.bing.com/osjson.aspx?query={}"),
    ("brave", "https://search.brave.com/api/suggest?q={}"),
    ("startpage", "https://www.startpage.com/osuggestions?q={}"),
    (
        "ecosia",
        "https://ac.ecosia.org/autocomplete?type=list&q={}",
    ),
    (
        "yandex",
        "https://suggest.yandex.com/suggest-ff.cgi?part={}",
    ),
    (
        "yahoo",
        "https://search.yahoo.com/sugg/os?output=fxjson&command={}",
    ),
];

/// The suggest request URL of built-in engine `engine_id` for `text`, or `None`
/// when the engine has no endpoint, the text is empty, too long, or an address.
#[must_use]
pub fn suggest_endpoint(engine_id: &str, text: &str) -> Option<Url> {
    let text = text.trim();
    if text.is_empty()
        || text.chars().count() > MAX_QUERY_CHARS
        || text.contains("://")
        || input_is_address(text)
    {
        return None;
    }
    let (_, template) = ENDPOINTS.iter().find(|(id, _)| *id == engine_id)?;
    let encoded: String = url::form_urlencoded::byte_serialize(text.as_bytes()).collect();
    Url::parse(&template.replace("{}", &encoded)).ok()
}

/// Reads an OpenSearch suggestions answer, `["text", ["a", "b", …], …]`, which
/// every engine in the list uses. Anything else gives an empty list. Blank and
/// repeated entries are dropped; at most ten are kept.
#[must_use]
pub fn parse_suggestions(body: &str) -> Vec<String> {
    let mut parser = Json {
        bytes: body.as_bytes(),
        pos: 0,
        depth: 0,
    };
    let Some(Value::Array(top)) = parser.value() else {
        return Vec::new();
    };
    let Some(Value::Array(items)) = top.into_iter().nth(1) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let Value::Text(text) = item else { continue };
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if !text.is_empty() && !out.contains(&text) {
            out.push(text);
        }
        if out.len() == MAX_SUGGESTIONS {
            break;
        }
    }
    out
}

/// The part of JSON the answers use; other values are read and dropped.
enum Value {
    Text(String),
    Array(Vec<Value>),
    Other,
}

struct Json<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl Json<'_> {
    fn skip_space(&mut self) {
        while self
            .bytes
            .get(self.pos)
            .is_some_and(u8::is_ascii_whitespace)
        {
            self.pos += 1;
        }
    }

    fn eat(&mut self, byte: u8) -> bool {
        self.skip_space();
        if self.bytes.get(self.pos) == Some(&byte) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn value(&mut self) -> Option<Value> {
        self.skip_space();
        match *self.bytes.get(self.pos)? {
            b'"' => self.text().map(Value::Text),
            b'[' => {
                self.depth += 1;
                if self.depth > 8 {
                    return None;
                }
                self.pos += 1;
                let mut items = Vec::new();
                if !self.eat(b']') {
                    loop {
                        items.push(self.value()?);
                        if self.eat(b',') {
                            continue;
                        }
                        if self.eat(b']') {
                            break;
                        }
                        return None;
                    }
                }
                self.depth -= 1;
                Some(Value::Array(items))
            }
            b'{' => {
                self.depth += 1;
                if self.depth > 8 {
                    return None;
                }
                self.pos += 1;
                if !self.eat(b'}') {
                    loop {
                        self.skip_space();
                        self.text()?;
                        if !self.eat(b':') {
                            return None;
                        }
                        self.value()?;
                        if self.eat(b',') {
                            continue;
                        }
                        if self.eat(b'}') {
                            break;
                        }
                        return None;
                    }
                }
                self.depth -= 1;
                Some(Value::Other)
            }
            _ => {
                // Number, true, false, null.
                let start = self.pos;
                while self
                    .bytes
                    .get(self.pos)
                    .is_some_and(|b| !matches!(b, b',' | b']' | b'}') && !b.is_ascii_whitespace())
                {
                    self.pos += 1;
                }
                (self.pos > start).then_some(Value::Other)
            }
        }
    }

    /// A string at the current `"`, with its escapes resolved.
    fn text(&mut self) -> Option<String> {
        if self.bytes.get(self.pos) != Some(&b'"') {
            return None;
        }
        self.pos += 1;
        let mut out: Vec<u8> = Vec::new();
        loop {
            let byte = *self.bytes.get(self.pos)?;
            self.pos += 1;
            match byte {
                b'"' => return String::from_utf8(out).ok(),
                b'\\' => {
                    let escape = *self.bytes.get(self.pos)?;
                    self.pos += 1;
                    let ch = match escape {
                        b'n' | b'r' | b't' => ' ',
                        b'b' | b'f' => '\u{fffd}',
                        b'u' => self.unicode()?,
                        other => char::from(other),
                    };
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
                other => out.push(other),
            }
        }
    }

    /// The four hex digits after `\u`; a surrogate pair gives one character.
    fn unicode(&mut self) -> Option<char> {
        let first = self.hex4()?;
        if (0xD800..0xDC00).contains(&first) {
            if self.bytes.get(self.pos) == Some(&b'\\')
                && self.bytes.get(self.pos + 1) == Some(&b'u')
            {
                self.pos += 2;
                let second = self.hex4()?;
                if (0xDC00..0xE000).contains(&second) {
                    let code = 0x10000 + ((first - 0xD800) << 10) + (second - 0xDC00);
                    return char::from_u32(code);
                }
            }
            return Some('\u{fffd}');
        }
        Some(char::from_u32(first).unwrap_or('\u{fffd}'))
    }

    fn hex4(&mut self) -> Option<u32> {
        let digits = self.bytes.get(self.pos..self.pos + 4)?;
        let text = std::str::from_utf8(digits).ok()?;
        self.pos += 4;
        u32::from_str_radix(text, 16).ok()
    }
}

/// One client for all requests: HTTPS only, no cookies, no redirects, 1.5 s.
fn client() -> Option<&'static reqwest::Client> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .timeout(REQUEST_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .https_only(true)
                .user_agent("Mozilla/5.0")
                .build()
                .ok()
        })
        .as_ref()
}

/// Asks `url` for suggestions; any failure (network, status, size, format) is an empty list.
async fn fetch(url: Url) -> Vec<String> {
    let Some(client) = client() else {
        return Vec::new();
    };
    let Ok(response) = client.get(url).send().await else {
        return Vec::new();
    };
    if !response.status().is_success() || response.content_length().is_some_and(too_big) {
        return Vec::new();
    }
    match response.bytes().await {
        Ok(body) if !too_big(body.len() as u64) => {
            parse_suggestions(&String::from_utf8_lossy(&body))
        }
        _ => Vec::new(),
    }
}

fn too_big(len: u64) -> bool {
    len > MAX_BODY_BYTES as u64
}

impl BrowserHandle {
    /// Web suggestions for `text` from the chosen search engine.
    ///
    /// Sends one HTTPS request, only when the setting `search.suggestions` is
    /// `on`, the engine is a built-in one with a suggest endpoint and the text
    /// may be sent (see [`suggest_endpoint`]); otherwise it returns an empty
    /// list without any network use. A failed or slow (1.5 s) request also gives
    /// an empty list. Dropping the returned future cancels the request.
    ///
    /// # Errors
    /// [`AppError::Closed`] after shutdown.
    pub async fn suggestions(&self, text: &str) -> Result<Vec<String>, AppError> {
        if suggest_endpoint("duckduckgo", text).is_none() {
            return Ok(Vec::new());
        }
        if self.get_setting(SUGGEST_KEY).await?.value != "on" {
            return Ok(Vec::new());
        }
        let SearchChoice::BuiltIn(id) = self.search_engine().await? else {
            return Ok(Vec::new());
        };
        match suggest_endpoint(&id, text) {
            Some(url) => Ok(fetch(url).await),
            None => Ok(Vec::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(id: &str, text: &str) -> String {
        suggest_endpoint(id, text)
            .map(|u| u.to_string())
            .unwrap_or_default()
    }

    #[test]
    fn endpoints_per_engine_encode_the_text() {
        assert_eq!(
            endpoint("duckduckgo", "wiki pedia"),
            "https://duckduckgo.com/ac/?type=list&q=wiki+pedia"
        );
        assert_eq!(
            endpoint("google", "a&b=c"),
            "https://suggestqueries.google.com/complete/search?client=firefox&q=a%26b%3Dc"
        );
        assert_eq!(
            endpoint("bing", "wiki"),
            "https://api.bing.com/osjson.aspx?query=wiki"
        );
        assert_eq!(
            endpoint("brave", "wiki"),
            "https://search.brave.com/api/suggest?q=wiki"
        );
        assert_eq!(
            endpoint("startpage", "wiki"),
            "https://www.startpage.com/osuggestions?q=wiki"
        );
        assert_eq!(
            endpoint("ecosia", "wiki"),
            "https://ac.ecosia.org/autocomplete?type=list&q=wiki"
        );
        assert_eq!(
            endpoint("yandex", "wiki"),
            "https://suggest.yandex.com/suggest-ff.cgi?part=wiki"
        );
        assert_eq!(
            endpoint("yahoo", "wiki"),
            "https://search.yahoo.com/sugg/os?output=fxjson&command=wiki"
        );
        assert_eq!(
            endpoint("duckduckgo", "  çay  "),
            "https://duckduckgo.com/ac/?type=list&q=%C3%A7ay"
        );
    }

    #[test]
    fn engines_without_endpoint_and_unsendable_text_give_none() {
        assert!(suggest_endpoint("qwant", "wiki").is_none());
        assert!(suggest_endpoint("kagi", "wiki").is_none());
        assert!(suggest_endpoint("nosuch", "wiki").is_none());
        assert!(suggest_endpoint("google", "").is_none());
        assert!(suggest_endpoint("google", "   ").is_none());
        // Addresses are never sent to an engine.
        assert!(suggest_endpoint("google", "https://bank.test/a?token=1").is_none());
        assert!(suggest_endpoint("google", "example.com").is_none());
        assert!(suggest_endpoint("google", "ftp://x").is_none());
        let long = "a".repeat(MAX_QUERY_CHARS + 1);
        assert!(suggest_endpoint("google", &long).is_none());
        assert!(suggest_endpoint("google", &"a".repeat(MAX_QUERY_CHARS)).is_some());
    }

    #[test]
    fn every_endpoint_is_https_with_one_placeholder() {
        for (id, template) in ENDPOINTS {
            assert!(template.starts_with("https://"), "{id}");
            assert_eq!(template.matches("{}").count(), 1, "{id}");
            assert!(crate::find(id).is_some(), "{id} is not a built-in engine");
        }
    }

    #[test]
    fn parses_duckduckgo_and_brave_answers() {
        let ddg = r#"["wiki",["wikipedia","wikimaster","wiki masters"]]"#;
        assert_eq!(
            parse_suggestions(ddg),
            ["wikipedia", "wikimaster", "wiki masters"]
        );
        let brave = r#"["wiki",["wiki","wikipedia"]]"#;
        assert_eq!(parse_suggestions(brave), ["wiki", "wikipedia"]);
    }

    #[test]
    fn parses_google_answer_with_extra_members() {
        let google = r#"["wiki",["wikipedia","wikirace"],[],{"google:suggestsubtypes":[[512,433],[512,433,131]]}]"#;
        assert_eq!(parse_suggestions(google), ["wikipedia", "wikirace"]);
    }

    #[test]
    fn parses_yahoo_and_yandex_answers() {
        let yahoo = "[\"wiki\",[\"wikipedia\",\"wikipedia.org\"],[],[]]\n";
        assert_eq!(parse_suggestions(yahoo), ["wikipedia", "wikipedia.org"]);
        let yandex = r#"["wiki",["hidden wiki","wikipedia"]]"#;
        assert_eq!(parse_suggestions(yandex), ["hidden wiki", "wikipedia"]);
    }

    #[test]
    fn escapes_unicode_and_duplicates() {
        let body = r#"["x",["café","a\"b","😀 smile","  two   spaces ","café","","tab\there"]]"#;
        assert_eq!(
            parse_suggestions(body),
            ["café", "a\"b", "😀 smile", "two spaces", "tab here"]
        );
    }

    #[test]
    fn keeps_at_most_ten_and_skips_non_text() {
        let items: Vec<String> = (0..20).map(|i| format!("\"s{i}\"")).collect();
        let body = format!("[\"q\",[1,null,{},{}]]", "true", items.join(","));
        let parsed = parse_suggestions(&body);
        assert_eq!(parsed.len(), 10);
        assert_eq!(parsed[0], "s0");
    }

    #[test]
    fn broken_or_unexpected_answers_give_nothing() {
        for body in [
            "",
            "   ",
            "null",
            "{}",
            "[]",
            r#"["q"]"#,
            r#"["q","not a list"]"#,
            r#"["q",["unterminated"#,
            r#"["q",["a",]]"#,
            r#"{"AS":{"Results":[]}}"#,
            "<html>blocked</html>",
            r#"["q",["bad \u12 escape"]]"#,
        ] {
            assert!(parse_suggestions(body).is_empty(), "{body:?}");
        }
        // Deep nesting is refused, not recursed into.
        let deep = format!("[\"q\",{}1{}]", "[".repeat(50), "]".repeat(50));
        assert!(parse_suggestions(&deep).is_empty());
    }

    #[test]
    fn size_limit_is_64_kib() {
        assert!(!too_big(64 * 1024));
        assert!(too_big(64 * 1024 + 1));
    }
}
