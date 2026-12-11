//! The pure logic of the settings panel (no Slint, no AppKit, no app-core calls): the section
//! list, the narrow-window rule, and the parsing, validation and grouping of the values the
//! window edits. `settings_ui` renders and wires it.
//!
//! The window is app-wide: it always reads and writes the NORMAL profile, also when it was opened
//! from a private or protected window. The validation here only gives early, readable errors;
//! app-core (`settings.rs`) stays the authority and rejects what it does not accept.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use app_core::{LoginSummary, PermissionKind, SitePermission};

/// The app's name as the settings panel shows it (one place, so a rename touches one line).
pub const APP_NAME: &str = engine_api::brand::PRODUCT_NAME;

/// Below this window width (logical px) the sidebar turns into a row of section buttons on top.
pub const NARROW_BELOW: f32 = 640.0;

/// Smallest browser window (logical px): 480 x 360 keeps the left pill, a shortened island and the
/// right pill on one band. Mirrored by `min-width` / `min-height` of `ShellWindow` in
/// `ui/shell.slint`.
pub const BROWSER_MIN_WIDTH: f32 = 480.0;
/// See [`BROWSER_MIN_WIDTH`].
pub const BROWSER_MIN_HEIGHT: f32 = 360.0;

/// How the settings panel lays out its navigation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// Sidebar on the left, cards on the right.
    Wide,
    /// A scrollable row of section buttons on top, cards below.
    Narrow,
}

/// The layout for a window `width` logical px wide: narrow below [`NARROW_BELOW`].
#[must_use]
pub fn layout_for(width: f32) -> Layout {
    if width < NARROW_BELOW {
        Layout::Narrow
    } else {
        Layout::Wide
    }
}

/// One section of the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    /// Search engine and suggestions.
    General,
    /// Default privacy mode and per-site exceptions.
    Privacy,
    /// Remembered camera, microphone, location and notification decisions.
    SitePermissions,
    /// Saved logins.
    Passwords,
    /// Resource mode.
    Resources,
    /// Downloads folder.
    Downloads,
    /// Theme, light/dark mode, accent.
    Appearance,
    /// Import from other browsers.
    Import,
    /// Make this app the default browser.
    DefaultBrowser,
}

/// Every section in sidebar order.
pub const SECTIONS: [Section; 9] = [
    Section::General,
    Section::Privacy,
    Section::SitePermissions,
    Section::Passwords,
    Section::Resources,
    Section::Downloads,
    Section::Appearance,
    Section::Import,
    Section::DefaultBrowser,
];

impl Section {
    /// The title in the sidebar and above the cards.
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Privacy => "Privacy",
            Self::SitePermissions => "Site permissions",
            Self::Passwords => "Passwords",
            Self::Resources => "Resource mode",
            Self::Downloads => "Downloads",
            Self::Appearance => "Appearance",
            Self::Import => "Import",
            Self::DefaultBrowser => "Default browser",
        }
    }

    /// The position in [`SECTIONS`].
    #[must_use]
    pub fn index(self) -> usize {
        SECTIONS.iter().position(|s| *s == self).unwrap_or(0)
    }

    /// The section at `index` (the first one for an index out of range).
    #[must_use]
    pub fn from_index(index: i32) -> Self {
        usize::try_from(index)
            .ok()
            .and_then(|i| SECTIONS.get(i).copied())
            .unwrap_or(SECTIONS[0])
    }
}

/// The section index the settings panel shows when it is opened: the requested section, or,
/// when none is asked for (⌘, and the dots menu's "All settings…"), the one it already shows (the
/// last used one; the first on a new window). `current` out of range counts as the first one.
#[must_use]
pub fn section_to_show(current: i32, requested: Option<Section>) -> i32 {
    let section = requested.unwrap_or_else(|| Section::from_index(current));
    i32::try_from(section.index()).unwrap_or(0)
}

// -------------------------------------------------------- settings search

/// One setting row the panel's search can find (also what a search hit is).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchEntry {
    /// The section that shows the row.
    pub section: Section,
    /// The row's title.
    pub label: &'static str,
    /// The row's description (empty when it has none).
    pub help: &'static str,
}

const fn entry(section: Section, label: &'static str, help: &'static str) -> SearchEntry {
    SearchEntry {
        section,
        label,
        help,
    }
}

const fn resource_entry(i: usize) -> SearchEntry {
    entry(
        Section::Resources,
        RESOURCE_CHOICES[i].title,
        RESOURCE_CHOICES[i].detail,
    )
}

