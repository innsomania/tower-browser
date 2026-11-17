//! Typed settings registry: every known key with description, default and validator.
//!
//! The storage format of each key is unchanged: `privacy.default` holds
//! `strict|balanced|off`; `privacy.sites` holds `host=mode` pairs separated by `;`,
//! sorted by host; `search.engine` holds a built-in id or `custom:<name>|<template>`;
//! `search.suggestions` holds `on` (default) or `off`: whether the address bar asks the chosen
//! built-in search engine for suggestions while the user types;
//! `resource.mode` holds a [`ResourceMode`] string; `downloads.dir` holds an absolute
//! path; `appearance.theme` holds `obsidian|graphite|polar`, `appearance.mode` holds
//! `auto|light|dark` and `appearance.accent` holds nothing (theme accent) or `#rrggbb`
//! in lowercase. A key that is not stored (or whose stored value is unusable) reads as its
//! default, exactly as the running browser treats it.

use std::collections::BTreeMap;
use std::path::Path;

use core_privacy::PrivacyMode;
use core_storage::Storage;

use crate::actor::{DOWNLOADS_KEY, RESOURCE_KEY, SEARCH_KEY};
use crate::privacy::{self, DEFAULT_KEY, SITES_KEY};
use crate::search::SearchChoice;
use crate::{AppError, ResourceMode};

/// One known setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingDef {
    /// Storage key, for example `privacy.default`.
    pub key: &'static str,
    /// Short description.
    pub description: &'static str,
    /// Default value in storage format. Empty means "nothing stored": for
    /// `privacy.sites` no overrides, for `downloads.dir` the platform Downloads folder.
    pub default: &'static str,
}

/// A known setting with its current value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingInfo {
    /// Storage key.
    pub key: &'static str,
    /// Short description.
    pub description: &'static str,
    /// Default value (see [`SettingDef::default`]).
    pub default: &'static str,
    /// Effective value in storage format (the default when nothing usable is stored).
    pub value: String,
    /// Whether `value` equals the default.
    pub is_default: bool,
}

const REGISTRY: &[SettingDef] = &[
    SettingDef {
        key: DEFAULT_KEY,
        description: "Default privacy mode: strict, balanced or off",
        default: "balanced",
    },
    SettingDef {
        key: SITES_KEY,
        description: "Per-site privacy overrides as host=mode pairs separated by `;`",
        default: "",
    },
    SettingDef {
        key: SEARCH_KEY,
        description: "Search engine: a built-in id or custom:<name>|<template with one {}>",
        default: "duckduckgo",
    },
    SettingDef {
        key: SUGGEST_KEY,
        description: "Search suggestions while typing in the address bar: on (asks the chosen search engine) or off (no request)",
        default: "on",
    },
    SettingDef {
        key: RESOURCE_KEY,
        description: "Resource mode: performance, balanced, aggressive or custom:<budget_mb|none>:<freeze_s>:<discard_s|none>:<grace_s>",
        default: "balanced",
    },
    SettingDef {
        key: DOWNLOADS_KEY,
        description: "Downloads folder (absolute path); empty default means the platform Downloads folder",
        default: "",
    },
    SettingDef {
        key: THEME_KEY,
        description: "Color theme: obsidian, graphite or polar",
        default: "obsidian",
    },
    SettingDef {
        key: MODE_KEY,
        description: "Light or dark look: auto (follows the system), light or dark",
        default: "auto",
    },
    SettingDef {
        key: ACCENT_KEY,
        description: "Custom accent color as #rrggbb; empty default means the theme's own accent",
        default: "",
    },
];

/// Settings key holding the search-suggestions choice (`on` or `off`).
pub const SUGGEST_KEY: &str = "search.suggestions";

/// Settings key holding the color theme.
pub const THEME_KEY: &str = "appearance.theme";

/// Settings key holding the light/dark choice.
pub const MODE_KEY: &str = "appearance.mode";

/// Settings key holding the custom accent color (`#rrggbb`, or nothing).
pub const ACCENT_KEY: &str = "appearance.accent";

/// Every known setting, in a fixed order.
#[must_use]
pub fn known_settings() -> &'static [SettingDef] {
    REGISTRY
}

