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
//! in lowercase; `appearance.band_motion` holds `on` (default) or `off`: whether the top bar's
//! background drifts slowly (it also stops by itself under Reduce Motion, Low Power Mode and
//! while the window is not visible). The new tab page's Customize sheet keeps `newtab.wallpaper` (`auto`, a preset
//! id from [`WALLPAPER_PRESETS`], or the absolute path of an image file that exists),
//! `newtab.glass` (an integer 0..=100, 0 clear and 100 frosted, default 50) and five card
//! switches `newtab.show_clock`, `newtab.show_shortcuts`, `newtab.show_reading`,
//! `newtab.show_closed`, `newtab.show_blocked` (`on` default, or `off`) and a sixth,
//! `newtab.show_sponsored` (`on` default, or `off`): the few labelled "Sponsored" shortcut tiles
//! at the end of the shortcuts row (never shown in private or protected windows; the list that
//! ships with the app is empty). A wallpaper path whose
//! file is gone reads as `auto`. A key that is not stored (or whose stored value is unusable) reads as its
//! default, exactly as the running browser treats it.
//!
//! `update.auto_check` (`on` default, or `off`) is whether the browser looks for a new signed
//! version about once a day (nothing about the user is sent).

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
    SettingDef {
        key: BAND_MOTION_KEY,
        description: "Animated top bar background: on (slow drift of the light blobs; stops under Reduce Motion, Low Power Mode and in a hidden window) or off",
        default: "on",
    },
    SettingDef {
        key: NEWTAB_WALLPAPER_KEY,
        description: "New tab wallpaper: auto (dunes that follow the light or dark look), a preset (dusk, daylight, deep-sea, sunset, mist) or the absolute path of an image file",
        default: "auto",
    },
    SettingDef {
        key: NEWTAB_GLASS_KEY,
        description: "New tab glass: how frosted the cards are, 0 (clear) to 100 (frosted)",
        default: "50",
    },
    SettingDef {
        key: NEWTAB_CLOCK_KEY,
        description: "New tab: show the clock and greeting (on or off)",
        default: "on",
    },
    SettingDef {
        key: NEWTAB_SHORTCUTS_KEY,
        description: "New tab: show the most visited shortcuts (on or off)",
        default: "on",
    },
    SettingDef {
        key: NEWTAB_READING_KEY,
        description: "New tab: show the reading list (on or off; never shown in private or protected windows)",
        default: "on",
    },
    SettingDef {
        key: NEWTAB_CLOSED_KEY,
        description: "New tab: show recently closed tabs (on or off; never shown in private or protected windows)",
        default: "on",
    },
    SettingDef {
        key: NEWTAB_BLOCKED_KEY,
        description: "New tab: show the blocked trackers chip (on or off; never shown in private or protected windows)",
        default: "on",
    },
    SettingDef {
        key: NEWTAB_SPONSORED_KEY,
        description: "New tab: show sponsored shortcuts, a few tiles labelled Sponsored at the end of the shortcuts row (on or off; never shown in private or protected windows; nothing is tracked or sent)",
        default: "on",
    },
    SettingDef {
        key: UPDATE_AUTO_CHECK_KEY,
        description: "Updates: check for a new signed version automatically, about once a day (on or off; nothing about you is sent)",
        default: "on",
    },
];

/// Settings key holding the new tab wallpaper.
pub const NEWTAB_WALLPAPER_KEY: &str = "newtab.wallpaper";

/// Settings key holding the new tab glass level (0..=100).
pub const NEWTAB_GLASS_KEY: &str = "newtab.glass";

/// Settings key for showing the clock and greeting on the new tab page.
pub const NEWTAB_CLOCK_KEY: &str = "newtab.show_clock";

/// Settings key for showing the shortcuts on the new tab page.
pub const NEWTAB_SHORTCUTS_KEY: &str = "newtab.show_shortcuts";

/// Settings key for showing the reading list on the new tab page.
pub const NEWTAB_READING_KEY: &str = "newtab.show_reading";

/// Settings key for showing the recently closed tabs on the new tab page.
pub const NEWTAB_CLOSED_KEY: &str = "newtab.show_closed";

/// Settings key for showing the blocked trackers chip on the new tab page.
pub const NEWTAB_BLOCKED_KEY: &str = "newtab.show_blocked";

/// Settings key for showing the labelled sponsored shortcut tiles on the new tab page.
pub const NEWTAB_SPONSORED_KEY: &str = "newtab.show_sponsored";