/// Every setting row, in [`SECTIONS`] order and then row order. It must list the same labels as
/// the section bodies in `ui/settings.slint`: change both together. Rows built from user data
/// (site exceptions, remembered decisions, saved logins, browsers to import from) are not listed.
pub const SEARCH_INDEX: &[SearchEntry] = &[
    entry(
        Section::General,
        "Search engine",
        "The address bar and the Launchpad search use it.",
    ),
    entry(
        Section::General,
        "Custom search engine",
        "Use {} where the search text goes, for example https://example.com/search?q={}",
    ),
    entry(
        Section::General,
        "Search suggestions",
        "Ask the search engine for suggestions while you type in the address bar.",
    ),
    entry(
        Section::General,
        "Check for updates automatically",
        "Looks for a new signed version about once a day. Nothing about you is sent.",
    ),
    entry(
        Section::Privacy,
        "Default privacy mode",
        "Strict also blocks third-party requests. Balanced blocks ads and trackers. Off blocks nothing.",
    ),
    entry(
        Section::Privacy,
        "Sponsored shortcuts",
        "A few tiles labelled Sponsored at the end of the new tab panel's shortcuts. Nothing is tracked or sent; never shown in private or protected windows.",
    ),
    entry(Section::Privacy, "Site exceptions", ""),
    entry(
        Section::Privacy,
        "Add a site",
        "The mode applies to the site and its subdomains.",
    ),
    entry(
        Section::SitePermissions,
        "Site permissions",
        "Sites you allowed or blocked to use the camera, the microphone, your location or notifications. Reset a decision and the site asks again.",
    ),
    entry(
        Section::Passwords,
        "Saved logins",
        "Passwords are never shown here.",
    ),
    resource_entry(0),
    resource_entry(1),
    resource_entry(2),
    resource_entry(3),
    entry(
        Section::Resources,
        "Custom limits",
        "Memory limit in MB and discard time can stay empty (no limit, never). Times are in seconds.",
    ),
    entry(Section::Downloads, "Downloads folder", ""),
    entry(Section::Appearance, "Theme", ""),
    entry(
        Section::Appearance,
        "Light or dark",
        "Auto follows the system.",
    ),
    entry(
        Section::Appearance,
        "Accent color",
        "Used for the highlighted controls.",
    ),
    entry(
        Section::Appearance,
        "Animated background",
        "The top bar's light blobs drift slowly. It stops by itself with Reduce Motion, Low Power Mode and while the window is hidden.",
    ),
    entry(
        Section::Import,
        "Import",
        "Bring bookmarks and history from another browser on this Mac, or passwords from a CSV file.",
    ),
    entry(
        Section::Import,
        crate::panels::MENU_CSV_LABEL,
        "Passwords from a CSV file exported by another browser",
    ),
    entry(Section::DefaultBrowser, "Default browser", ""),
];

/// `text` lowercased with Latin and Turkish accents removed (ı, İ and I all become i).
fn fold(text: &str) -> String {
    text.chars()
        .flat_map(|c| match c {
            'İ' => 'i'.to_lowercase(),
            other => other.to_lowercase(),
        })
        // Combining marks of decomposed text.
        .filter(|c| !('\u{300}'..='\u{36f}').contains(c))
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => 'a',
            'ç' | 'ć' | 'č' => 'c',
            'ď' | 'đ' => 'd',
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => 'e',
            'ğ' => 'g',
            'ì' | 'í' | 'î' | 'ï' | 'ī' | 'į' | 'ı' => 'i',
            'ł' => 'l',
            'ñ' | 'ń' | 'ň' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' => 'o',
            'ř' => 'r',
            'ś' | 'ş' | 'š' => 's',
            'ţ' | 'ť' => 't',
            'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' | 'ų' => 'u',
            'ý' | 'ÿ' => 'y',
            'ź' | 'ż' | 'ž' => 'z',
            other => other,
        })
        .collect()
}

/// Whether `query` searches at all (it is more than spaces).
#[must_use]
pub fn is_search(query: &str) -> bool {
    !query.trim().is_empty()
}

/// The rows of [`SEARCH_INDEX`] whose label or description contains `query`, ignoring case,
/// accents and surrounding spaces; nothing for a query that is not a search ([`is_search`]).
#[must_use]
pub fn search_settings(query: &str) -> Vec<SearchEntry> {
    if !is_search(query) {
        return Vec::new();
    }
    let needle = fold(query.trim());
    SEARCH_INDEX
        .iter()
        .filter(|e| fold(e.label).contains(&needle) || fold(e.help).contains(&needle))
        .copied()
        .collect()
}

