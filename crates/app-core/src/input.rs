//! Turning address-bar text into a URL.

use engine_api::Url;

use crate::search::{SearchChoice, search_url};

/// The `about:blank` URL.
pub(crate) fn about_blank() -> Url {
    Url::parse("about:blank").expect("about:blank is a valid URL")
}

/// Turn address-bar input into a URL.
///
/// A full `http`, `https`, `about` or `file` URL is kept as is; a whitespace-free
/// input containing a `.` becomes `https://<input>`; anything else is a web
/// search through `search_template` (`{}` replaced by the form-urlencoded
/// query). Empty input gives `about:blank`.
#[must_use]
pub fn resolve_input(input: &str, search_template: &str) -> Url {
    resolve_with(input, |query| {
        let query: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
        Url::parse(&search_template.replace("{}", &query)).ok()
    })
}

/// Like [`resolve_input`], but searches through a [`SearchChoice`].
#[must_use]
pub fn resolve_input_for(input: &str, choice: &SearchChoice) -> Url {
    resolve_with(input, |query| Some(search_url(choice, query)))
}

/// Whether [`resolve_input`] treats `input` as an address (a full `http`, `https`,
/// `about` or `file` URL, or a whitespace-free text with a `.`) and not as search words.
/// Empty input is neither.
#[must_use]
pub fn input_is_address(input: &str) -> bool {
    let input = input.trim();
    if input.is_empty() {
        return false;
    }
    if let Ok(url) = Url::parse(input)
        && matches!(url.scheme(), "http" | "https" | "about" | "file")
    {
        return true;
    }
    !input.chars().any(char::is_whitespace)
        && input.contains('.')
        && Url::parse(&format!("https://{input}")).is_ok()
}

/// `search` turns the raw (unencoded) search words into a URL.
fn resolve_with(input: &str, search: impl Fn(&str) -> Option<Url>) -> Url {
    let input = input.trim();
    if input.is_empty() {
        return about_blank();
    }
    if let Ok(url) = Url::parse(input)
        && matches!(url.scheme(), "http" | "https" | "about" | "file")
    {
        return url;
    }
    if input_is_address(input)
        && let Ok(url) = Url::parse(&format!("https://{input}"))
    {
        return url;
    }
    search(input).unwrap_or_else(about_blank)
}

#[cfg(test)]
mod tests {
    use super::{input_is_address, resolve_input};

    const T: &str = "https://duckduckgo.com/?q={}";

    fn r(s: &str) -> String {
        resolve_input(s, T).to_string()
    }

    #[test]
    fn full_url_kept() {
        assert_eq!(r("https://example.com/a?b=1"), "https://example.com/a?b=1");
        assert_eq!(r("  http://example.com  "), "http://example.com/");
    }

    #[test]
    fn about_blank_kept() {
        assert_eq!(r("about:blank"), "about:blank");
    }

    #[test]
    fn bare_domain_gets_https() {
        assert_eq!(r("example.com"), "https://example.com/");
    }

    #[test]
    fn domain_with_path() {
        assert_eq!(r("example.com/path"), "https://example.com/path");
        assert_eq!(r("example.com:8080"), "https://example.com:8080/");
    }

    #[test]
    fn words_become_search() {
        assert_eq!(r("rust lang"), "https://duckduckgo.com/?q=rust+lang");
        assert_eq!(r("a&b #c"), "https://duckduckgo.com/?q=a%26b+%23c");
        assert_eq!(r("localhost"), "https://duckduckgo.com/?q=localhost");
        assert_eq!(
            r("see example.com"),
            "https://duckduckgo.com/?q=see+example.com"
        );
    }

    #[test]
    fn choice_search_matches_template_search() {
        let default = crate::SearchChoice::default();
        for s in [
            "rust lang",
            "a&b #c",
            "çay",
            "example.com",
            "",
            "about:blank",
        ] {
            assert_eq!(super::resolve_input_for(s, &default), resolve_input(s, T));
        }
    }

    #[test]
    fn empty_is_blank() {
        assert_eq!(r(""), "about:blank");
        assert_eq!(r("   "), "about:blank");
    }

    #[test]
    fn address_or_search_words() {
        for yes in [
            "https://a.test/x",
            " http://a.test ",
            "about:blank",
            "example.com",
            "example.com/path",
        ] {
            assert!(input_is_address(yes), "{yes}");
        }
        for no in ["", "  ", "wiki", "rust book", "a b.com", "wikipedia talk"] {
            assert!(!input_is_address(no), "{no}");
        }
    }
}
