//! Built-in and custom search engines.

use engine_api::Url;

use crate::AppError;

/// One built-in search engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchEngine {
    /// Stable lowercase id, e.g. `duckduckgo`.
    pub id: &'static str,
    /// Display name, e.g. `DuckDuckGo`.
    pub name: &'static str,
    /// URL template; `{}` is replaced by the form-urlencoded query.
    pub template: &'static str,
}

const BUILTIN: &[SearchEngine] = &[
    SearchEngine {
        id: "google",
        name: "Google",
        template: "https://www.google.com/search?q={}",
    },
    SearchEngine {
        id: "bing",
        name: "Bing",
        template: "https://www.bing.com/search?q={}",
    },
    SearchEngine {
        id: DEFAULT_ID,
        name: "DuckDuckGo",
        template: DEFAULT_TEMPLATE,
    },
    SearchEngine {
        id: "brave",
        name: "Brave Search",
        template: "https://search.brave.com/search?q={}",
    },
    SearchEngine {
        id: "startpage",
        name: "Startpage",
        template: "https://www.startpage.com/do/search?q={}",
    },
    SearchEngine {
        id: "ecosia",
        name: "Ecosia",
        template: "https://www.ecosia.org/search?q={}",
    },
    SearchEngine {
        id: "qwant",
        name: "Qwant",
        template: "https://www.qwant.com/?q={}",
    },
    SearchEngine {
        id: "yandex",
        name: "Yandex",
        template: "https://yandex.com/search/?text={}",
    },
    SearchEngine {
        id: "yahoo",
        name: "Yahoo",
        template: "https://search.yahoo.com/search?p={}",
    },
    SearchEngine {
        id: "kagi",
        name: "Kagi",
        template: "https://kagi.com/search?q={}",
    },
];

const DEFAULT_ID: &str = "duckduckgo";
pub(crate) const DEFAULT_TEMPLATE: &str = "https://duckduckgo.com/?q={}";

/// The chosen search engine: a built-in id or a user-defined template.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchChoice {
    /// A built-in engine by id (see [`builtin_engines`]).
    BuiltIn(String),
    /// A user-defined engine.
    Custom {
        /// Display name (non-empty, no `|`).
        name: String,
        /// URL template with exactly one `{}`.
        template: String,
    },
}

impl Default for SearchChoice {
    fn default() -> Self {
        Self::BuiltIn(DEFAULT_ID.to_owned())
    }
}

impl SearchChoice {
    /// Check that the choice can be used.
    ///
    /// A built-in id must exist. A custom name must be non-empty and free of
    /// `|` and line breaks; its template must contain exactly one `{}` and
    /// give an `http` or `https` URL when a test query is substituted.
    ///
    /// # Errors
    /// [`AppError::InvalidSearchTemplate`] (also for an unknown built-in id).
    pub fn validate(&self) -> Result<(), AppError> {
        match self {
            Self::BuiltIn(id) => find(id).map(|_| ()).ok_or_else(|| {
                AppError::InvalidSearchTemplate(format!("unknown search engine `{id}`"))
            }),
            Self::Custom { name, template } => {
                if name.trim().is_empty() || name.contains(['|', '\n', '\r']) {
                    return Err(AppError::InvalidSearchTemplate(
                        "name must be non-empty and contain no `|` or line break".to_owned(),
                    ));
                }
                if template.matches("{}").count() != 1 {
                    return Err(AppError::InvalidSearchTemplate(
                        "template must contain exactly one `{}`".to_owned(),
                    ));
                }
                match Url::parse(&template.replace("{}", "test")) {
                    Ok(url) if matches!(url.scheme(), "http" | "https") => Ok(()),
                    _ => Err(AppError::InvalidSearchTemplate(
                        "template must give an http or https URL".to_owned(),
                    )),
                }
            }
        }
    }

    /// Display name of the engine (the default engine's name for an unknown id).
    #[must_use]
    pub fn name(&self) -> String {
        match self {
            Self::BuiltIn(id) => find(id).unwrap_or_else(default_engine).name.to_owned(),
            Self::Custom { name, .. } => name.clone(),
        }
    }

    /// URL template of the engine (the default one for an unknown id).
    #[must_use]
    pub fn template(&self) -> String {
        match self {
            Self::BuiltIn(id) => find(id).unwrap_or_else(default_engine).template.to_owned(),
            Self::Custom { template, .. } => template.clone(),
        }
    }

    /// Serialize for storage: the built-in id, or `custom:<name>|<template>`.
    #[must_use]
    pub fn to_setting(&self) -> String {
        match self {
            Self::BuiltIn(id) => id.clone(),
            Self::Custom { name, template } => format!("custom:{name}|{template}"),
        }
    }

