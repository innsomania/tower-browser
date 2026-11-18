//! Developer tools of a view: when to open, close or refuse.
//!
//! The tools open through `BrowserHost::show_dev_tools` in their own normal
//! window (Alloy style, 1000x700). That window is not a view and not a tab:
//! no client is given for it, so nothing from the tools' browser (title,
//! address, popups, downloads, permission asks) reaches the app as an
//! `EngineEvent`. A remote debugging port is never opened.

/// Width of the tools window, in points.
pub(crate) const WINDOW_WIDTH: i32 = 1000;
/// Height of the tools window, in points.
pub(crate) const WINDOW_HEIGHT: i32 = 700;

/// What a `ToggleDevTools` command does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// A protected view: nothing happens (one log line).
    Refuse,
    /// Close the open tools.
    Close,
    /// Open the tools, selecting the element at the point when given. When
    /// they are already open CEF focuses them and moves the selection.
    Open(Option<(i32, i32)>),
}

/// Decides the step. `open` is whether the view's tools are open now.
pub(crate) fn step(protected: bool, open: bool, inspect_at: Option<(i32, i32)>) -> Step {
    match (protected, open, inspect_at) {
        (true, _, _) => Step::Refuse,
        (false, true, None) => Step::Close,
        (false, _, at) => Step::Open(at),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_views_refuse_everything() {
        assert_eq!(step(true, false, None), Step::Refuse);
        assert_eq!(step(true, true, Some((1, 2))), Step::Refuse);
    }

    #[test]
    fn toggle_closes_when_open_and_opens_otherwise() {
        assert_eq!(step(false, true, None), Step::Close);
        assert_eq!(step(false, false, None), Step::Open(None));
    }

    #[test]
    fn inspect_opens_or_keeps_open() {
        assert_eq!(step(false, false, Some((5, 6))), Step::Open(Some((5, 6))));
        assert_eq!(step(false, true, Some((5, 6))), Step::Open(Some((5, 6))));
    }
}
