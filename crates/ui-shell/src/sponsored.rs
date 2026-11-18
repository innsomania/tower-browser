//! The sponsored shortcuts of the new tab page: a few tiles labelled "Sponsored" at the end of
//! the shortcuts row.
//!
//! The list is compiled into the program from `data/sponsored.json` (an array of
//! `{ "title": "...", "url": "https://..." }`). **It ships empty**: there is no sponsor
//! agreement yet, so the page looks exactly as it did before. Nothing here touches the network:
//! no remote list, no impression or click counting, no parameters added to an address, and
//! nothing about a click is stored. A click opens the plain address like any shortcut.
//!
//! [`parse`] is pure: invalid JSON gives no tiles, and entries are dropped when the address is
//! not `https`, the title is empty or longer than [`TITLE_MAX`] characters, or another entry has
//! the same site; at most [`MAX_TILES`] are kept. [`without_hosts`] drops a tile whose site the
//! user already has as a shortcut. Whether the tiles show at all (never in private or protected
//! windows, off with `newtab.show_sponsored` or `newtab.show_shortcuts`) is decided in
//! `newtab::view`.

use std::sync::OnceLock;

use crate::view_model::short_domain;

/// Most sponsored tiles.
pub const MAX_TILES: usize = 3;
/// Longest title, in characters.
pub const TITLE_MAX: usize = 40;

/// The list that ships with the program.
const SHIPPED: &str = include_str!("../data/sponsored.json");

/// One sponsored shortcut.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sponsored {
    /// The label under the tile.
    pub title: String,
    /// The `https` address a click opens.
    pub url: String,
    /// The site (`short_domain` of the address).
    pub host: String,
}

/// The compiled-in list (parsed once; empty today).
#[must_use]
pub fn shipped() -> &'static [Sponsored] {
    static LIST: OnceLock<Vec<Sponsored>> = OnceLock::new();
    LIST.get_or_init(|| parse(SHIPPED))
}

/// Reads a list in the file format. Any problem with the text as a whole gives an empty list; a
/// bad entry is dropped (see the module docs).
#[must_use]
pub fn parse(json: &str) -> Vec<Sponsored> {
    let Some(entries) = Reader::new(json).entries() else {
        return Vec::new();
    };
    let mut out: Vec<Sponsored> = Vec::new();
    for (title, url) in entries {
        let title = title.trim().to_owned();
        let url = url.trim().to_owned();
        if title.is_empty() || title.chars().count() > TITLE_MAX || !is_plain_https(&url) {
            continue;
        }
        let host = short_domain(&url);
        if host.is_empty() || out.iter().any(|s| s.host == host) {
            continue;
        }
        out.push(Sponsored { title, url, host });
        if out.len() == MAX_TILES {
            break;
        }
    }
    out
}

/// The tiles whose site is not in `hosts` (the user's own shortcuts).
#[must_use]
pub fn without_hosts(list: &[Sponsored], hosts: &[&str]) -> Vec<Sponsored> {
    list.iter()
        .filter(|s| !hosts.contains(&s.host.as_str()))
        .cloned()
        .collect()
}

/// An `https` address with a host, no user info and no spaces or control characters.
fn is_plain_https(url: &str) -> bool {
    let Some(rest) = url
        .get(..8)
        .filter(|p| p.eq_ignore_ascii_case("https://"))
        .and(url.get(8..))
    else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    !authority.is_empty()
        && !authority.contains('@')
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// A small reader for exactly the file format: an array of objects whose values are strings
/// (other scalar values are skipped). Anything else is a failure.
struct Reader<'a> {
    s: &'a [u8],
    text: &'a str,
    i: usize,
}

