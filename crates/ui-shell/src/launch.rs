//! Command-line options and profile choice, the same way `tower-cli` does it:
//! the registry's default profile unless `--profile-name` or `--private`.

use std::path::PathBuf;

use core_profiles::{PrivateProfile, ProfileId, ProfileRegistry};

pub const USAGE: &str = "usage: ui-shell [--smoke] [--wake-tabs] [--mock-keychain] [--show-close-button] [--suggest-text <text>] [--find-text <text>] [--zoom-percent <n>] [--settings-section <n>] [--settings-search <text>] [--pin-tab <n>] [--second-window <url>] [--private-window <url>] [--profile-name <name> | --private] [--profiles-root <dir>]";

/// Which profile to open.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Selection {
    /// Default profile of the registry.
    #[default]
    Default,
    /// Registry profile by name (or id).
    Named(String),
    /// Throw-away profile.
    Private,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Options {
    pub smoke: bool,
    /// Test option: after start, activate every restored tab once (a given twice is the same).
    pub wake_tabs: bool,
    /// TEST option: the engine uses Chromium's mock keychain (`--use-mock-keychain`), so the run
    /// never touches the real macOS keychain and never asks for its password. Cookies and
    /// passwords of that run are then NOT protected by the real keychain. Never on by default.
    pub mock_keychain: bool,
    /// TEST option: the island's close button (✕) stays visible from the start, so a screenshot
    /// shows it without a mouse. Normally it appears only while the pointer is over the title.
    pub show_close_button: bool,
    /// TEST option: about 5 s after start the address field opens as if this text had been
    /// typed in it, so a screenshot shows the suggestion panel without keyboard input. Never
    /// on by default.
    pub suggest_text: Option<String>,
    /// TEST option: once the active tab has loaded, the find bar opens on it with this text, so
    /// a screenshot shows the highlights and the count without keyboard input. Never on by default.
    pub find_text: Option<String>,
    /// TEST option: once the active tab has loaded, its site is zoomed to this percent (one of
    /// the zoom steps, 25 to 500). Never on by default.
    pub zoom_percent: Option<u16>,
    /// TEST option: about 3 s after start the settings panel opens in the first window on this
    /// section (its index in `settings_logic::SECTIONS`, 0 to 8), so a screenshot shows it without
    /// a keyboard. Never on by default.
    pub settings_section: Option<u8>,
    /// TEST option: about 3 s after start the settings panel opens and, shortly after, this text is
    /// typed into its search field, so a screenshot shows the results. Never on by default.
    pub settings_search: Option<String>,
    /// TEST option (may be given several times): about 2 s after start the n-th tab of the strip
    /// (1 is the first) is pinned, so a screenshot shows the pinned pill without a mouse. Never
    /// on by default.
    pub pin_tabs: Vec<usize>,
    /// TEST option: about 3 s after start a second (normal) window opens and shows this address,
    /// so a screenshot shows two windows without a keyboard. Never on by default.
    pub second_window: Option<String>,
    /// TEST option: about 3 s after start a private window opens and shows this address. Never on
    /// by default.
    pub private_window: Option<String>,
    pub selection: Selection,
    /// Registry folder; default is the platform folder.
    pub root: Option<PathBuf>,
}

