//! State of the find-in-page bar (Slint-free): the text, which tab it
//! searches, and the count line.
//!
//! The bar belongs to ONE tab (the one active when it was opened). Switching
//! tab or navigating the page closes it and ends that tab's search; the text
//! stays, so the next ⌘F offers it again (and searches for it at once).

use crate::view_model::{Command, TabId};

/// The bar of the active tab.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FindBar {
    /// The tab being searched while the bar is open.
    tab: Option<TabId>,
    text: String,
}

impl FindBar {
    /// Whether the bar shows.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.tab.is_some()
    }

    /// The searched tab while the bar is open.
    #[must_use]
    pub fn tab(&self) -> Option<TabId> {
        self.tab
    }

    /// The text in the field (kept after the bar closes).
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Opens the bar for `tab`. The last text is searched again at once.
    /// Opening an open bar for the same tab changes nothing (the shell
    /// selects the text); for another tab it moves there.
    pub fn open(&mut self, tab: TabId) -> Vec<Command> {
        let mut cmds = Vec::new();
        if self.tab.is_some_and(|open| open != tab) {
            cmds.extend(self.close());
        }
        if self.tab == Some(tab) {
            return cmds;
        }
        self.tab = Some(tab);
        if !self.text.is_empty() {
            cmds.push(find(tab, &self.text, true, false));
        }
        cmds
    }

    /// The user typed: a new search, or the end of it for an empty text.
    pub fn edit(&mut self, text: &str) -> Vec<Command> {
        text.clone_into(&mut self.text);
        let Some(tab) = self.tab else {
            return Vec::new();
        };
        if self.text.is_empty() {
            vec![Command::StopFinding(tab)]
        } else {
            vec![find(tab, &self.text, true, false)]
        }
    }

    /// Enter / ⌘G (`forward`) or Shift+Enter / ⇧⌘G: the next or previous match.
    #[must_use]
    pub fn step(&self, forward: bool) -> Vec<Command> {
        match self.tab {
            Some(tab) if !self.text.is_empty() => vec![find(tab, &self.text, forward, true)],
            _ => Vec::new(),
        }
    }

    /// Closes the bar and ends the search of its tab.
    pub fn close(&mut self) -> Vec<Command> {
        self.tab
            .take()
            .map(Command::StopFinding)
            .into_iter()
            .collect()
    }
}

fn find(tab: TabId, text: &str, forward: bool, find_next: bool) -> Command {
    Command::Find {
        tab,
        text: text.to_owned(),
        forward,
        find_next,
    }
}

/// The count line: "3 of 12", "No results", or nothing before the first answer
/// (and for an empty text). `result` is (matches, selected match).
#[must_use]
pub fn status_text(text: &str, result: Option<(u32, u32)>) -> String {
    match result {
        _ if text.is_empty() => String::new(),
        None => String::new(),
        Some((0, _)) => "No results".to_owned(),
        Some((count, active)) => format!("{} of {count}", active.max(1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_searches_and_an_empty_text_ends_the_search() {
        let mut bar = FindBar::default();
        assert!(bar.edit("a").is_empty(), "a closed bar sends nothing");
        let mut bar = FindBar::default();
        assert!(bar.open(7).is_empty());
        assert!(bar.is_open());
        assert_eq!(bar.edit("wiki"), vec![find(7, "wiki", true, false)]);
        assert_eq!(bar.edit("wikip"), vec![find(7, "wikip", true, false)]);
        assert_eq!(bar.edit(""), vec![Command::StopFinding(7)]);
        assert!(bar.step(true).is_empty(), "nothing to step through");
    }

    #[test]
    fn enter_steps_forward_and_shift_enter_back() {
        let mut bar = FindBar::default();
        bar.open(3);
        let _ = bar.edit("x");
        assert_eq!(bar.step(true), vec![find(3, "x", true, true)]);
        assert_eq!(bar.step(false), vec![find(3, "x", false, true)]);
    }

    #[test]
    fn closing_ends_the_search_once_and_keeps_the_text() {
        let mut bar = FindBar::default();
        bar.open(3);
        let _ = bar.edit("hello");
        assert_eq!(bar.close(), vec![Command::StopFinding(3)]);
        assert!(!bar.is_open());
        assert!(bar.close().is_empty());
        assert!(bar.step(true).is_empty());
        assert_eq!(bar.text(), "hello");
        // The next open searches the kept text again.
        assert_eq!(bar.open(3), vec![find(3, "hello", true, false)]);
    }

    #[test]
    fn opening_an_open_bar_does_nothing_and_another_tab_moves_it() {
        let mut bar = FindBar::default();
        bar.open(1);
        let _ = bar.edit("a");
        assert!(bar.open(1).is_empty());
        assert_eq!(
            bar.open(2),
            vec![Command::StopFinding(1), find(2, "a", true, false)]
        );
        assert_eq!(bar.tab(), Some(2));
    }

    #[test]
    fn count_line() {
        assert_eq!(status_text("wiki", Some((12, 3))), "3 of 12");
        assert_eq!(status_text("wiki", Some((4, 0))), "1 of 4");
        assert_eq!(status_text("wiki", Some((0, 0))), "No results");
        assert_eq!(status_text("wiki", None), "");
        assert_eq!(status_text("", Some((5, 1))), "");
    }
}
