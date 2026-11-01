//! Slint-free view-model of the browser chrome.
//!
//! Actions (user input) return the [`Command`]s the caller must send to the
//! application core. State changes come back as [`Update`]s; actions never
//! change the tab list themselves, so the core stays the source of truth.

/// Tab identifier; task 23 maps it to the core's `TabId`.
pub type TabId = u64;

/// One tab as shown in the strip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabView {
    pub id: TabId,
    pub title: String,
    pub url: String,
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
}

impl TabView {
    /// A blank, idle tab.
    pub fn blank(id: TabId) -> Self {
        Self {
            id,
            title: "New tab".into(),
            url: String::new(),
            loading: false,
            can_go_back: false,
            can_go_forward: false,
        }
    }
}

/// What the shell asks the application core to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    NewTab,
    CloseTab(TabId),
    ActivateTab(TabId),
    Navigate { tab: TabId, input: String },
    Back(TabId),
    Forward(TabId),
    Reload(TabId),
}

/// What the application core tells the shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    /// A tab appeared; `activate` makes it the active one.
    TabOpened {
        tab: TabView,
        activate: bool,
    },
    TabClosed(TabId),
    /// Title, url, loading flag or history flags changed.
    TabChanged(TabView),
    TabActivated(TabId),
}

#[derive(Debug, Default)]
pub struct ViewModel {
    tabs: Vec<TabView>,
    active: Option<TabId>,
    address: String,
    /// True while the user has typed in the address bar and not yet submitted
    /// or switched tab; updates then do not overwrite the text.
    address_edited: bool,
}