// ----------------------------------------------------------------- search

/// The id of the "Custom…" entry in the search engine list.
pub const CUSTOM_ENGINE_ID: &str = "custom";

/// The `search.engine` value of a custom engine, or the reason it is not acceptable: a name
/// without `|` or line breaks, and a template that is an http(s) address with exactly one `{}`.
///
/// # Errors
/// A short sentence naming the problem.
pub fn custom_engine_value(name: &str, template: &str) -> Result<String, String> {
    let name = name.trim();
    let template = template.trim();
    if name.is_empty() {
        return Err("Enter a name for the search engine".to_owned());
    }
    if name.contains(['|', '\n', '\r']) {
        return Err("The name cannot contain | or a line break".to_owned());
    }
    if template.is_empty() {
        return Err("Enter the search address, with {} where the search text goes".to_owned());
    }
    let lower = template.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err("The address must start with http:// or https://".to_owned());
    }
    if template.matches("{}").count() != 1 {
        return Err("The address must contain {} exactly once".to_owned());
    }
    if template.contains(char::is_whitespace) {
        return Err("The address cannot contain spaces".to_owned());
    }
    Ok(format!("custom:{name}|{template}"))
}

/// What a stored `search.engine` value says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineValue {
    /// A built-in engine id.
    BuiltIn(String),
    /// A custom engine.
    Custom {
        /// Its name.
        name: String,
        /// Its address template.
        template: String,
    },
}

/// Parses a stored `search.engine` value (`google`, or `custom:<name>|<template>`).
#[must_use]
pub fn parse_engine_value(value: &str) -> EngineValue {
    if let Some(rest) = value.strip_prefix("custom:")
        && let Some((name, template)) = rest.split_once('|')
    {
        return EngineValue::Custom {
            name: name.to_owned(),
            template: template.to_owned(),
        };
    }
    EngineValue::BuiltIn(value.to_owned())
}

// ---------------------------------------------------------------- privacy

/// The three privacy modes, as stored.
pub const PRIVACY_MODES: [&str; 3] = ["strict", "balanced", "off"];

/// The label of a privacy mode.
#[must_use]
pub fn privacy_label(mode: &str) -> &'static str {
    match mode {
        "strict" => "Strict",
        "balanced" => "Balanced",
        "off" => "Off",
        _ => "Balanced",
    }
}

/// One per-site privacy exception.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SiteRule {
    /// The host, lower case, without a trailing dot.
    pub host: String,
    /// `strict`, `balanced` or `off`.
    pub mode: String,
}

/// A host as stored: trimmed, lower case, no trailing dot; `None` when it is empty or holds
/// spaces, control characters, `;` or `=`.
#[must_use]
pub fn normalize_host(host: &str) -> Option<String> {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty()
        || host
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == ';' || c == '=')
    {
        None
    } else {
        Some(host)
    }
}

/// Parses a stored `privacy.sites` value (`host=mode;host=mode`). Entries that are not
/// `host=mode` with a known mode are skipped; a host that appears twice keeps its last mode;
/// the result is sorted by host.
#[must_use]
pub fn parse_sites(value: &str) -> Vec<SiteRule> {
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    for entry in value.split(';') {
        let Some((host, mode)) = entry.split_once('=') else {
            continue;
        };
        let mode = mode.trim();
        if !PRIVACY_MODES.contains(&mode) {
            continue;
        }
        if let Some(host) = normalize_host(host) {
            map.insert(host, mode.to_owned());
        }
    }
    map.into_iter()
        .map(|(host, mode)| SiteRule { host, mode })
        .collect()
}

/// The `privacy.sites` value of `rules`: `host=mode` pairs joined by `;`, sorted by host.
#[must_use]
pub fn serialise_sites(rules: &[SiteRule]) -> String {
    let mut sorted: Vec<&SiteRule> = rules.iter().collect();
    sorted.sort_by(|a, b| a.host.cmp(&b.host));
    let mut out = String::new();
    for rule in sorted {
        if !out.is_empty() {
            out.push(';');
        }
        let _ = write!(out, "{}={}", rule.host, rule.mode);
    }
    out
}