impl Options {
    /// Parse arguments (without the program name).
    ///
    /// # Errors
    /// A message for unknown, repeated or incomplete options.
    pub fn parse(args: &[String]) -> Result<Self, String> {
        let mut options = Self::default();
        let mut chosen = false;
        let mut rest = args.iter();
        while let Some(arg) = rest.next() {
            match arg.as_str() {
                "--smoke" => options.smoke = true,
                "--wake-tabs" => options.wake_tabs = true,
                "--mock-keychain" => options.mock_keychain = true,
                "--show-close-button" => options.show_close_button = true,
                "--suggest-text" => {
                    if options.suggest_text.is_some() {
                        return Err("--suggest-text given twice".to_owned());
                    }
                    let text = rest.next().ok_or("--suggest-text needs a text")?;
                    if text.trim().is_empty() {
                        return Err("--suggest-text needs a text".to_owned());
                    }
                    options.suggest_text = Some(text.clone());
                }
                "--find-text" => {
                    if options.find_text.is_some() {
                        return Err("--find-text given twice".to_owned());
                    }
                    let text = rest.next().ok_or("--find-text needs a text")?;
                    if text.trim().is_empty() {
                        return Err("--find-text needs a text".to_owned());
                    }
                    options.find_text = Some(text.clone());
                }
                "--zoom-percent" => {
                    if options.zoom_percent.is_some() {
                        return Err("--zoom-percent given twice".to_owned());
                    }
                    let value = rest.next().ok_or("--zoom-percent needs a number")?;
                    let percent: u16 = value
                        .parse()
                        .map_err(|_| format!("--zoom-percent needs a number, not {value:?}"))?;
                    if !app_core::ZOOM_STEPS.contains(&percent) {
                        return Err(format!(
                            "--zoom-percent must be one of {:?}",
                            app_core::ZOOM_STEPS
                        ));
                    }
                    options.zoom_percent = Some(percent);
                }
                "--settings-section" => {
                    if options.settings_section.is_some() {
                        return Err("--settings-section given twice".to_owned());
                    }
                    let value = rest.next().ok_or("--settings-section needs a number")?;
                    let n: u8 = value
                        .parse()
                        .map_err(|_| format!("--settings-section needs a number, not {value:?}"))?;
                    if n > 8 {
                        return Err("--settings-section must be 0 to 8".to_owned());
                    }
                    options.settings_section = Some(n);
                }
                "--settings-search" => {
                    if options.settings_search.is_some() {
                        return Err("--settings-search given twice".to_owned());
                    }
                    let text = rest.next().ok_or("--settings-search needs a text")?;
                    if text.trim().is_empty() {
                        return Err("--settings-search needs a text".to_owned());
                    }
                    options.settings_search = Some(text.clone());
                }
                "--pin-tab" => {
                    let value = rest.next().ok_or("--pin-tab needs a number")?;
                    let n: usize = value
                        .parse()
                        .map_err(|_| format!("--pin-tab needs a number, not {value:?}"))?;
                    if n == 0 {
                        return Err("--pin-tab counts from 1".to_owned());
                    }
                    if options.pin_tabs.contains(&n) {
                        return Err(format!("--pin-tab {n} given twice"));
                    }
                    options.pin_tabs.push(n);
                }
                "--second-window" | "--private-window" => {
                    let slot = if arg == "--second-window" {
                        &mut options.second_window
                    } else {
                        &mut options.private_window
                    };
                    if slot.is_some() {
                        return Err(format!("{arg} given twice"));
                    }
                    let url = rest.next().ok_or(format!("{arg} needs an address"))?;
                    if url.trim().is_empty() {
                        return Err(format!("{arg} needs an address"));
                    }
                    *slot = Some(url.clone());
                }
                "--private" | "--profile-name" => {
                    if chosen {
                        return Err("use only one of --profile-name and --private".to_owned());
                    }
                    chosen = true;
                    options.selection = if arg == "--private" {
                        Selection::Private
                    } else {
                        let name = rest.next().ok_or("--profile-name needs a name")?;
                        Selection::Named(name.clone())
                    };
                }
                "--profiles-root" => {
                    if options.root.is_some() {
                        return Err("--profiles-root given twice".to_owned());
                    }
                    let dir = rest.next().ok_or("--profiles-root needs a folder")?;
                    options.root = Some(PathBuf::from(dir));
                }
                other => return Err(format!("unknown option {other:?}")),
            }
        }
        Ok(options)
    }

    fn registry_root(&self) -> Result<PathBuf, String> {
        self.root
            .clone()
            .or_else(core_profiles::default_root)
            .ok_or_else(|| "no profiles folder: pass --profiles-root <dir>".to_owned())
    }

