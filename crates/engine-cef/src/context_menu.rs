//! What the right-click menu of a page shows, decided without any CEF type.
//!
//! [`build`] turns what was clicked ([`MenuContext`]) into a list of
//! [`Entry`]s, Chrome-like: link items, image items, edit items, search for
//! the selected text, or back / forward / reload and print when nothing special was
//! clicked. The CEF handler (`context_menu_handler`) maps the entries to the
//! menu model and runs [`Action`]s when one is chosen.

/// Longest part of the selected text shown in the "Search" label.
const LABEL_TEXT_MAX: usize = 32;
/// Longest text sent to the search engine.
const SEARCH_TEXT_MAX: usize = 1000;

/// Which edit commands the clicked field allows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct EditState {
    pub undo: bool,
    pub redo: bool,
    pub cut: bool,
    pub copy: bool,
    pub paste: bool,
    pub select_all: bool,
}

/// Everything the menu depends on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MenuContext {
    /// Address of the clicked link.
    pub link: Option<String>,
    /// Address of the clicked image.
    pub image: Option<String>,
    /// Selected text (any whitespace).
    pub selection: String,
    /// A text field was clicked.
    pub editable: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub edit: EditState,
    /// Display name of the app's search engine.
    pub search_engine: String,
    /// Where the menu was opened (view coordinates). `Some` adds "Inspect" as
    /// the last entry; `None` (a protected view) leaves it out.
    pub inspect_at: Option<(i32, i32)>,
}

/// What a custom item does when chosen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Back,
    Forward,
    Reload,
    /// Print the page (the system print dialog).
    Print,
    /// Open the developer tools on the element at this view point.
    Inspect {
        x: i32,
        y: i32,
    },
    /// Open the address in a new tab (through `NewViewRequested`).
    OpenInNewTab(String),
    /// Open the address in a new protected window (through
    /// `ProtectedViewRequested`). Only `http` and `https` links get it.
    OpenInProtectedWindow(String),
    /// Put the text on the pasteboard.
    CopyText(String),
    /// Download the image into the downloads folder.
    SaveImage(String),
    /// Open a new tab searching for the text with the app's search engine.
    Search(String),
}

/// A command CEF already implements (edit commands).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Builtin {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
}

/// One row of the menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Entry {
    Separator,
    Builtin {
        kind: Builtin,
        label: &'static str,
        enabled: bool,
    },
    Custom {
        label: String,
        enabled: bool,
        action: Action,
    },
}

fn custom(label: &str, action: Action) -> Entry {
    Entry::Custom {
        label: label.to_owned(),
        enabled: true,
        action,
    }
}

fn builtin(kind: Builtin, label: &'static str, enabled: bool) -> Entry {
    Entry::Builtin {
        kind,
        label,
        enabled,
    }
}

