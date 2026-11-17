//! Full screen of a page (a video's full-screen button, `requestFullscreen()`).
//!
//! What the window does: the page view fills the whole window and the top bar
//! is hidden. On macOS the window also enters macOS full screen, but only if
//! it was not in full screen already; [`Fullscreen`] remembers that, so that
//! leaving the page's full screen leaves macOS full screen only when this
//! app put the window there. If the user leaves macOS full screen first
//! (green button, Ctrl+Cmd+F), the page must leave full screen too.
//!
//! This module is plain logic (no window, no native calls) so it can be
//! tested; `main.rs` and `chrome_native.rs` do the native part.

/// What to do with the macOS window after a page full-screen change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowStep {
    /// Leave the window as it is.
    Keep,
    /// Enter macOS full screen (the window was not in it).
    Enter,
    /// Leave macOS full screen (this app entered it).
    Leave,
}

/// Full-screen state of one window.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Fullscreen {
    /// The page of the window's active tab is in full screen.
    active: bool,
    /// This app put the window into macOS full screen for the page.
    entered_window: bool,
}

impl Fullscreen {
    /// Whether the page is in full screen.
    #[must_use]
    pub fn active(&self) -> bool {
        self.active
    }

    /// The page entered or left full screen. `window_full` tells whether the
    /// macOS window is in full screen right now. Repeating the same state
    /// changes nothing.
    pub fn page_changed(&mut self, on: bool, window_full: bool) -> WindowStep {
        match (on, self.active) {
            (true, false) => {
                self.active = true;
                self.entered_window = !window_full;
                if self.entered_window {
                    WindowStep::Enter
                } else {
                    WindowStep::Keep
                }
            }
            (false, true) => {
                self.active = false;
                if std::mem::take(&mut self.entered_window) {
                    WindowStep::Leave
                } else {
                    WindowStep::Keep
                }
            }
            _ => WindowStep::Keep,
        }
    }

    /// The macOS window left full screen. Returns true when the page is in
    /// full screen and must be told to leave it (the user left macOS full
    /// screen). Our own `Leave` does not count: the page state was cleared
    /// before the window was asked to leave.
    pub fn window_left(&mut self) -> bool {
        self.entered_window = false;
        self.active
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_not_in_full_screen_enters_and_leaves_with_the_page() {
        let mut f = Fullscreen::default();
        assert_eq!(f.page_changed(true, false), WindowStep::Enter);
        assert!(f.active());
        assert_eq!(f.page_changed(false, true), WindowStep::Leave);
        assert!(!f.active());
    }

    #[test]
    fn a_window_already_in_full_screen_is_never_left() {
        let mut f = Fullscreen::default();
        assert_eq!(f.page_changed(true, true), WindowStep::Keep);
        assert_eq!(f.page_changed(false, true), WindowStep::Keep);
    }

    #[test]
    fn repeating_a_state_changes_nothing() {
        let mut f = Fullscreen::default();
        assert_eq!(f.page_changed(false, false), WindowStep::Keep);
        assert_eq!(f.page_changed(true, false), WindowStep::Enter);
        assert_eq!(f.page_changed(true, false), WindowStep::Keep);
        assert_eq!(f.page_changed(false, true), WindowStep::Leave);
        assert_eq!(f.page_changed(false, true), WindowStep::Keep);
    }

    #[test]
    fn the_user_leaving_the_window_full_screen_ends_the_page_full_screen() {
        let mut f = Fullscreen::default();
        f.page_changed(true, false);
        assert!(f.window_left());
        // The page then reports it left: the window is not asked to leave again.
        assert_eq!(f.page_changed(false, false), WindowStep::Keep);
    }

    #[test]
    fn our_own_leave_does_not_end_anything_again() {
        let mut f = Fullscreen::default();
        f.page_changed(true, false);
        assert_eq!(f.page_changed(false, true), WindowStep::Leave);
        // The window's "did exit" notification arrives afterwards.
        assert!(!f.window_left());
    }

    #[test]
    fn the_user_leaving_a_window_that_was_already_full_screen_ends_the_page_too() {
        let mut f = Fullscreen::default();
        f.page_changed(true, true);
        assert!(f.window_left());
    }
}