    /// The data directory of this run; the guard keeps a private profile
    /// alive until it is dropped.
    ///
    /// # Errors
    /// A message when the registry or profile cannot be opened.
    pub fn data_dir(&self) -> Result<(PathBuf, Option<PrivateProfile>), String> {
        match &self.selection {
            Selection::Private => {
                core_profiles::cleanup_stale_private_dirs();
                let private = PrivateProfile::new().map_err(|e| e.to_string())?;
                Ok((private.path().to_path_buf(), Some(private)))
            }
            Selection::Named(text) => {
                let registry =
                    ProfileRegistry::open(self.registry_root()?).map_err(|e| e.to_string())?;
                let found = registry
                    .find_by_name(text)
                    .or_else(|| {
                        let id = ProfileId::parse(text)?;
                        registry.list().into_iter().find(|p| p.id == id)
                    })
                    .ok_or_else(|| format!("no profile named {text:?}"))?;
                Ok((registry.path(&found.id), None))
            }
            Selection::Default => {
                let mut registry =
                    ProfileRegistry::open(self.registry_root()?).map_err(|e| e.to_string())?;
                let p = registry
                    .ensure_default(now_ms())
                    .map_err(|e| e.to_string())?;
                Ok((registry.path(&p.id), None))
            }
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Options, String> {
        Options::parse(&args.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>())
    }

    #[test]
    fn defaults_and_flags() {
        assert_eq!(parse(&[]).unwrap(), Options::default());
        let o = parse(&["--smoke", "--profile-name", "work", "--profiles-root", "/x"]).unwrap();
        assert!(o.smoke);
        assert_eq!(o.selection, Selection::Named("work".into()));
        assert_eq!(o.root, Some(PathBuf::from("/x")));
        assert_eq!(parse(&["--private"]).unwrap().selection, Selection::Private);
    }

    #[test]
    fn wake_tabs_flag_is_off_by_default_and_idempotent() {
        assert!(!parse(&[]).unwrap().wake_tabs);
        assert!(parse(&["--wake-tabs"]).unwrap().wake_tabs);
        let o = parse(&["--wake-tabs", "--smoke", "--wake-tabs"]).unwrap();
        assert!(o.wake_tabs && o.smoke);
        assert!(USAGE.contains("--wake-tabs"));
    }

    #[test]
    fn mock_keychain_is_a_test_option_off_by_default() {
        assert!(!parse(&[]).unwrap().mock_keychain);
        let o = parse(&["--mock-keychain", "--wake-tabs", "--mock-keychain"]).unwrap();
        assert!(o.mock_keychain && o.wake_tabs);
        assert!(USAGE.contains("--mock-keychain"));
    }

    #[test]
    fn show_close_button_is_a_test_option_off_by_default() {
        assert!(!parse(&[]).unwrap().show_close_button);
        let o = parse(&["--show-close-button", "--wake-tabs", "--show-close-button"]).unwrap();
        assert!(o.show_close_button && o.wake_tabs);
        assert!(USAGE.contains("--show-close-button"));
    }

    #[test]
    fn suggest_text_is_a_test_option_off_by_default() {
        assert_eq!(parse(&[]).unwrap().suggest_text, None);
        let o = parse(&["--suggest-text", "wiki pedia", "--wake-tabs"]).unwrap();
        assert_eq!(o.suggest_text.as_deref(), Some("wiki pedia"));
        assert!(o.wake_tabs);
        assert!(USAGE.contains("--suggest-text"));
        assert!(parse(&["--suggest-text"]).is_err());
        assert!(parse(&["--suggest-text", "  "]).is_err());
        assert!(parse(&["--suggest-text", "a", "--suggest-text", "b"]).is_err());
    }

    #[test]
    fn find_text_is_a_test_option_off_by_default() {
        assert_eq!(parse(&[]).unwrap().find_text, None);
        let o = parse(&["--find-text", "wiki", "--wake-tabs"]).unwrap();
        assert_eq!(o.find_text.as_deref(), Some("wiki"));
        assert!(o.wake_tabs);
        assert!(USAGE.contains("--find-text"));
        assert!(parse(&["--find-text"]).is_err());
        assert!(parse(&["--find-text", " "]).is_err());
        assert!(parse(&["--find-text", "a", "--find-text", "b"]).is_err());
    }

    #[test]
    fn settings_section_is_a_test_option_off_by_default() {
        assert_eq!(parse(&[]).unwrap().settings_section, None);
        let o = parse(&["--settings-section", "6", "--wake-tabs"]).unwrap();
        assert_eq!(o.settings_section, Some(6));
        assert!(o.wake_tabs);
        assert!(USAGE.contains("--settings-section"));
        assert!(parse(&["--settings-section"]).is_err());
        assert!(parse(&["--settings-section", "9"]).is_err());
        assert!(parse(&["--settings-section", "x"]).is_err());
        assert!(parse(&["--settings-section", "1", "--settings-section", "2"]).is_err());
    }

    #[test]
    fn settings_search_is_a_test_option_off_by_default() {
        assert_eq!(parse(&[]).unwrap().settings_search, None);
        let o = parse(&["--settings-search", "theme"]).unwrap();
        assert_eq!(o.settings_search.as_deref(), Some("theme"));
        assert!(USAGE.contains("--settings-search"));
        assert!(parse(&["--settings-search"]).is_err());
        assert!(parse(&["--settings-search", " "]).is_err());
        assert!(parse(&["--settings-search", "a", "--settings-search", "b"]).is_err());
    }

    #[test]
    fn zoom_percent_is_a_test_option_off_by_default() {
        assert_eq!(parse(&[]).unwrap().zoom_percent, None);
        let o = parse(&["--zoom-percent", "150", "--find-text", "x"]).unwrap();
        assert_eq!(o.zoom_percent, Some(150));
        assert!(USAGE.contains("--zoom-percent"));
        assert!(parse(&["--zoom-percent"]).is_err());
        assert!(parse(&["--zoom-percent", "abc"]).is_err());
        assert!(parse(&["--zoom-percent", "133"]).is_err());
        assert!(parse(&["--zoom-percent", "100", "--zoom-percent", "110"]).is_err());
    }

    #[test]
    fn pin_tab_is_a_test_option_off_by_default() {
        assert!(parse(&[]).unwrap().pin_tabs.is_empty());
        assert_eq!(parse(&["--pin-tab", "2"]).unwrap().pin_tabs, [2]);
        assert_eq!(
            parse(&["--pin-tab", "1", "--pin-tab", "3"])
                .unwrap()
                .pin_tabs,
            [1, 3]
        );
        assert!(USAGE.contains("--pin-tab"));
        assert!(parse(&["--pin-tab"]).is_err());
        assert!(parse(&["--pin-tab", "0"]).is_err());
        assert!(parse(&["--pin-tab", "x"]).is_err());
        assert!(parse(&["--pin-tab", "2", "--pin-tab", "2"]).is_err());
    }

    #[test]
    fn second_and_private_window_are_test_options_off_by_default() {
        let o = parse(&[]).unwrap();
        assert!(o.second_window.is_none() && o.private_window.is_none());
        let o = parse(&[
            "--second-window",
            "https://a.example/",
            "--private-window",
            "https://b.example/",
        ])
        .unwrap();
        assert_eq!(o.second_window.as_deref(), Some("https://a.example/"));
        assert_eq!(o.private_window.as_deref(), Some("https://b.example/"));
        assert!(USAGE.contains("--second-window") && USAGE.contains("--private-window"));
        assert!(parse(&["--second-window"]).is_err());
        assert!(parse(&["--private-window", " "]).is_err());
        assert!(parse(&["--second-window", "a", "--second-window", "b"]).is_err());
        // `--private` (a profile choice) and `--private-window` are different options.
        assert_eq!(
            parse(&["--private-window", "x"]).unwrap().selection,
            Selection::Default
        );
    }

    #[test]
    fn bad_input_is_rejected() {
        assert!(parse(&["--private", "--profile-name", "a"]).is_err());
        assert!(parse(&["--profile-name"]).is_err());
        assert!(parse(&["--profiles-root", "a", "--profiles-root", "b"]).is_err());
        assert!(parse(&["--nope"]).is_err());
    }

    #[test]
    fn default_profile_is_stable_and_named_finds_it() {
        let root = std::env::temp_dir().join(format!("tower-ui-launch-{}", std::process::id()));
        let opts = Options {
            root: Some(root.clone()),
            ..Options::default()
        };
        let (first, _) = opts.data_dir().unwrap();
        let (second, _) = opts.data_dir().unwrap();
        assert_eq!(first, second);
        let missing = Options {
            selection: Selection::Named("nope".into()),
            root: Some(root.clone()),
            ..Options::default()
        };
        assert!(missing.data_dir().is_err());
        let _ = std::fs::remove_dir_all(root);
    }
}