/// Whether a link or image address can be opened as a tab. `javascript:` and
/// `data:` addresses cannot.
fn openable(address: &str) -> bool {
    let lower = address.trim_start().to_ascii_lowercase();
    ["http:", "https:", "file:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme))
}

/// A `mailto:` link's address without the scheme and any `?subject=...`.
fn mail_address(link: &str) -> Option<&str> {
    let link = link.trim_start();
    if !link.get(..7)?.eq_ignore_ascii_case("mailto:") {
        return None;
    }
    let rest = &link[7..];
    Some(rest.split('?').next().unwrap_or(rest))
}

/// The selected text as one line: whitespace runs become single spaces and the
/// ends are trimmed. Empty when nothing but whitespace was selected.
pub(crate) fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The "Search {engine} for "{text}"" label; the text is cut to 32 characters
/// with an ellipsis.
pub(crate) fn search_label(engine: &str, selection: &str) -> String {
    let text = one_line(selection);
    let shown = if text.chars().count() > LABEL_TEXT_MAX {
        let cut: String = text.chars().take(LABEL_TEXT_MAX).collect();
        format!("{}…", cut.trim_end())
    } else {
        text
    };
    format!("Search {engine} for \u{201c}{shown}\u{201d}")
}

/// Whether the address is a web page (`http` or `https`): the only kind a
/// protected window opens.
fn is_web(address: &str) -> bool {
    let lower = address.trim_start().to_ascii_lowercase();
    lower.starts_with("http:") || lower.starts_with("https:")
}

fn link_group(link: &str) -> Vec<Entry> {
    let mut group = Vec::new();
    if let Some(mail) = mail_address(link) {
        if !mail.is_empty() {
            group.push(custom(
                "Copy email address",
                Action::CopyText(mail.to_owned()),
            ));
        }
        return group;
    }
    if link
        .trim_start()
        .to_ascii_lowercase()
        .starts_with("javascript:")
    {
        return group;
    }
    if openable(link) {
        group.push(custom(
            "Open link in new tab",
            Action::OpenInNewTab(link.to_owned()),
        ));
    }
    if is_web(link) {
        group.push(custom(
            "Open link in protected window",
            Action::OpenInProtectedWindow(link.to_owned()),
        ));
    }
    group.push(custom(
        "Copy link address",
        Action::CopyText(link.to_owned()),
    ));
    group
}

fn image_group(image: &str) -> Vec<Entry> {
    let mut group = Vec::new();
    if openable(image) {
        group.push(custom(
            "Open image in new tab",
            Action::OpenInNewTab(image.to_owned()),
        ));
        group.push(custom(
            "Save image as…",
            Action::SaveImage(image.to_owned()),
        ));
    }
    if !image.starts_with("data:") || image.len() < 2048 {
        group.push(custom(
            "Copy image address",
            Action::CopyText(image.to_owned()),
        ));
    }
    group
}

/// The items of the menu, separators between groups, none at the ends.
pub(crate) fn build(ctx: &MenuContext) -> Vec<Entry> {
    let mut groups: Vec<Vec<Entry>> = Vec::new();
    if let Some(link) = ctx.link.as_deref().filter(|l| !l.trim().is_empty()) {
        groups.push(link_group(link));
    }
    if let Some(image) = ctx.image.as_deref().filter(|i| !i.trim().is_empty()) {
        groups.push(image_group(image));
    }
    let search_text = one_line(&ctx.selection);
    if ctx.editable {
        let e = ctx.edit;
        groups.push(vec![
            builtin(Builtin::Undo, "Undo", e.undo),
            builtin(Builtin::Redo, "Redo", e.redo),
        ]);
        groups.push(vec![
            builtin(Builtin::Cut, "Cut", e.cut),
            builtin(Builtin::Copy, "Copy", e.copy),
            builtin(Builtin::Paste, "Paste", e.paste),
            builtin(Builtin::SelectAll, "Select all", e.select_all),
        ]);
    } else if !search_text.is_empty() {
        groups.push(vec![builtin(Builtin::Copy, "Copy", true)]);
    }
    if !search_text.is_empty() {
        let text: String = search_text.chars().take(SEARCH_TEXT_MAX).collect();
        groups.push(vec![Entry::Custom {
            label: search_label(&ctx.search_engine, &search_text),
            enabled: true,
            action: Action::Search(text),
        }]);
    }
    groups.retain(|g| !g.is_empty());
    if groups.is_empty() {
        groups.push(vec![
            Entry::Custom {
                label: "Back".to_owned(),
                enabled: ctx.can_go_back,
                action: Action::Back,
            },
            Entry::Custom {
                label: "Forward".to_owned(),
                enabled: ctx.can_go_forward,
                action: Action::Forward,
            },
            custom("Reload", Action::Reload),
        ]);
        groups.push(vec![custom("Print…", Action::Print)]);
    }
    let mut out = Vec::new();
    for group in groups {
        if !out.is_empty() {
            out.push(Entry::Separator);
        }
        out.extend(group);
    }
    if let Some((x, y)) = ctx.inspect_at {
        out.push(Entry::Separator);
        out.push(custom("Inspect", Action::Inspect { x, y }));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> MenuContext {
        MenuContext {
            search_engine: "DuckDuckGo".to_owned(),
            ..MenuContext::default()
        }
    }

    fn labels(entries: &[Entry]) -> Vec<String> {
        entries
            .iter()
            .map(|e| match e {
                Entry::Separator => "-".to_owned(),
                Entry::Builtin { label, .. } => (*label).to_owned(),
                Entry::Custom { label, .. } => label.clone(),
            })
            .collect()
    }

    #[test]
    fn plain_page_has_back_forward_reload_with_states() {
        let entries = build(&MenuContext {
            can_go_back: true,
            ..ctx()
        });
        assert_eq!(
            labels(&entries),
            ["Back", "Forward", "Reload", "-", "Print…"]
        );
        let enabled: Vec<bool> = entries
            .iter()
            .map(|e| matches!(e, Entry::Custom { enabled: true, .. }))
            .collect();
        assert_eq!(enabled, [true, false, true, false, true]);
    }

    #[test]
    fn link_gets_open_and_copy() {
        let entries = build(&MenuContext {
            link: Some("https://example.com/a".to_owned()),
            ..ctx()
        });
        assert_eq!(
            labels(&entries),
            [
                "Open link in new tab",
                "Open link in protected window",
                "Copy link address"
            ]
        );
        assert_eq!(
            entries[0],
            custom(
                "Open link in new tab",
                Action::OpenInNewTab("https://example.com/a".to_owned())
            )
        );
        assert_eq!(
            entries[1],
            custom(
                "Open link in protected window",
                Action::OpenInProtectedWindow("https://example.com/a".to_owned())
            )
        );
    }

    #[test]
    fn protected_window_item_is_only_for_http_and_https_links() {
        for (link, expected) in [
            ("http://example.com/", true),
            ("HTTPS://example.com/", true),
            ("file:///Users/me/a.html", false),
            ("ftp://example.com/", false),
            ("data:text/html,hi", false),
            ("mailto:a@example.com", false),
            ("javascript:void(0)", false),
        ] {
            let entries = build(&MenuContext {
                link: Some(link.to_owned()),
                ..ctx()
            });
            assert_eq!(
                labels(&entries).contains(&"Open link in protected window".to_owned()),
                expected,
                "{link}"
            );
        }
    }

    #[test]
    fn javascript_link_has_no_items_and_falls_back_to_the_page_menu() {
        let entries = build(&MenuContext {
            link: Some("javascript:void(0)".to_owned()),
            ..ctx()
        });
        assert_eq!(
            labels(&entries),
            ["Back", "Forward", "Reload", "-", "Print…"]
        );
    }

    #[test]
    fn mailto_link_copies_only_the_address() {
        let entries = build(&MenuContext {
            link: Some("mailto:a@b.c?subject=hi".to_owned()),
            ..ctx()
        });
        assert_eq!(labels(&entries), ["Copy email address"]);
        assert_eq!(
            entries[0],
            custom("Copy email address", Action::CopyText("a@b.c".to_owned()))
        );
    }

    #[test]
    fn image_gets_open_save_copy() {
        let entries = build(&MenuContext {
            image: Some("https://example.com/p.png".to_owned()),
            ..ctx()
        });
        assert_eq!(
            labels(&entries),
            [
                "Open image in new tab",
                "Save image as…",
                "Copy image address"
            ]
        );
        assert!(matches!(
            &entries[1],
            Entry::Custom { action: Action::SaveImage(u), .. } if u == "https://example.com/p.png"
        ));
    }

    #[test]
    fn data_image_cannot_be_opened_or_saved() {
        let entries = build(&MenuContext {
            image: Some("data:image/png;base64,AAAA".to_owned()),
            ..ctx()
        });
        assert_eq!(labels(&entries), ["Copy image address"]);
    }

    #[test]
    fn linked_image_has_both_groups_in_order() {
        let entries = build(&MenuContext {
            link: Some("https://example.com/".to_owned()),
            image: Some("https://example.com/p.png".to_owned()),
            ..ctx()
        });
        assert_eq!(
            labels(&entries),
            [
                "Open link in new tab",
                "Open link in protected window",
                "Copy link address",
                "-",
                "Open image in new tab",
                "Save image as…",
                "Copy image address"
            ]
        );
    }

    #[test]
    fn selection_gets_copy_and_search_with_engine_name() {
        let entries = build(&MenuContext {
            selection: "  rust \n lang ".to_owned(),
            ..ctx()
        });
        assert_eq!(
            labels(&entries),
            [
                "Copy",
                "-",
                "Search DuckDuckGo for \u{201c}rust lang\u{201d}"
            ]
        );
        assert!(matches!(
            &entries[2],
            Entry::Custom { action: Action::Search(t), .. } if t == "rust lang"
        ));
    }

    #[test]
    fn whitespace_selection_counts_as_none() {
        let entries = build(&MenuContext {
            selection: " \n\t ".to_owned(),
            ..ctx()
        });
        assert_eq!(
            labels(&entries),
            ["Back", "Forward", "Reload", "-", "Print…"]
        );
    }

    #[test]
    fn long_selection_is_cut_in_the_label_but_not_in_the_search() {
        let long = "x".repeat(50);
        let label = search_label("Bing", &long);
        assert_eq!(
            label,
            format!("Search Bing for \u{201c}{}…\u{201d}", "x".repeat(32))
        );
        let entries = build(&MenuContext {
            selection: long.clone(),
            search_engine: "Bing".to_owned(),
            ..ctx()
        });
        assert!(matches!(
            entries.last(),
            Some(Entry::Custom { action: Action::Search(t), .. }) if *t == long
        ));
    }

    #[test]
    fn label_cut_counts_characters_not_bytes() {
        let text = "ç".repeat(40);
        let label = search_label("Google", &text);
        assert!(label.contains(&format!("{}…", "ç".repeat(32))));
    }

    #[test]
    fn editable_field_keeps_edit_commands_with_their_states() {
        let entries = build(&MenuContext {
            editable: true,
            edit: EditState {
                paste: true,
                select_all: true,
                ..EditState::default()
            },
            ..ctx()
        });
        assert_eq!(
            labels(&entries),
            ["Undo", "Redo", "-", "Cut", "Copy", "Paste", "Select all"]
        );
        let paste = entries.iter().find(|e| {
            matches!(
                e,
                Entry::Builtin {
                    kind: Builtin::Paste,
                    enabled: true,
                    ..
                }
            )
        });
        assert!(paste.is_some());
        assert!(entries.iter().any(|e| matches!(
            e,
            Entry::Builtin {
                kind: Builtin::Cut,
                enabled: false,
                ..
            }
        )));
    }

    #[test]
    fn editable_field_with_selection_also_offers_search_but_one_copy() {
        let entries = build(&MenuContext {
            editable: true,
            selection: "word".to_owned(),
            edit: EditState {
                copy: true,
                ..EditState::default()
            },
            ..ctx()
        });
        let copies = entries
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    Entry::Builtin {
                        kind: Builtin::Copy,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(copies, 1);
        assert_eq!(
            labels(&entries).last().unwrap(),
            "Search DuckDuckGo for \u{201c}word\u{201d}"
        );
    }

    #[test]
    fn never_starts_or_ends_with_a_separator_or_doubles_one() {
        let all = [
            MenuContext::default(),
            MenuContext {
                link: Some("https://a.b/".to_owned()),
                image: Some("https://a.b/i.png".to_owned()),
                selection: "x".to_owned(),
                ..ctx()
            },
            MenuContext {
                editable: true,
                selection: "x".to_owned(),
                ..ctx()
            },
            MenuContext {
                link: Some("javascript:1".to_owned()),
                selection: "x".to_owned(),
                ..ctx()
            },
        ];
        for c in all {
            let entries = build(&c);
            assert!(!entries.is_empty());
            assert_ne!(entries.first(), Some(&Entry::Separator));
            assert_ne!(entries.last(), Some(&Entry::Separator));
            assert!(
                !entries
                    .windows(2)
                    .any(|w| w[0] == Entry::Separator && w[1] == Entry::Separator)
            );
        }
    }
}

#[cfg(test)]
mod inspect_tests {
    use super::*;

    fn with_inspect(ctx: MenuContext) -> Vec<Entry> {
        build(&MenuContext {
            inspect_at: Some((12, 34)),
            search_engine: "DuckDuckGo".to_owned(),
            ..ctx
        })
    }

    fn assert_ends_with_inspect(entries: &[Entry]) {
        let n = entries.len();
        assert_eq!(entries[n - 2], Entry::Separator);
        assert!(matches!(
            &entries[n - 1],
            Entry::Custom { label, enabled: true, action: Action::Inspect { x: 12, y: 34 } }
                if label == "Inspect"
        ));
    }

    #[test]
    fn every_kind_of_menu_ends_with_inspect() {
        let contexts = [
            MenuContext::default(),
            MenuContext {
                link: Some("https://a.example/".to_owned()),
                ..MenuContext::default()
            },
            MenuContext {
                image: Some("https://a.example/i.png".to_owned()),
                ..MenuContext::default()
            },
            MenuContext {
                selection: "some words".to_owned(),
                ..MenuContext::default()
            },
            MenuContext {
                editable: true,
                ..MenuContext::default()
            },
        ];
        for ctx in contexts {
            assert_ends_with_inspect(&with_inspect(ctx));
        }
    }

    #[test]
    fn inspect_only_appends() {
        let ctx = MenuContext {
            link: Some("https://a.example/".to_owned()),
            search_engine: "DuckDuckGo".to_owned(),
            ..MenuContext::default()
        };
        let plain = build(&ctx);
        let with = with_inspect(ctx);
        assert_eq!(&with[..plain.len()], &plain[..]);
        assert_eq!(with.len(), plain.len() + 2);
    }

    #[test]
    fn protected_view_gets_no_inspect() {
        let entries = build(&MenuContext {
            inspect_at: None,
            ..MenuContext::default()
        });
        assert!(!entries.iter().any(|e| matches!(
            e,
            Entry::Custom {
                action: Action::Inspect { .. },
                ..
            }
        )));
    }
}