/// `rules` with `host` set to `mode` (an existing rule for that host is replaced).
///
/// # Errors
/// A sentence when the host is empty or has characters that cannot be stored, or the mode is
/// unknown.
pub fn add_site(rules: &[SiteRule], host: &str, mode: &str) -> Result<Vec<SiteRule>, String> {
    let Some(host) = normalize_host(host) else {
        return Err("Enter a site such as example.com".to_owned());
    };
    if !PRIVACY_MODES.contains(&mode) {
        return Err("Choose Strict, Balanced or Off".to_owned());
    }
    let mut next: Vec<SiteRule> = rules.iter().filter(|r| r.host != host).cloned().collect();
    next.push(SiteRule {
        host,
        mode: mode.to_owned(),
    });
    next.sort_by(|a, b| a.host.cmp(&b.host));
    Ok(next)
}

/// `rules` without the rule for `host`.
#[must_use]
pub fn remove_site(rules: &[SiteRule], host: &str) -> Vec<SiteRule> {
    rules.iter().filter(|r| r.host != host).cloned().collect()
}

// ------------------------------------------------------- site permissions

/// One remembered decision of a site.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionLine {
    /// The permission.
    pub kind: PermissionKind,
    /// "Camera", ...
    pub label: &'static str,
    /// `true`: Allowed, `false`: Blocked.
    pub allowed: bool,
}

/// All remembered decisions of one origin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionGroup {
    /// The origin (`https://example.com`).
    pub origin: String,
    /// Its decisions: camera, microphone, location, notifications.
    pub lines: Vec<PermissionLine>,
}

/// The label of a permission.
#[must_use]
pub fn permission_label(kind: PermissionKind) -> &'static str {
    match kind {
        PermissionKind::Camera => "Camera",
        PermissionKind::Microphone => "Microphone",
        PermissionKind::Location => "Location",
        PermissionKind::Notifications => "Notifications",
        _ => "Other",
    }
}

/// Groups the decisions by origin (sorted by origin); inside a group the kinds keep the fixed
/// order camera, microphone, location, notifications.
#[must_use]
pub fn group_permissions(list: &[SitePermission]) -> Vec<PermissionGroup> {
    let mut map: BTreeMap<&str, Vec<PermissionLine>> = BTreeMap::new();
    for p in list {
        map.entry(p.origin.as_str())
            .or_default()
            .push(PermissionLine {
                kind: p.kind,
                label: permission_label(p.kind),
                allowed: p.allow,
            });
    }
    map.into_iter()
        .map(|(origin, mut lines)| {
            lines.sort_by_key(|l| l.kind);
            PermissionGroup {
                origin: origin.to_owned(),
                lines,
            }
        })
        .collect()
}

// -------------------------------------------------------------- passwords

/// One row of the saved passwords list: the origin and the user name. The password is never part
/// of it (the core does not hand it out).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginLine {
    /// Storage id.
    pub id: i64,
    /// The origin.
    pub origin: String,
    /// The user name, or a placeholder.
    pub username: String,
}

/// The rows of `logins`, sorted by origin then user name.
#[must_use]
pub fn login_lines(logins: &[LoginSummary]) -> Vec<LoginLine> {
    let mut lines: Vec<LoginLine> = logins
        .iter()
        .map(|l| LoginLine {
            id: l.id,
            origin: l.origin.clone(),
            username: if l.username.is_empty() {
                crate::panels::NO_USERNAME_LABEL.to_owned()
            } else {
                l.username.clone()
            },
        })
        .collect();
    lines.sort_by(|a, b| (&a.origin, &a.username).cmp(&(&b.origin, &b.username)));
    lines
}

// -------------------------------------------------------- resource mode

/// A resource mode the window offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResourceChoice {
    /// The stored value (`custom` stands for the custom card; its value is built from the fields).
    pub id: &'static str,
    /// The card title.
    pub title: &'static str,
    /// The card text.
    pub detail: &'static str,
}

/// The resource modes, in card order. The texts follow `core_resource::ResourceMode`.
pub const RESOURCE_CHOICES: [ResourceChoice; 4] = [
    ResourceChoice {
        id: "performance",
        title: "Performance",
        detail: "No memory limit. Tabs freeze after 10 minutes and are never discarded.",
    },
    ResourceChoice {
        id: "balanced",
        title: "Balanced",
        detail: "A quarter of the system memory. Freeze after 2 minutes, discard after 20.",
    },
    ResourceChoice {
        id: "aggressive",
        title: "Aggressive",
        detail: "An eighth of the system memory. Freeze after 30 seconds, discard after 5 minutes.",
    },
    ResourceChoice {
        id: "custom",
        title: "Custom",
        detail: "Your own limits.",
    },
];