impl ViewModel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn tabs(&self) -> &[TabView] {
        &self.tabs
    }

    pub fn active_id(&self) -> Option<TabId> {
        self.active
    }

    pub fn active_tab(&self) -> Option<&TabView> {
        let id = self.active?;
        self.tabs.iter().find(|t| t.id == id)
    }

    pub fn address(&self) -> &str {
        &self.address
    }

    pub fn can_go_back(&self) -> bool {
        self.active_tab().is_some_and(|t| t.can_go_back)
    }

    pub fn can_go_forward(&self) -> bool {
        self.active_tab().is_some_and(|t| t.can_go_forward)
    }

    // ---- actions (user input) ----

    pub fn new_tab(&mut self) -> Vec<Command> {
        vec![Command::NewTab]
    }

    /// Closing the last tab also asks for a new blank one, so the window
    /// never shows an empty strip (common browser behaviour).
    pub fn close_tab(&mut self, id: TabId) -> Vec<Command> {
        if !self.tabs.iter().any(|t| t.id == id) {
            return Vec::new();
        }
        let mut cmds = vec![Command::CloseTab(id)];
        if self.tabs.len() == 1 {
            cmds.push(Command::NewTab);
        }
        cmds
    }

    pub fn close_active_tab(&mut self) -> Vec<Command> {
        match self.active {
            Some(id) => self.close_tab(id),
            None => Vec::new(),
        }
    }

    pub fn activate_tab(&mut self, id: TabId) -> Vec<Command> {
        if self.active == Some(id) || !self.tabs.iter().any(|t| t.id == id) {
            return Vec::new();
        }
        vec![Command::ActivateTab(id)]
    }

    /// The user typed in the address bar.
    pub fn edit_address(&mut self, text: &str) {
        self.address = text.to_owned();
        self.address_edited = true;
    }

    /// Enter in the address bar. Empty input does nothing.
    pub fn submit_address(&mut self, text: &str) -> Vec<Command> {
        let input = text.trim();
        let Some(tab) = self.active else {
            return Vec::new();
        };
        if input.is_empty() {
            return Vec::new();
        }
        self.address = text.to_owned();
        self.address_edited = false;
        vec![Command::Navigate {
            tab,
            input: input.to_owned(),
        }]
    }

    pub fn back(&mut self) -> Vec<Command> {
        match self.active_tab() {
            Some(t) if t.can_go_back => vec![Command::Back(t.id)],
            _ => Vec::new(),
        }
    }

    pub fn forward(&mut self) -> Vec<Command> {
        match self.active_tab() {
            Some(t) if t.can_go_forward => vec![Command::Forward(t.id)],
            _ => Vec::new(),
        }
    }

    pub fn reload(&mut self) -> Vec<Command> {
        match self.active {
            Some(id) => vec![Command::Reload(id)],
            None => Vec::new(),
        }
    }

    // ---- updates (from the core) ----

    pub fn apply(&mut self, update: Update) {
        match update {
            Update::TabOpened { tab, activate } => {
                let id = tab.id;
                match self.tabs.iter_mut().find(|t| t.id == id) {
                    Some(existing) => *existing = tab,
                    None => self.tabs.push(tab),
                }
                if activate || self.active.is_none() {
                    self.set_active(id);
                }
            }
            Update::TabClosed(id) => {
                let Some(pos) = self.tabs.iter().position(|t| t.id == id) else {
                    return;
                };
                self.tabs.remove(pos);
                if self.active == Some(id) {
                    // Prefer the tab that took the closed one's place, else the last.
                    let next = self.tabs.get(pos).or(self.tabs.last()).map(|t| t.id);
                    match next {
                        Some(n) => self.set_active(n),
                        None => {
                            self.active = None;
                            self.address.clear();
                            self.address_edited = false;
                        }
                    }
                }
            }
            Update::TabChanged(tab) => {
                let id = tab.id;
                if let Some(existing) = self.tabs.iter_mut().find(|t| t.id == id) {
                    *existing = tab;
                    if self.active == Some(id) && !self.address_edited {
                        self.address = existing.url.clone();
                    }
                }
            }
            Update::TabActivated(id) => {
                if self.tabs.iter().any(|t| t.id == id) {
                    self.set_active(id);
                }
            }
        }
    }

    fn set_active(&mut self, id: TabId) {
        let changed = self.active != Some(id);
        self.active = Some(id);
        if changed {
            self.address_edited = false;
            self.address = self.active_tab().map(|t| t.url.clone()).unwrap_or_default();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(id: TabId, url: &str) -> TabView {
        TabView {
            url: url.into(),
            ..TabView::blank(id)
        }
    }

    fn open(vm: &mut ViewModel, id: TabId, url: &str, activate: bool) {
        vm.apply(Update::TabOpened {
            tab: tab(id, url),
            activate,
        });
    }

    #[test]
    fn first_tab_becomes_active_and_fills_address() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.test/", false);
        assert_eq!(vm.active_id(), Some(1));
        assert_eq!(vm.address(), "https://a.test/");
    }

    #[test]
    fn opened_tab_activates_only_when_asked() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.test/", true);
        open(&mut vm, 2, "https://b.test/", false);
        assert_eq!(vm.active_id(), Some(1));
        open(&mut vm, 3, "https://c.test/", true);
        assert_eq!(vm.active_id(), Some(3));
        assert_eq!(vm.address(), "https://c.test/");
        assert_eq!(vm.tabs().len(), 3);
    }

    #[test]
    fn new_tab_emits_command_without_changing_state() {
        let mut vm = ViewModel::new();
        assert_eq!(vm.new_tab(), vec![Command::NewTab]);
        assert!(vm.tabs().is_empty());
    }

    #[test]
    fn closing_one_of_many_emits_only_close() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "", true);
        open(&mut vm, 2, "", false);
        assert_eq!(vm.close_tab(2), vec![Command::CloseTab(2)]);
        assert_eq!(vm.close_active_tab(), vec![Command::CloseTab(1)]);
    }

    #[test]
    fn closing_last_tab_also_requests_a_new_one() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "", true);
        assert_eq!(vm.close_tab(1), vec![Command::CloseTab(1), Command::NewTab]);
    }

    #[test]
    fn closing_unknown_tab_or_with_no_tabs_is_a_noop() {
        let mut vm = ViewModel::new();
        assert!(vm.close_tab(9).is_empty());
        assert!(vm.close_active_tab().is_empty());
        open(&mut vm, 1, "", true);
        assert!(vm.close_tab(9).is_empty());
    }

    #[test]
    fn tab_closed_activates_neighbour() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.test/", true);
        open(&mut vm, 2, "https://b.test/", false);
        open(&mut vm, 3, "https://c.test/", false);
        vm.apply(Update::TabActivated(2));
        vm.apply(Update::TabClosed(2));
        assert_eq!(vm.active_id(), Some(3));
        vm.apply(Update::TabClosed(3));
        assert_eq!(vm.active_id(), Some(1));
        assert_eq!(vm.address(), "https://a.test/");
    }

    #[test]
    fn closing_inactive_tab_keeps_active_and_address() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.test/", true);
        open(&mut vm, 2, "https://b.test/", false);
        vm.apply(Update::TabClosed(2));
        assert_eq!(vm.active_id(), Some(1));
        assert_eq!(vm.address(), "https://a.test/");
    }

    #[test]
    fn closing_all_tabs_clears_active_and_address() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.test/", true);
        vm.apply(Update::TabClosed(1));
        assert_eq!(vm.active_id(), None);
        assert_eq!(vm.address(), "");
        assert!(!vm.can_go_back());
    }

    #[test]
    fn activate_emits_command_only_for_other_known_tab() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "", true);
        open(&mut vm, 2, "", false);
        assert!(vm.activate_tab(1).is_empty());
        assert!(vm.activate_tab(9).is_empty());
        assert_eq!(vm.activate_tab(2), vec![Command::ActivateTab(2)]);
    }

    #[test]
    fn submit_navigates_active_tab_with_trimmed_input() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.test/", true);
        vm.edit_address("  rust lang ");
        assert_eq!(
            vm.submit_address("  rust lang "),
            vec![Command::Navigate {
                tab: 1,
                input: "rust lang".into()
            }]
        );
    }

    #[test]
    fn submit_empty_or_without_tab_does_nothing() {
        let mut vm = ViewModel::new();
        assert!(vm.submit_address("x").is_empty());
        open(&mut vm, 1, "", true);
        assert!(vm.submit_address("   ").is_empty());
    }

    #[test]
    fn typing_is_not_overwritten_by_updates_until_submit() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.test/", true);
        vm.edit_address("https://typed");
        let mut t = tab(1, "https://a.test/next");
        t.loading = true;
        vm.apply(Update::TabChanged(t.clone()));
        assert_eq!(vm.address(), "https://typed");
        vm.submit_address("https://typed");
        t.url = "https://typed/".into();
        vm.apply(Update::TabChanged(t));
        assert_eq!(vm.address(), "https://typed/");
    }

    #[test]
    fn switching_tab_resets_edited_address() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.test/", true);
        open(&mut vm, 2, "https://b.test/", false);
        vm.edit_address("half typed");
        vm.apply(Update::TabActivated(2));
        assert_eq!(vm.address(), "https://b.test/");
    }

    #[test]
    fn back_forward_follow_flags_of_active_tab() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "", true);
        assert!(!vm.can_go_back() && !vm.can_go_forward());
        assert!(vm.back().is_empty() && vm.forward().is_empty());
        let mut t = tab(1, "https://a.test/");
        t.can_go_back = true;
        vm.apply(Update::TabChanged(t.clone()));
        assert!(vm.can_go_back());
        assert_eq!(vm.back(), vec![Command::Back(1)]);
        assert!(vm.forward().is_empty());
        t.can_go_forward = true;
        vm.apply(Update::TabChanged(t));
        assert_eq!(vm.forward(), vec![Command::Forward(1)]);
    }

    #[test]
    fn flags_of_inactive_tab_do_not_enable_buttons() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "", true);
        let mut t = tab(2, "");
        t.can_go_back = true;
        vm.apply(Update::TabOpened {
            tab: t,
            activate: false,
        });
        assert!(!vm.can_go_back());
    }

    #[test]
    fn reload_targets_active_tab() {
        let mut vm = ViewModel::new();
        assert!(vm.reload().is_empty());
        open(&mut vm, 4, "", true);
        assert_eq!(vm.reload(), vec![Command::Reload(4)]);
    }

    #[test]
    fn changes_for_unknown_tab_are_ignored() {
        let mut vm = ViewModel::new();
        open(&mut vm, 1, "https://a.test/", true);
        vm.apply(Update::TabChanged(tab(9, "https://x.test/")));
        vm.apply(Update::TabActivated(9));
        vm.apply(Update::TabClosed(9));
        assert_eq!(vm.tabs().len(), 1);
        assert_eq!(vm.active_id(), Some(1));
    }
}