fn def(key: &str) -> Result<&'static SettingDef, AppError> {
    REGISTRY
        .iter()
        .find(|d| d.key == key)
        .ok_or_else(|| AppError::UnknownSetting(key.to_owned()))
}

fn invalid(key: &str, reason: impl Into<String>) -> AppError {
    AppError::InvalidSetting {
        key: key.to_owned(),
        reason: reason.into(),
    }
}

/// Validate `value` for `key` and return the canonical storage form. An empty string
/// is returned for "store nothing" (`privacy.sites`, `appearance.accent`).
fn validate(key: &'static str, value: &str) -> Result<String, AppError> {
    match key {
        DEFAULT_KEY => value
            .parse::<PrivacyMode>()
            .map(|m| m.as_str().to_owned())
            .map_err(|e| invalid(key, e.to_string())),
        RESOURCE_KEY => value
            .parse::<ResourceMode>()
            .map(|m| m.to_string())
            .map_err(|e| invalid(key, e.to_string())),
        SEARCH_KEY => {
            let choice = match value.strip_prefix("custom:") {
                Some(rest) => {
                    let (name, template) = rest
                        .split_once('|')
                        .ok_or_else(|| invalid(key, "expected custom:<name>|<template>"))?;
                    SearchChoice::Custom {
                        name: name.to_owned(),
                        template: template.to_owned(),
                    }
                }
                None => SearchChoice::BuiltIn(value.to_owned()),
            };
            choice.validate().map_err(|e| invalid(key, e.to_string()))?;
            Ok(choice.to_setting())
        }
        SUGGEST_KEY => one_of(key, value, &["on", "off"]),
        THEME_KEY => one_of(key, value, &["obsidian", "graphite", "polar"]),
        MODE_KEY => one_of(key, value, &["auto", "light", "dark"]),
        ACCENT_KEY => {
            let v = value.trim();
            if v.is_empty() {
                return Ok(String::new());
            }
            let hex = v.strip_prefix('#').unwrap_or("");
            if hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                Ok(v.to_ascii_lowercase())
            } else {
                Err(invalid(key, format!("`{value}` is not a #rrggbb color")))
            }
        }
        DOWNLOADS_KEY => {
            if Path::new(value).is_absolute() {
                Ok(value.to_owned())
            } else {
                Err(invalid(key, format!("`{value}` is not an absolute path")))
            }
        }
        SITES_KEY => {
            let mut sites = BTreeMap::new();
            for entry in value.split(';').filter(|e| !e.trim().is_empty()) {
                let (host, mode) = entry
                    .split_once('=')
                    .ok_or_else(|| invalid(key, format!("`{entry}` is not host=mode")))?;
                let host =
                    privacy::normalize_host(host).map_err(|e| invalid(key, e.to_string()))?;
                let mode: PrivacyMode =
                    mode.trim()
                        .parse()
                        .map_err(|e: <PrivacyMode as std::str::FromStr>::Err| {
                            invalid(key, e.to_string())
                        })?;
                sites.insert(host, mode);
            }
            Ok(privacy::format_sites(&sites))
        }
        _ => Err(AppError::UnknownSetting(key.to_owned())),
    }
}

/// `value` (trimmed, lowercase) when it is one of `allowed`.
fn one_of(key: &str, value: &str, allowed: &[&str]) -> Result<String, AppError> {
    let v = value.trim().to_ascii_lowercase();
    if allowed.contains(&v.as_str()) {
        Ok(v)
    } else {
        Err(invalid(
            key,
            format!("`{value}` is not one of {}", allowed.join(", ")),
        ))
    }
}

/// The effective value: the stored one when it is usable, else the default.
fn effective(def: &SettingDef, stored: Option<String>) -> String {
    let Some(stored) = stored else {
        return def.default.to_owned();
    };
    if def.key == SITES_KEY {
        return privacy::format_sites(&privacy::parse_sites(&stored));
    }
    validate(def.key, &stored).unwrap_or_else(|_| def.default.to_owned())
}

fn info(def: &'static SettingDef, storage: &Storage) -> Result<SettingInfo, AppError> {
    let value = effective(def, storage.get_setting(def.key)?);
    Ok(SettingInfo {
        key: def.key,
        description: def.description,
        default: def.default,
        is_default: value == def.default,
        value,
    })
}

/// Every known setting with its current value.
pub(crate) fn list(storage: &Storage) -> Result<Vec<SettingInfo>, AppError> {
    REGISTRY.iter().map(|d| info(d, storage)).collect()
}