/// The four custom fields as the window shows them (empty means "none" for the optional two).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CustomResource {
    /// Memory budget in MB; empty: no limit.
    pub budget_mb: String,
    /// Seconds before an idle tab freezes.
    pub freeze_s: String,
    /// Seconds before a frozen tab is discarded; empty: never.
    pub discard_s: String,
    /// Seconds a new or just-used tab is left alone.
    pub grace_s: String,
}

/// Which card a stored `resource.mode` value selects, and the custom fields it holds.
#[must_use]
pub fn parse_resource_value(value: &str) -> (&'static str, CustomResource) {
    for choice in &RESOURCE_CHOICES[..3] {
        if choice.id == value {
            return (choice.id, CustomResource::default());
        }
    }
    let Some(rest) = value.strip_prefix("custom:") else {
        return ("balanced", CustomResource::default());
    };
    let parts: Vec<&str> = rest.split(':').collect();
    let [budget, freeze, discard, grace] = parts.as_slice() else {
        return ("custom", CustomResource::default());
    };
    let optional = |s: &str| {
        if s == "none" {
            String::new()
        } else {
            s.to_owned()
        }
    };
    (
        "custom",
        CustomResource {
            budget_mb: optional(budget),
            freeze_s: (*freeze).to_owned(),
            discard_s: optional(discard),
            grace_s: (*grace).to_owned(),
        },
    )
}

/// The `resource.mode` value of custom fields.
///
/// # Errors
/// A sentence naming the field that is not a whole number of at least 0.
pub fn custom_resource_value(fields: &CustomResource) -> Result<String, String> {
    fn number(text: &str, name: &str) -> Result<u64, String> {
        text.trim()
            .parse::<u64>()
            .map_err(|_| format!("{name} must be a whole number"))
    }
    fn optional(text: &str, name: &str) -> Result<String, String> {
        let text = text.trim();
        if text.is_empty() || text.eq_ignore_ascii_case("none") {
            Ok("none".to_owned())
        } else {
            number(text, name).map(|n| n.to_string())
        }
    }
    let budget = optional(&fields.budget_mb, "Memory limit")?;
    let freeze = number(&fields.freeze_s, "Freeze after")?;
    let discard = optional(&fields.discard_s, "Discard after")?;
    let grace = number(&fields.grace_s, "Grace time")?;
    Ok(format!("custom:{budget}:{freeze}:{discard}:{grace}"))
}

// ------------------------------------------------------------- appearance

/// A theme card: the stored id and the title.
pub const THEME_CHOICES: [(&str, &str); 3] = [
    ("obsidian", "Obsidian"),
    ("graphite", "Graphite + Bronze"),
    ("polar", "Polar"),
];

/// The light/dark choices: the stored value and the label.
pub const MODE_CHOICES: [(&str, &str); 3] =
    [("auto", "Auto"), ("light", "Light"), ("dark", "Dark")];

/// The accent swatches (`#rrggbb`); "Theme default" resets the setting.
pub const ACCENT_SWATCHES: [&str; 8] = [
    "#d9a066", "#6fa3dc", "#4cc38a", "#e5646e", "#a78bfa", "#e8c14f", "#f08a4b", "#9aa0a6",
];

// ---------------------------------------------------------- default browser

/// What is known about the default browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DefaultBrowser {
    /// Not running from an app bundle (a development run): cannot be set.
    Unbundled,
    /// This app opens web links.
    Default,
    /// Another app does (or none is known).
    NotDefault,
}

/// Decides the status. `own` is the path of this app's bundle (`None` when not bundled),
/// `current` the path of the app that opens `https` links now (`None` when unknown).
#[must_use]
pub fn default_browser_status(own: Option<&str>, current: Option<&str>) -> DefaultBrowser {
    let Some(own) = own else {
        return DefaultBrowser::Unbundled;
    };
    let same = |a: &str, b: &str| a.trim_end_matches('/') == b.trim_end_matches('/');
    match current {
        Some(current) if same(own, current) => DefaultBrowser::Default,
        _ => DefaultBrowser::NotDefault,
    }
}

impl DefaultBrowser {
    /// The status line.
    #[must_use]
    pub fn text(self) -> String {
        match self {
            Self::Default => format!("{APP_NAME} is your default browser"),
            Self::NotDefault => format!("{APP_NAME} is not your default browser"),
            Self::Unbundled => format!("{APP_NAME} cannot be made the default browser from here"),
        }
    }

    /// The label of the button.
    #[must_use]
    pub fn button_label() -> String {
        format!("Make {APP_NAME} the default browser")
    }

    /// Whether the button works.
    #[must_use]
    pub fn can_set(self) -> bool {
        self == Self::NotDefault
    }