    /// Parse a value written by [`SearchChoice::to_setting`]; `None` if it is
    /// malformed or fails [`SearchChoice::validate`].
    #[must_use]
    pub fn from_setting(value: &str) -> Option<Self> {
        let choice = match value.strip_prefix("custom:") {
            Some(rest) => {
                let (name, template) = rest.split_once('|')?;
                Self::Custom {
                    name: name.to_owned(),
                    template: template.to_owned(),
                }
            }
            None => Self::BuiltIn(value.to_owned()),
        };
        choice.validate().ok()?;
        Some(choice)
    }
}

/// All built-in engines; DuckDuckGo (the default) is third.
#[must_use]
pub fn builtin_engines() -> &'static [SearchEngine] {
    BUILTIN
}

/// Look up a built-in engine by id.
#[must_use]
pub fn find(id: &str) -> Option<&'static SearchEngine> {
    BUILTIN.iter().find(|e| e.id == id)
}

/// The default engine (DuckDuckGo).
///
/// # Panics
/// Never: the default is part of the built-in list.
#[must_use]
pub fn default_engine() -> &'static SearchEngine {
    find(DEFAULT_ID).expect("default engine is built in")
}

/// Search URL for `query` (form-urlencoded into the template). An unusable
/// choice falls back to the default engine.
#[must_use]
pub fn search_url(choice: &SearchChoice, query: &str) -> Url {
    let query: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
    let build = |template: &str| Url::parse(&template.replace("{}", &query)).ok();
    build(&choice.template())
        .or_else(|| build(DEFAULT_TEMPLATE))
        .expect("default template is a valid URL")
}

#[cfg(test)]
mod tests {
    use super::*;

    const Q: &str = "çay & simit #1+2";
    const ENC: &str = "%C3%A7ay+%26+simit+%231%2B2";

    #[test]
    fn every_builtin_builds_expected_url() {
        let expected = [
            ("google", "https://www.google.com/search?q="),
            ("bing", "https://www.bing.com/search?q="),
            ("duckduckgo", "https://duckduckgo.com/?q="),
            ("brave", "https://search.brave.com/search?q="),
            ("startpage", "https://www.startpage.com/do/search?q="),
            ("ecosia", "https://www.ecosia.org/search?q="),
            ("qwant", "https://www.qwant.com/?q="),
            ("yandex", "https://yandex.com/search/?text="),
            ("yahoo", "https://search.yahoo.com/search?p="),
            ("kagi", "https://kagi.com/search?q="),
        ];
        let ids: Vec<_> = builtin_engines().iter().map(|e| e.id).collect();
        assert_eq!(ids, expected.map(|(id, _)| id));
        for (id, prefix) in expected {
            let url = search_url(&SearchChoice::BuiltIn(id.to_owned()), Q);
            assert_eq!(url.as_str(), format!("{prefix}{ENC}"), "{id}");
        }
    }

    #[test]
    fn find_and_default() {
        assert!(find("nope").is_none());
        assert_eq!(find("bing").unwrap().name, "Bing");
        assert_eq!(default_engine().id, "duckduckgo");
        assert_eq!(
            SearchChoice::default(),
            SearchChoice::BuiltIn("duckduckgo".into())
        );
    }

    fn custom(name: &str, template: &str) -> SearchChoice {
        SearchChoice::Custom {
            name: name.to_owned(),
            template: template.to_owned(),
        }
    }

    #[test]
    fn custom_validation() {
        assert!(
            custom("Mine", "https://example.com/s?q={}")
                .validate()
                .is_ok()
        );
        assert!(custom("Mine", "http://example.com/{}").validate().is_ok());
        for bad in [
            "https://example.com/s?q=",
            "https://example.com/{}/{}",
            "ftp://example.com/{}",
            "javascript:alert({})",
            "not a url {}",
            "{}",
        ] {
            assert!(
                matches!(
                    custom("Mine", bad).validate(),
                    Err(AppError::InvalidSearchTemplate(_))
                ),
                "{bad}"
            );
        }
        assert!(custom("", "https://e.com/{}").validate().is_err());
        assert!(custom("a|b", "https://e.com/{}").validate().is_err());
        assert!(SearchChoice::BuiltIn("nope".into()).validate().is_err());
    }

    #[test]
    fn custom_url_and_setting_round_trip() {
        let c = custom(
            "My | engine".replace('|', "/").as_str(),
            "https://e.com/s?q={}&x=a|b",
        );
        assert_eq!(
            search_url(&c, "a b").as_str(),
            "https://e.com/s?q=a+b&x=a|b"
        );
        assert_eq!(SearchChoice::from_setting(&c.to_setting()), Some(c));
        let b = SearchChoice::BuiltIn("kagi".into());
        assert_eq!(b.to_setting(), "kagi");
        assert_eq!(SearchChoice::from_setting("kagi"), Some(b));
        assert_eq!(SearchChoice::from_setting("nope"), None);
        assert_eq!(SearchChoice::from_setting("custom:x"), None);
        assert_eq!(SearchChoice::from_setting("custom:x|ftp://e/{}"), None);
    }
}