/// Settings key for checking for updates automatically (`on` or `off`).
pub const UPDATE_AUTO_CHECK_KEY: &str = "update.auto_check";

/// The wallpaper ids besides `auto` and an image path.
pub const WALLPAPER_PRESETS: [&str; 5] = ["dusk", "daylight", "deep-sea", "sunset", "mist"];

/// Settings key holding the search-suggestions choice (`on` or `off`).
pub const SUGGEST_KEY: &str = "search.suggestions";

/// Settings key holding the color theme.
pub const THEME_KEY: &str = "appearance.theme";

/// Settings key holding the light/dark choice.
pub const MODE_KEY: &str = "appearance.mode";

/// Settings key holding the custom accent color (`#rrggbb`, or nothing).
pub const ACCENT_KEY: &str = "appearance.accent";

/// Settings key holding the animated band background choice (`on` or `off`).
pub const BAND_MOTION_KEY: &str = "appearance.band_motion";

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
        BAND_MOTION_KEY => one_of(key, value, &["on", "off"]),
        NEWTAB_CLOCK_KEY
        | NEWTAB_SHORTCUTS_KEY
        | NEWTAB_READING_KEY
        | NEWTAB_CLOSED_KEY
        | NEWTAB_BLOCKED_KEY
        | NEWTAB_SPONSORED_KEY
        | UPDATE_AUTO_CHECK_KEY => one_of(key, value, &["on", "off"]),
        NEWTAB_GLASS_KEY => match value.trim().parse::<u8>() {
            Ok(n) if n <= 100 => Ok(n.to_string()),
            _ => Err(invalid(
                key,
                format!("`{value}` is not a whole number 0 to 100"),
            )),
        },
        NEWTAB_WALLPAPER_KEY => {
            let v = value.trim();
            let lower = v.to_ascii_lowercase();
            if lower == "auto" || WALLPAPER_PRESETS.contains(&lower.as_str()) {
                Ok(lower)
            } else if Path::new(v).is_absolute() && Path::new(v).is_file() {
                Ok(v.to_owned())
            } else {
                Err(invalid(
                    key,
                    format!("`{value}` is not auto, a preset or the path of an existing file"),
                ))
            }
        }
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
                "appearance.accent",
                "appearance.band_motion",
                "newtab.wallpaper",
                "newtab.glass",
                "newtab.show_clock",
                "newtab.show_shortcuts",
                "newtab.show_reading",
                "newtab.show_closed",
                "newtab.show_blocked",
                "newtab.show_sponsored",
                "update.auto_check"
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
                "appearance.band_motion" => "off",
                "newtab.wallpaper" => "sunset",
                "newtab.glass" => "80",
                "update.auto_check" => "off",
                k if k.starts_with("newtab.show_") => "off",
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
        let dir = std::env::temp_dir().join(format!("tower-settings-{}", std::process::id()));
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

    #[test]
    fn newtab_defaults_are_auto_fifty_and_everything_on() {
        let s = storage();
        assert_eq!(get(&s, "newtab.wallpaper").unwrap().value, "auto");
        assert_eq!(get(&s, "newtab.glass").unwrap().value, "50");
        for key in [
            "newtab.show_clock",
            "newtab.show_shortcuts",
            "newtab.show_reading",
            "newtab.show_closed",
            "newtab.show_blocked",
            "newtab.show_sponsored",
        ] {
            let info = get(&s, key).unwrap();
            assert!(info.is_default && info.value == "on", "{key}");
            assert!(!info.description.is_empty(), "{key}");
        }
    }

    #[test]
    fn newtab_switches_accept_on_and_off_only() {
        let s = storage();
        for key in [
            "newtab.show_clock",
            "newtab.show_shortcuts",
            "newtab.show_reading",
            "newtab.show_closed",
            "newtab.show_blocked",
            "newtab.show_sponsored",
        ] {
            assert_eq!(set(&s, key, " OFF ").unwrap().value, "off", "{key}");
            assert!(!get(&s, key).unwrap().is_default);
            for bad in ["", "yes", "1", "true"] {
                assert!(is_invalid(set(&s, key, bad)), "{key} {bad}");
            }
            assert_eq!(get(&s, key).unwrap().value, "off", "{key}");
            assert!(set(&s, key, "on").unwrap().is_default);
        }
    }

    #[test]
    fn update_auto_check_defaults_on_validates_and_round_trips() {
        let s = storage();
        let info = get(&s, "update.auto_check").unwrap();
        assert!(info.is_default && info.value == "on" && !info.description.is_empty());
        assert_eq!(set(&s, "update.auto_check", " OFF ").unwrap().value, "off");
        assert!(!get(&s, "update.auto_check").unwrap().is_default);
        for bad in ["", "yes", "1", "true", "daily"] {
            assert!(is_invalid(set(&s, "update.auto_check", bad)), "{bad}");
        }
        assert_eq!(get(&s, "update.auto_check").unwrap().value, "off");
        assert!(set(&s, "update.auto_check", "on").unwrap().is_default);
    }

    #[test]
    fn newtab_glass_is_a_whole_number_from_0_to_100() {
        let s = storage();
        for (given, stored) in [("0", "0"), ("100", "100"), (" 37 ", "37"), ("007", "7")] {
            assert_eq!(set(&s, "newtab.glass", given).unwrap().value, stored);
        }
        for bad in ["", "-1", "101", "50.5", "abc", "256", "1e2"] {
            assert!(is_invalid(set(&s, "newtab.glass", bad)), "{bad}");
        }
        assert_eq!(get(&s, "newtab.glass").unwrap().value, "7");
        assert!(set(&s, "newtab.glass", "50").unwrap().is_default);
    }

    #[test]
    fn newtab_wallpaper_takes_auto_presets_and_existing_files() {
        let s = storage();
        for preset in ["auto", "dusk", "daylight", "deep-sea", "sunset", "mist"] {
            assert_eq!(set(&s, "newtab.wallpaper", preset).unwrap().value, preset);
        }
        assert_eq!(set(&s, "newtab.wallpaper", " Mist ").unwrap().value, "mist");
        let dir = std::env::temp_dir().join(format!("tower-wall-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("wall.png");
        std::fs::write(&file, b"x").unwrap();
        let path = file.to_str().unwrap();
        assert_eq!(set(&s, "newtab.wallpaper", path).unwrap().value, path);
        for bad in [
            "",
            "ocean",
            "relative/wall.png",
            dir.join("missing.png").to_str().unwrap(),
            dir.to_str().unwrap(),
        ] {
            assert!(is_invalid(set(&s, "newtab.wallpaper", bad)), "{bad}");
        }
        assert_eq!(get(&s, "newtab.wallpaper").unwrap().value, path);
        // The file goes away: the stored path reads as the default, `auto`.
        std::fs::remove_file(&file).unwrap();
        let info = get(&s, "newtab.wallpaper").unwrap();
        assert!(info.is_default && info.value == "auto");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn newtab_values_persist_across_reopening_storage() {
        let dir = std::env::temp_dir().join(format!("tower-newtab-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("oxira.db");
        {
            let (s, _) = Storage::open(&path).unwrap();
            set(&s, "newtab.wallpaper", "deep-sea").unwrap();
            set(&s, "newtab.glass", "80").unwrap();
            set(&s, "newtab.show_reading", "off").unwrap();
        }
        let (s, _) = Storage::open(&path).unwrap();
        assert_eq!(get(&s, "newtab.wallpaper").unwrap().value, "deep-sea");
        assert_eq!(get(&s, "newtab.glass").unwrap().value, "80");
        assert_eq!(get(&s, "newtab.show_reading").unwrap().value, "off");
        assert!(get(&s, "newtab.show_clock").unwrap().is_default);
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn band_motion_defaults_to_on_and_takes_on_or_off() {
        let s = storage();
        let info = get(&s, "appearance.band_motion").unwrap();
        assert!(info.is_default && info.value == "on");
        assert!(!info.description.is_empty());
        assert_eq!(
            set(&s, "appearance.band_motion", " OFF ").unwrap().value,
            "off"
        );
        for bad in ["", "yes", "1", "true", "auto"] {
            assert!(is_invalid(set(&s, "appearance.band_motion", bad)), "{bad}");
        }
        assert_eq!(get(&s, "appearance.band_motion").unwrap().value, "off");
        assert!(set(&s, "appearance.band_motion", "on").unwrap().is_default);
        // An unusable stored value reads as the default.
        s.set_setting("appearance.band_motion", "maybe").unwrap();
        assert!(get(&s, "appearance.band_motion").unwrap().is_default);
    }

    #[test]
    fn band_motion_persists_across_reopening_storage() {
        let dir = std::env::temp_dir().join(format!("tower-band-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("oxira.db");
        {
            let (s, _) = Storage::open(&path).unwrap();
            set(&s, "appearance.band_motion", "off").unwrap();
        }
        let (s, _) = Storage::open(&path).unwrap();
        assert_eq!(get(&s, "appearance.band_motion").unwrap().value, "off");
        drop(s);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