/// One known setting with its current value.
pub(crate) fn get(storage: &Storage, key: &str) -> Result<SettingInfo, AppError> {
    info(def(key)?, storage)
}

/// Validate and store `value`; returns the canonical value that was stored.
pub(crate) fn set(storage: &Storage, key: &str, value: &str) -> Result<SettingInfo, AppError> {
    let def = def(key)?;
    let canonical = validate(def.key, value)?;
    if canonical.is_empty() {
        storage.delete_setting(def.key)?;
    } else {
        storage.set_setting(def.key, &canonical)?;
    }
    info(def, storage)
}

/// Remove the stored value so the key reads as its default.
pub(crate) fn reset(storage: &Storage, key: &str) -> Result<SettingInfo, AppError> {
    let def = def(key)?;
    storage.delete_setting(def.key)?;
    info(def, storage)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn storage() -> Storage {
        Storage::open_in_memory().expect("in-memory storage")
    }

    fn is_invalid(r: Result<SettingInfo, AppError>) -> bool {
        matches!(r, Err(AppError::InvalidSetting { .. }))
    }

    #[test]
    fn list_contains_every_known_key() {
        let s = storage();
        let all = list(&s).unwrap();
        let keys: Vec<_> = all.iter().map(|i| i.key).collect();
        assert_eq!(
            keys,
            [
                "privacy.default",
                "privacy.sites",
                "search.engine",
                "search.suggestions",
                "resource.mode",
                "downloads.dir",
                "appearance.theme",
                "appearance.mode",
                "appearance.accent"
            ]
        );
        assert!(all.iter().all(|i| i.is_default && i.value == i.default));
        assert!(all.iter().all(|i| !i.description.is_empty()));
    }

    #[test]
    fn defaults_pass_their_own_validator() {
        for d in known_settings() {
            if !d.default.is_empty() {
                assert_eq!(validate(d.key, d.default).unwrap(), d.default, "{}", d.key);
            }
        }
    }

    #[test]
    fn set_valid_values() {
        let s = storage();
        assert_eq!(
            set(&s, "privacy.default", "strict").unwrap().value,
            "strict"
        );
        assert_eq!(set(&s, "search.engine", "bing").unwrap().value, "bing");
        let custom = "custom:Mine|https://example.com/?q={}";
        assert_eq!(set(&s, "search.engine", custom).unwrap().value, custom);
        assert_eq!(
            set(&s, "resource.mode", "aggressive").unwrap().value,
            "aggressive"
        );
        assert_eq!(
            set(&s, "resource.mode", "custom:512:30:none:5")
                .unwrap()
                .value,
            "custom:512:30:none:5"
        );
        assert_eq!(
            set(&s, "privacy.sites", "B.com.=off; a.com=strict")
                .unwrap()
                .value,
            "a.com=strict;b.com=off"
        );
        let dir = std::env::temp_dir();
        let dir = dir.to_str().unwrap();
        assert_eq!(set(&s, "downloads.dir", dir).unwrap().value, dir);
        assert!(!get(&s, "privacy.default").unwrap().is_default);
    }

    #[test]
    fn set_invalid_values() {
        let s = storage();
        assert!(is_invalid(set(&s, "privacy.default", "paranoid")));
        assert!(is_invalid(set(&s, "search.engine", "nosuch")));
        assert!(is_invalid(set(
            &s,
            "search.engine",
            "custom:x|https://a.b/"
        )));
        assert!(is_invalid(set(&s, "search.engine", "custom:nobar")));
        assert!(is_invalid(set(&s, "resource.mode", "turbo")));
        assert!(is_invalid(set(&s, "downloads.dir", "relative/dir")));
        assert!(is_invalid(set(&s, "privacy.sites", "a.com")));
        assert!(is_invalid(set(&s, "privacy.sites", "a.com=nope")));
        assert!(is_invalid(set(&s, "privacy.sites", "=strict")));
        // Nothing was stored by a rejected set.
        assert!(list(&s).unwrap().iter().all(|i| i.is_default));
        assert_eq!(s.get_setting("privacy.default").unwrap(), None);
    }

    #[test]
    fn appearance_settings_validate_and_normalise() {
        let s = storage();
        assert_eq!(
            set(&s, "appearance.theme", "Graphite").unwrap().value,
            "graphite"
        );
        assert_eq!(set(&s, "appearance.mode", "dark").unwrap().value, "dark");
        assert_eq!(
            set(&s, "appearance.accent", "#3A6EA5").unwrap().value,
            "#3a6ea5"
        );
        assert!(is_invalid(set(&s, "appearance.theme", "pink")));
        assert!(is_invalid(set(&s, "appearance.mode", "sepia")));
        for bad in ["red", "#fff", "3a6ea5", "#3a6ea5ff", "#gggggg"] {
            assert!(is_invalid(set(&s, "appearance.accent", bad)), "{bad}");
        }
        // Empty accent clears the stored value.
        assert!(set(&s, "appearance.accent", "").unwrap().is_default);
        assert_eq!(s.get_setting("appearance.accent").unwrap(), None);
    }

    #[test]
    fn suggestions_setting_is_on_off_and_defaults_on() {
        let s = storage();
        assert_eq!(get(&s, "search.suggestions").unwrap().value, "on");
        assert!(get(&s, "search.suggestions").unwrap().is_default);
        assert_eq!(set(&s, "search.suggestions", " OFF ").unwrap().value, "off");
        assert!(!get(&s, "search.suggestions").unwrap().is_default);
        for bad in ["maybe", "", "true", "1"] {
            assert!(is_invalid(set(&s, "search.suggestions", bad)), "{bad}");
        }
        // The rejected values changed nothing.
        assert_eq!(get(&s, "search.suggestions").unwrap().value, "off");
        assert!(set(&s, "search.suggestions", "on").unwrap().is_default);
    }

    #[test]
    fn unknown_key_is_a_distinct_error() {
        let s = storage();
        assert!(matches!(get(&s, "nope"), Err(AppError::UnknownSetting(k)) if k == "nope"));
        assert!(matches!(
            set(&s, "nope", "x"),
            Err(AppError::UnknownSetting(_))
        ));
        assert!(matches!(
            reset(&s, "nope"),
            Err(AppError::UnknownSetting(_))
        ));
    }

    #[test]
    fn reset_returns_to_default() {
        let s = storage();
        for d in known_settings() {
            let value = match d.key {
                "privacy.default" => "off",
                "privacy.sites" => "a.com=off",
                "search.engine" => "brave",
                "search.suggestions" => "off",
                "resource.mode" => "performance",
                "appearance.theme" => "polar",
                "appearance.mode" => "dark",
                "appearance.accent" => "#3a6ea5",
                _ => std::env::temp_dir().to_str().unwrap().to_owned().leak(),
            };
            set(&s, d.key, value).unwrap();
            assert!(!get(&s, d.key).unwrap().is_default, "{}", d.key);
            let after = reset(&s, d.key).unwrap();
            assert!(after.is_default && after.value == d.default, "{}", d.key);
            assert_eq!(s.get_setting(d.key).unwrap(), None);
        }
    }

    #[test]
    fn empty_sites_clears_overrides() {
        let s = storage();
        set(&s, "privacy.sites", "a.com=off").unwrap();
        let after = set(&s, "privacy.sites", "").unwrap();
        assert!(after.is_default);
        assert_eq!(s.get_setting("privacy.sites").unwrap(), None);
    }

    #[test]
    fn unusable_stored_value_reads_as_default() {
        let s = storage();
        s.set_setting("privacy.default", "garbage").unwrap();
        s.set_setting("downloads.dir", "relative").unwrap();
        assert!(get(&s, "privacy.default").unwrap().is_default);
        assert!(get(&s, "downloads.dir").unwrap().is_default);
    }

    #[test]
    fn values_persist_across_reopening_storage() {
        let dir = std::env::temp_dir().join(format!("oxira-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("oxira.db");
        {
            let (s, _) = Storage::open(&path).unwrap();
            set(&s, "privacy.default", "strict").unwrap();
            set(&s, "privacy.sites", "a.com=off").unwrap();
        }
        let (s, _) = Storage::open(&path).unwrap();
        assert_eq!(get(&s, "privacy.default").unwrap().value, "strict");
        assert_eq!(get(&s, "privacy.sites").unwrap().value, "a.com=off");
        assert!(get(&s, "search.engine").unwrap().is_default);
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