impl<'a> Reader<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            s: text.as_bytes(),
            text,
            i: 0,
        }
    }

    fn ws(&mut self) {
        while self.s.get(self.i).is_some_and(u8::is_ascii_whitespace) {
            self.i += 1;
        }
    }

    fn eat(&mut self, b: u8) -> bool {
        self.ws();
        if self.s.get(self.i) == Some(&b) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    /// `(title, url)` of every object; `None` when the text is not a valid list.
    fn entries(&mut self) -> Option<Vec<(String, String)>> {
        let mut out = Vec::new();
        if !self.eat(b'[') {
            return None;
        }
        if !self.eat(b']') {
            loop {
                out.push(self.object()?);
                if self.eat(b',') {
                    continue;
                }
                if self.eat(b']') {
                    break;
                }
                return None;
            }
        }
        self.ws();
        (self.i == self.s.len()).then_some(out)
    }

    fn object(&mut self) -> Option<(String, String)> {
        if !self.eat(b'{') {
            return None;
        }
        let (mut title, mut url) = (String::new(), String::new());
        if !self.eat(b'}') {
            loop {
                self.ws();
                let key = self.string()?;
                if !self.eat(b':') {
                    return None;
                }
                self.ws();
                if self.s.get(self.i) == Some(&b'"') {
                    let value = self.string()?;
                    match key.as_str() {
                        "title" => title = value,
                        "url" => url = value,
                        _ => {}
                    }
                } else {
                    self.scalar()?;
                }
                if self.eat(b',') {
                    continue;
                }
                if self.eat(b'}') {
                    break;
                }
                return None;
            }
        }
        Some((title, url))
    }

    /// Skips a number, `true`, `false` or `null`.
    fn scalar(&mut self) -> Option<()> {
        let start = self.i;
        while self
            .s
            .get(self.i)
            .is_some_and(|b| b.is_ascii_alphanumeric() || b"+-.".contains(b))
        {
            self.i += 1;
        }
        (self.i > start).then_some(())
    }

    fn string(&mut self) -> Option<String> {
        if self.s.get(self.i) != Some(&b'"') {
            return None;
        }
        self.i += 1;
        let mut out = String::new();
        loop {
            let c = self.text.get(self.i..)?.chars().next()?;
            self.i += c.len_utf8();
            match c {
                '"' => return Some(out),
                '\\' => {
                    let e = self.text.get(self.i..)?.chars().next()?;
                    self.i += e.len_utf8();
                    match e {
                        '"' | '\\' | '/' => out.push(e),
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        'r' => out.push('\r'),
                        'b' | 'f' => {}
                        'u' => {
                            let hex = self.text.get(self.i..self.i + 4)?;
                            self.i += 4;
                            out.push(char::from_u32(u32::from_str_radix(hex, 16).ok()?)?);
                        }
                        _ => return None,
                    }
                }
                c if c.is_control() => return None,
                c => out.push(c),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(title: &str, url: &str) -> String {
        format!(r#"{{ "title": "{title}", "url": "{url}" }}"#)
    }

    #[test]
    fn the_shipped_list_is_empty() {
        assert!(parse(SHIPPED).is_empty());
        assert!(shipped().is_empty());
    }

    #[test]
    fn a_valid_entry_is_kept_with_its_host() {
        let list = parse(&format!(
            "[{}]",
            entry("Example", "https://www.example.com/a?b=1")
        ));
        assert_eq!(
            list,
            [Sponsored {
                title: "Example".to_owned(),
                url: "https://www.example.com/a?b=1".to_owned(),
                host: "example.com".to_owned(),
            }]
        );
    }

    #[test]
    fn invalid_json_gives_no_tiles() {
        for bad in [
            "",
            "{",
            "[",
            "[{]",
            "null",
            "{}",
            "[1]",
            r#"[{"title": "A", "url": "https://a.com"}"#,
            r#"[{"title": "A" "url": "https://a.com"}]"#,
            r#"[{"title": "A", "url": "https://a.com"}] x"#,
            r#"[{"title": "A\q", "url": "https://a.com"}]"#,
            r#"[{"title": ["A"], "url": "https://a.com"}]"#,
        ] {
            assert!(parse(bad).is_empty(), "{bad}");
        }
    }

    #[test]
    fn only_https_addresses_pass() {
        for bad in [
            "http://a.com",
            "ftp://a.com",
            "javascript:alert(1)",
            "https://",
            "https:///x",
            "https://user@a.com",
            "https://a.com/ x",
            "a.com",
            "",
        ] {
            assert!(parse(&format!("[{}]", entry("A", bad))).is_empty(), "{bad}");
        }
        assert_eq!(
            parse(&format!("[{}]", entry("A", "HTTPS://a.com"))).len(),
            1
        );
    }

    #[test]
    fn empty_and_long_titles_are_dropped() {
        let ok = "x".repeat(TITLE_MAX);
        let long = "x".repeat(TITLE_MAX + 1);
        assert_eq!(
            parse(&format!("[{}]", entry(&ok, "https://a.com"))).len(),
            1
        );
        for bad in ["", "   ", long.as_str()] {
            assert!(parse(&format!("[{}]", entry(bad, "https://a.com"))).is_empty());
        }
        assert!(parse(r#"[{"url": "https://a.com"}]"#).is_empty());
    }

    #[test]
    fn at_most_three_tiles_are_kept() {
        let items: Vec<String> = (0..6)
            .map(|i| entry(&format!("S{i}"), &format!("https://s{i}.com")))
            .collect();
        let list = parse(&format!("[{}]", items.join(",")));
        assert_eq!(list.len(), MAX_TILES);
        assert_eq!(list[0].title, "S0");
        assert_eq!(list[2].title, "S2");
    }

    #[test]
    fn a_second_entry_for_the_same_site_is_dropped() {
        let json = format!(
            "[{},{},{}]",
            entry("One", "https://a.com/x"),
            entry("Two", "https://www.a.com/y"),
            entry("Three", "https://b.com")
        );
        let titles: Vec<_> = parse(&json).into_iter().map(|s| s.title).collect();
        assert_eq!(titles, ["One", "Three"]);
    }

    #[test]
    fn a_site_the_user_already_has_is_dropped() {
        let list = parse(&format!(
            "[{},{}]",
            entry("One", "https://a.com"),
            entry("Two", "https://b.com")
        ));
        let kept = without_hosts(&list, &["a.com", "c.com"]);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].host, "b.com");
    }

    #[test]
    fn unknown_keys_and_escapes_are_read() {
        let list =
            parse(r#"[{"title": "Aé \"q\"", "rank": 1, "x": null, "url": "https://a.com"}]"#);
        assert_eq!(list[0].title, "Aé \"q\"");
    }
}