    /// The note under the button, or empty.
    #[must_use]
    pub fn note(self) -> &'static str {
        match self {
            Self::Unbundled => "Available in the installed app",
            _ => "",
        }
    }
}

/// The note of a finished attempt to become the default browser.
#[must_use]
pub fn default_browser_result(result: &Result<(), String>) -> String {
    match result {
        Ok(()) => String::new(),
        Err(why) => format!("Could not change the default browser: {why}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(query: &str) -> Vec<&'static str> {
        search_settings(query).iter().map(|h| h.label).collect()
    }

    #[test]
    fn settings_search_matches_labels_and_help_across_sections() {
        let hits = search_settings("  search ");
        assert_eq!(hits[0].label, "Search engine");
        assert!(hits.iter().any(|h| h.label == "Search suggestions"));
        let hits = search_settings("passwords");
        let sections: Vec<Section> = hits.iter().map(|h| h.section).collect();
        assert!(sections.contains(&Section::Passwords));
        assert!(sections.contains(&Section::Import));
        // Hits keep the section order.
        assert!(sections.windows(2).all(|w| w[0].index() <= w[1].index()));
    }

    #[test]
    fn settings_search_ignores_case_and_accents() {
        assert_eq!(fold("GIZLILIK"), fold("gizlilik"));
        assert_eq!(fold("GİZLİLİK"), "gizlilik");
        assert_eq!(fold("gızlılık"), "gizlilik");
        assert_eq!(fold("İndir"), "indir");
        assert_eq!(fold("Şğüöçé e\u{301}"), "sguoce e");
        assert_eq!(labels("ACCENT"), labels("accent"));
        assert_eq!(labels("áccént"), labels("accent"));
        assert!(labels("THÈME").contains(&"Theme"));
        assert!(labels("DOWNLOADS FOLDER").contains(&"Downloads folder"));
    }

    #[test]
    fn settings_search_of_nothing_is_no_search() {
        for query in ["", "   ", "\t"] {
            assert!(!is_search(query));
            assert!(search_settings(query).is_empty());
        }
    }

    #[test]
    fn settings_search_without_a_hit_is_empty() {
        assert!(is_search("zzzz"));
        assert!(search_settings("zzzz").is_empty());
    }

    #[test]
    fn settings_search_index_covers_every_section_in_order() {
        for section in SECTIONS {
            assert!(
                SEARCH_INDEX.iter().any(|e| e.section == section),
                "{section:?}"
            );
        }
        assert!(
            SEARCH_INDEX
                .windows(2)
                .all(|w| w[0].section.index() <= w[1].section.index())
        );
    }

    fn rule(host: &str, mode: &str) -> SiteRule {
        SiteRule {
            host: host.to_owned(),
            mode: mode.to_owned(),
        }
    }

    #[test]
    fn opening_settings_keeps_the_section_or_jumps_to_the_requested_one() {
        // No request: the window keeps its section (an out-of-range one becomes the first).
        assert_eq!(section_to_show(0, None), 0);
        assert_eq!(section_to_show(4, None), 4);
        assert_eq!(section_to_show(99, None), 0);
        assert_eq!(section_to_show(-1, None), 0);
        // A request wins, whatever was shown before.
        assert_eq!(section_to_show(4, Some(Section::Privacy)), 1);
        assert_eq!(section_to_show(0, Some(Section::DefaultBrowser)), 8);
        for section in SECTIONS {
            let shown = section_to_show(3, Some(section));
            assert_eq!(Section::from_index(shown), section);
        }
    }

    #[test]
    fn the_sections_come_in_a_fixed_order() {
        let titles: Vec<&str> = SECTIONS.iter().map(|s| s.title()).collect();
        assert_eq!(
            titles,
            [
                "General",
                "Privacy",
                "Site permissions",
                "Passwords",
                "Resource mode",
                "Downloads",
                "Appearance",
                "Import",
                "Default browser"
            ]
        );
        for (i, section) in SECTIONS.iter().enumerate() {
            assert_eq!(section.index(), i);
            assert_eq!(Section::from_index(i32::try_from(i).unwrap()), *section);
        }
        assert_eq!(Section::from_index(-1), Section::General);
        assert_eq!(Section::from_index(99), Section::General);
    }

    #[test]
    fn the_sidebar_turns_into_a_top_picker_below_640_px() {
        assert_eq!(layout_for(480.0), Layout::Narrow);
        assert_eq!(layout_for(639.9), Layout::Narrow);
        assert_eq!(layout_for(640.0), Layout::Wide);
        assert_eq!(layout_for(1000.0), Layout::Wide);
        const { assert!(BROWSER_MIN_WIDTH <= 500.0 && BROWSER_MIN_HEIGHT <= 400.0) };
    }

    #[test]
    fn a_custom_engine_needs_a_name_an_http_address_and_one_placeholder() {
        assert_eq!(
            custom_engine_value(" Mine ", " https://e.com/s?q={} "),
            Ok("custom:Mine|https://e.com/s?q={}".to_owned())
        );
        assert!(custom_engine_value("Mine", "http://e.com/{}").is_ok());
        assert!(custom_engine_value("Mine", "HTTPS://e.com/{}").is_ok());
        // Empty name or template.
        assert!(custom_engine_value("", "https://e.com/{}").is_err());
        assert!(custom_engine_value("Mine", "").is_err());
        assert!(custom_engine_value("Mine", "   ").is_err());
        // No placeholder, or two.
        assert!(custom_engine_value("Mine", "https://e.com/s").is_err());
        assert!(custom_engine_value("Mine", "https://e.com/{}/{}").is_err());
        // Not http(s).
        assert!(custom_engine_value("Mine", "ftp://e.com/{}").is_err());
        assert!(custom_engine_value("Mine", "javascript:alert({})").is_err());
        assert!(custom_engine_value("Mine", "e.com/{}").is_err());
        // The name cannot break the stored value.
        assert!(custom_engine_value("a|b", "https://e.com/{}").is_err());
        assert!(custom_engine_value("a\nb", "https://e.com/{}").is_err());
        assert!(custom_engine_value("Mine", "https://e.com/a b/{}").is_err());
    }

    #[test]
    fn a_stored_engine_value_is_built_in_or_custom() {
        assert_eq!(
            parse_engine_value("google"),
            EngineValue::BuiltIn("google".to_owned())
        );
        assert_eq!(
            parse_engine_value("custom:Mine|https://e.com/?q={}&x=a|b"),
            EngineValue::Custom {
                name: "Mine".to_owned(),
                template: "https://e.com/?q={}&x=a|b".to_owned()
            }
        );
        assert_eq!(
            parse_engine_value("custom:broken"),
            EngineValue::BuiltIn("custom:broken".to_owned())
        );
    }

    #[test]
    fn site_rules_parse_skip_bad_entries_and_sort() {
        let rules = parse_sites("B.com.=off; a.com=strict;bad;x=;=off;y.test=wat;c.com=balanced");
        assert_eq!(
            rules,
            vec![
                rule("a.com", "strict"),
                rule("b.com", "off"),
                rule("c.com", "balanced")
            ]
        );
        assert_eq!(parse_sites(""), Vec::new());
    }

    #[test]
    fn a_site_added_twice_is_replaced_and_a_removed_one_is_gone() {
        let rules = parse_sites("a.com=strict;b.com=off");
        let rules = add_site(&rules, " A.com. ", "off").unwrap();
        assert_eq!(rules, vec![rule("a.com", "off"), rule("b.com", "off")]);
        let rules = add_site(&rules, "c.com", "balanced").unwrap();
        assert_eq!(rules.len(), 3);
        let rules = remove_site(&rules, "b.com");
        assert_eq!(rules, vec![rule("a.com", "off"), rule("c.com", "balanced")]);
        assert_eq!(remove_site(&rules, "nope.com"), rules);
    }

    #[test]
    fn bad_sites_and_modes_are_refused() {
        let none: Vec<SiteRule> = Vec::new();
        assert!(add_site(&none, "", "off").is_err());
        assert!(add_site(&none, "  ", "off").is_err());
        assert!(add_site(&none, "a b.com", "off").is_err());
        assert!(add_site(&none, "a=b", "off").is_err());
        assert!(add_site(&none, "a;b", "off").is_err());
        assert!(add_site(&none, "a.com", "maybe").is_err());
    }

    #[test]
    fn sites_round_trip_through_the_stored_value() {
        let value = "a.com=strict;b.com=off";
        assert_eq!(serialise_sites(&parse_sites(value)), value);
        assert_eq!(serialise_sites(&[]), "");
        let unsorted = vec![rule("z.com", "off"), rule("a.com", "strict")];
        assert_eq!(serialise_sites(&unsorted), "a.com=strict;z.com=off");
        let added = add_site(&parse_sites(value), "c.com", "balanced").unwrap();
        assert_eq!(
            serialise_sites(&added),
            "a.com=strict;b.com=off;c.com=balanced"
        );
    }

    #[test]
    fn permissions_group_by_origin_in_a_fixed_kind_order() {
        let list = vec![
            SitePermission {
                origin: "https://b.com".into(),
                kind: PermissionKind::Notifications,
                allow: false,
            },
            SitePermission {
                origin: "https://a.com".into(),
                kind: PermissionKind::Location,
                allow: true,
            },
            SitePermission {
                origin: "https://b.com".into(),
                kind: PermissionKind::Camera,
                allow: true,
            },
            SitePermission {
                origin: "https://a.com".into(),
                kind: PermissionKind::Camera,
                allow: false,
            },
        ];
        let groups = group_permissions(&list);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].origin, "https://a.com");
        assert_eq!(
            groups[0]
                .lines
                .iter()
                .map(|l| (l.label, l.allowed))
                .collect::<Vec<_>>(),
            [("Camera", false), ("Location", true)]
        );
        assert_eq!(groups[1].origin, "https://b.com");
        assert_eq!(groups[1].lines[0].kind, PermissionKind::Camera);
        assert_eq!(groups[1].lines[1].kind, PermissionKind::Notifications);
        assert!(group_permissions(&[]).is_empty());
    }

    #[test]
    fn login_rows_show_origin_and_user_name_only() {
        let lines = login_lines(&[
            LoginSummary {
                id: 2,
                origin: "https://b.com".into(),
                username: String::new(),
            },
            LoginSummary {
                id: 1,
                origin: "https://a.com".into(),
                username: "ann".into(),
            },
        ]);
        assert_eq!(lines[0].origin, "https://a.com");
        assert_eq!(lines[0].username, "ann");
        assert_eq!(lines[1].username, crate::panels::NO_USERNAME_LABEL);
    }

    #[test]
    fn resource_values_round_trip_through_the_custom_fields() {
        assert_eq!(
            parse_resource_value("aggressive"),
            ("aggressive", CustomResource::default())
        );
        let (id, fields) = parse_resource_value("custom:1024:30:none:5");
        assert_eq!(id, "custom");
        assert_eq!(fields.budget_mb, "1024");
        assert_eq!(fields.discard_s, "");
        assert_eq!(
            custom_resource_value(&fields),
            Ok("custom:1024:30:none:5".to_owned())
        );
        let none = CustomResource {
            budget_mb: String::new(),
            freeze_s: "10".into(),
            discard_s: String::new(),
            grace_s: "0".into(),
        };
        assert_eq!(
            custom_resource_value(&none),
            Ok("custom:none:10:none:0".to_owned())
        );
        let bad = CustomResource {
            freeze_s: "ten".into(),
            ..none.clone()
        };
        assert!(custom_resource_value(&bad).is_err());
        let negative = CustomResource {
            budget_mb: "-5".into(),
            ..none
        };
        assert!(custom_resource_value(&negative).is_err());
        assert_eq!(parse_resource_value("junk").0, "balanced");
    }

    #[test]
    fn the_default_browser_status_follows_the_bundle_and_the_current_default() {
        let own = Some("/Applications/Tower Browser.app");
        assert_eq!(
            default_browser_status(own, Some("/Applications/Tower Browser.app/")),
            DefaultBrowser::Default
        );
        assert_eq!(
            default_browser_status(own, Some("/Applications/Safari.app")),
            DefaultBrowser::NotDefault
        );
        assert_eq!(
            default_browser_status(own, None),
            DefaultBrowser::NotDefault
        );
        assert_eq!(
            default_browser_status(None, Some("/Applications/Safari.app")),
            DefaultBrowser::Unbundled
        );
    }

    #[test]
    fn the_default_browser_texts_and_button() {
        assert_eq!(
            DefaultBrowser::Default.text(),
            "Tower Browser is your default browser"
        );
        assert_eq!(
            DefaultBrowser::NotDefault.text(),
            "Tower Browser is not your default browser"
        );
        assert_eq!(
            DefaultBrowser::Unbundled.note(),
            "Available in the installed app"
        );
        assert_eq!(DefaultBrowser::NotDefault.note(), "");
        assert!(DefaultBrowser::NotDefault.can_set());
        assert!(!DefaultBrowser::Default.can_set());
        assert!(!DefaultBrowser::Unbundled.can_set());
        assert_eq!(
            DefaultBrowser::button_label(),
            "Make Tower Browser the default browser"
        );
        assert_eq!(default_browser_result(&Ok(())), "");
        assert!(default_browser_result(&Err("no".into())).contains("no"));
    }
}
