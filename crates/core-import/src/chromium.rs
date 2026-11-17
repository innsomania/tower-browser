//! Chrome, Edge, Brave, Arc and Vivaldi: `Bookmarks` JSON and `History` SQLite.

use std::path::Path;

use crate::tempcopy::with_copy;
use crate::{ImportError, Imported, ImportedBookmark, ImportedVisit, db_error, io_error, web_url};

/// Seconds between 1601-01-01 (Chromium time origin) and the Unix epoch.
const WEBKIT_TO_UNIX_SECS: i64 = 11_644_473_600;

/// Chromium time (microseconds since 1601) to Unix seconds.
pub(crate) fn webkit_to_unix(micros: i64) -> i64 {
    micros / 1_000_000 - WEBKIT_TO_UNIX_SECS
}

/// Reads the `Bookmarks` JSON file: the roots `bookmark_bar`, `other` and
/// `synced`, with nested folders.
pub(crate) fn bookmarks(path: &Path) -> Result<Imported<ImportedBookmark>, ImportError> {
    let bytes = std::fs::read(path).map_err(|e| io_error(&e, path))?;
    parse_bookmarks(&bytes)
}

pub(crate) fn parse_bookmarks(bytes: &[u8]) -> Result<Imported<ImportedBookmark>, ImportError> {
    let json = json::parse(bytes).ok_or_else(|| ImportError::Format("Bookmarks JSON".into()))?;
    let roots = json
        .get("roots")
        .ok_or_else(|| ImportError::Format("Bookmarks JSON has no roots".into()))?;
    let mut out = Imported::default();
    for key in ["bookmark_bar", "other", "synced"] {
        if let Some(root) = roots.get(key) {
            let name = root
                .get("name")
                .and_then(json::Value::as_str)
                .filter(|n| !n.is_empty())
                .unwrap_or(key);
            walk(root, &mut vec![name.to_owned()], &mut out, 0);
        }
    }
    Ok(out)
}

fn walk(
    node: &json::Value,
    path: &mut Vec<String>,
    out: &mut Imported<ImportedBookmark>,
    depth: usize,
) {
    if depth > 64 {
        return;
    }
    let Some(children) = node.get("children").and_then(json::Value::as_array) else {
        return;
    };
    for child in children {
        let name = child
            .get("name")
            .and_then(json::Value::as_str)
            .unwrap_or("");
        match child.get("type").and_then(json::Value::as_str) {
            Some("folder") => {
                path.push(name.to_owned());
                walk(child, path, out, depth + 1);
                path.pop();
            }
            Some("url") => {
                let raw = child.get("url").and_then(json::Value::as_str).unwrap_or("");
                match web_url(raw) {
                    Some(url) => out.items.push(ImportedBookmark {
                        title: name.to_owned(),
                        url,
                        folder_path: path.clone(),
                    }),
                    None => out.skipped += 1,
                }
            }
            _ => {}
        }
    }
}

/// Reads the newest `cap` visits of the `History` SQLite file.
pub(crate) fn history(path: &Path, cap: usize) -> Result<Imported<ImportedVisit>, ImportError> {
    with_copy(path, |conn| {
        let mut stmt = conn
            .prepare(
                "SELECT u.url, u.title, v.visit_time FROM visits v \
                 JOIN urls u ON u.id = v.url ORDER BY v.visit_time DESC",
            )
            .map_err(|e| db_error(&e))?;
        let mut rows = stmt.query([]).map_err(|e| db_error(&e))?;
        let mut out = Imported::default();
        while out.items.len() < cap {
            let Some(row) = rows.next().map_err(|e| db_error(&e))? else {
                break;
            };
            let raw: String = row.get(0).map_err(|e| db_error(&e))?;
            let title: Option<String> = row.get(1).map_err(|e| db_error(&e))?;
            let time: i64 = row.get(2).map_err(|e| db_error(&e))?;
            match web_url(&raw) {
                Some(url) => out.items.push(ImportedVisit {
                    url,
                    title: title.unwrap_or_default(),
                    at_unix: webkit_to_unix(time),
                }),
                None => out.skipped += 1,
            }
        }
        Ok(out)
    })
}

/// A minimal JSON reader for the `Bookmarks` file (no extra dependency).
mod json {
    use std::collections::HashMap;

    /// A parsed JSON value.
    pub(super) enum Value {
        Null,
        Bool,
        Num,
        Str(String),
        Arr(Vec<Value>),
        Obj(HashMap<String, Value>),
    }

    impl Value {
        pub(super) fn get(&self, key: &str) -> Option<&Value> {
            match self {
                Value::Obj(m) => m.get(key),
                _ => None,
            }
        }
        pub(super) fn as_str(&self) -> Option<&str> {
            match self {
                Value::Str(s) => Some(s),
                _ => None,
            }
        }
        pub(super) fn as_array(&self) -> Option<&[Value]> {
            match self {
                Value::Arr(a) => Some(a),
                _ => None,
            }
        }
    }

    pub(super) fn parse(bytes: &[u8]) -> Option<Value> {
        let text = std::str::from_utf8(bytes).ok()?;
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut p = Parser {
            text,
            s: text.as_bytes(),
            i: 0,
        };
        let v = p.value(0)?;
        p.ws();
        (p.i == p.s.len()).then_some(v)
    }

    struct Parser<'a> {
        text: &'a str,
        s: &'a [u8],
        i: usize,
    }

    impl Parser<'_> {
        fn ws(&mut self) {
            while self.s.get(self.i).is_some_and(u8::is_ascii_whitespace) {
                self.i += 1;
            }
        }
        fn eat(&mut self, b: u8) -> Option<()> {
            (self.s.get(self.i) == Some(&b)).then(|| self.i += 1)
        }
        fn lit(&mut self, word: &str, v: Value) -> Option<Value> {
            self.s[self.i..].starts_with(word.as_bytes()).then(|| {
                self.i += word.len();
                v
            })
        }
        fn value(&mut self, depth: usize) -> Option<Value> {
            if depth > 128 {
                return None;
            }
            self.ws();
            match *self.s.get(self.i)? {
                b'{' => {
                    self.i += 1;
                    let mut m = HashMap::new();
                    self.ws();
                    if self.eat(b'}').is_some() {
                        return Some(Value::Obj(m));
                    }
                    loop {
                        self.ws();
                        let k = self.string()?;
                        self.ws();
                        self.eat(b':')?;
                        m.insert(k, self.value(depth + 1)?);
                        self.ws();
                        if self.eat(b',').is_some() {
                            continue;
                        }
                        self.eat(b'}')?;
                        return Some(Value::Obj(m));
                    }
                }
                b'[' => {
                    self.i += 1;
                    let mut a = Vec::new();
                    self.ws();
                    if self.eat(b']').is_some() {
                        return Some(Value::Arr(a));
                    }
                    loop {
                        a.push(self.value(depth + 1)?);
                        self.ws();
                        if self.eat(b',').is_some() {
                            continue;
                        }
                        self.eat(b']')?;
                        return Some(Value::Arr(a));
                    }
                }
                b'"' => self.string().map(Value::Str),
                b't' => self.lit("true", Value::Bool),
                b'f' => self.lit("false", Value::Bool),
                b'n' => self.lit("null", Value::Null),
                _ => {
                    let start = self.i;
                    while self
                        .s
                        .get(self.i)
                        .is_some_and(|c| c.is_ascii_digit() || b"+-.eE".contains(c))
                    {
                        self.i += 1;
                    }
                    (self.i > start).then_some(Value::Num)
                }
            }
        }
        fn string(&mut self) -> Option<String> {
            self.eat(b'"')?;
            let mut out = String::new();
            loop {
                let c = self.text.get(self.i..)?.chars().next()?;
                self.i += c.len_utf8();
                match c {
                    '"' => return Some(out),
                    '\\' => {
                        let e = *self.s.get(self.i)?;
                        self.i += 1;
                        match e {
                            b'"' => out.push('"'),
                            b'\\' => out.push('\\'),
                            b'/' => out.push('/'),
                            b'b' => out.push('\u{8}'),
                            b'f' => out.push('\u{c}'),
                            b'n' => out.push('\n'),
                            b'r' => out.push('\r'),
                            b't' => out.push('\t'),
                            b'u' => {
                                let hi = self.hex4()?;
                                let cp = if (0xD800..0xDC00).contains(&hi) {
                                    self.eat(b'\\')?;
                                    self.eat(b'u')?;
                                    let lo = self.hex4()?;
                                    0x10000 + ((hi - 0xD800) << 10) + lo.checked_sub(0xDC00)?
                                } else {
                                    hi
                                };
                                out.push(char::from_u32(cp)?);
                            }
                            _ => return None,
                        }
                    }
                    c => out.push(c),
                }
            }
        }
        fn hex4(&mut self) -> Option<u32> {
            let h = self.s.get(self.i..self.i + 4)?;
            self.i += 4;
            u32::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()
        }
    }
}
