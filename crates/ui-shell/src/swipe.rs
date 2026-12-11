//! Two-finger swipe between pages: the pure gesture state machine (no AppKit
//! types). The native part (`chrome_native`) turns trackpad scroll events into
//! [`Input`], draws the arrow indicator from [`Action::Show`] and goes back or
//! forward on [`Action::Release`] with `navigate` set.
//!
//! One gesture runs from a `Began` phase to an `Ended` / `Cancelled` phase.
//! Its first ~10 px must be clearly horizontal and the direction must have
//! history, or the gesture is ignored to its end. The scroll events are never
//! swallowed: the page scrolls as before, so a horizontally scrollable area in
//! a page may also start the indicator. The commit point is high for that
//! reason.
//!
//! A pinch-zoomed page pans on horizontal scrolling, so no swipe starts then
//! ([`Context::zoomed`]), and a pinch cancels a running one ([`Swipe::abort`]).
//! The browser process is not told the page's scale: [`PageScale`] estimates
//! it from the pinch events.

/// Which way the swipe goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    /// Fingers move right: the previous page.
    Back,
    /// Fingers move left: the next page.
    Forward,
}

/// The phase of a trackpad scroll event. Mouse wheels and momentum-only
/// events have none, so they never reach the machine as a phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Began,
    Changed,
    Ended,
    Cancelled,
}

/// One scroll event.
#[derive(Clone, Copy, Debug)]
pub struct Input {
    /// `None` for a mouse wheel or a momentum event.
    pub phase: Option<Phase>,
    /// Precise (trackpad) scrolling deltas, as the system reports them.
    pub dx: f64,
    pub dy: f64,
    /// `NSEvent.isDirectionInvertedFromDevice`: "natural scrolling" is on.
    pub natural: bool,
    /// Event time in seconds.
    pub time: f64,
}

/// What is true now, outside the gesture.
#[derive(Clone, Copy, Debug)]
pub struct Context {
    /// "Swipe between pages" is on in the system settings.
    pub enabled: bool,
    pub can_back: bool,
    pub can_forward: bool,
    /// The page is pinch-zoomed in (see [`PageScale`]): it pans instead.
    pub zoomed: bool,
    /// Width of the page area in points.
    pub width: f64,
}

/// What the host does after an event.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Nothing,
    /// Show the indicator: `progress` 0..=1 (1 = commit point reached, so the
    /// arrow is armed and "release now navigates").
    Show {
        dir: Dir,
        progress: f64,
    },
    /// The gesture ended: navigate (`navigate`) and fade out, or slide back.
    Release {
        dir: Dir,
        navigate: bool,
    },
}

/// A trackpad gesture over the page that changes its visual zoom. The page
/// handles it by itself; this only feeds [`PageScale`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pinch {
    /// A pinch step: `NSEvent.magnification` (the scale grows by `1 + it`).
    Magnify(f64),
    /// A two-finger double tap (smart zoom).
    Smart,
}

/// What shows that the page under the estimate is another one now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PageState {
    /// The active tab.
    pub tab: Option<u64>,
    /// It loads a document (true from the committed navigation on).
    pub loading: bool,
    /// Its load progress, 0..=100.
    pub progress: u8,
}

/// Chromium's smallest and largest pinch scale on macOS
/// (`WebPreferences::default_{minimum,maximum}_page_scale_factor`).
pub const PAGE_SCALE_MIN: f64 = 1.0;
pub const PAGE_SCALE_MAX: f64 = 3.0;
/// A scale above this counts as zoomed in.
pub const PAGE_SCALE_ZOOMED: f64 = 1.01;
/// The scale assumed after a smart zoom (the real one depends on the page).
pub const PAGE_SCALE_SMART: f64 = 2.0;

/// The estimated pinch scale of one window's active page. It is an estimate:
/// a smart zoom that did nothing on the page still counts as zoomed, until the
/// next double tap, pinch out, navigation or tab switch.
#[derive(Clone, Copy, Debug)]
pub struct PageScale {
    scale: f64,
    page: PageState,
}

impl Default for PageScale {
    fn default() -> Self {
        Self {
            scale: PAGE_SCALE_MIN,
            page: PageState::default(),
        }
    }
}

impl PageScale {
    pub fn is_zoomed(&self) -> bool {
        self.scale > PAGE_SCALE_ZOOMED
    }

    pub fn pinch(&mut self, pinch: Pinch) {
        self.scale = match pinch {
            Pinch::Magnify(by) => (self.scale * (1.0 + by)).clamp(PAGE_SCALE_MIN, PAGE_SCALE_MAX),
            Pinch::Smart if self.is_zoomed() => PAGE_SCALE_MIN,
            Pinch::Smart => PAGE_SCALE_SMART,
        };
    }

    /// Takes the page as it is now; the scale goes back to 1 when the active
    /// tab changed or a new document began to load (a load that was not
    /// running before, or whose progress started over).
    pub fn observe(&mut self, now: PageState) {
        let before = std::mem::replace(&mut self.page, now);
        let new_load = now.loading && (!before.loading || now.progress < before.progress);
        if now.tab != before.tab || new_load {
            self.scale = PAGE_SCALE_MIN;
        }
    }
}

/// Movement that decides horizontal or not, in points.
pub const START_DISTANCE: f64 = 10.0;
/// Horizontal movement must beat the vertical one by this factor.
pub const START_RATIO: f64 = 2.0;
/// The commit point: this share of the page width.
pub const COMMIT_FRACTION: f64 = 0.25;
/// Never less than this many points, on a narrow page.
pub const COMMIT_MIN: f64 = 120.0;
/// A flick this fast (points per second) commits on release ...
pub const FLICK_SPEED: f64 = 1200.0;
/// ... if it also travelled this share of the commit distance.
pub const FLICK_MIN_SHARE: f64 = 0.5;
/// ... and the fingers last moved at most this many seconds before release.
pub const FLICK_RECENT_S: f64 = 0.1;

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    /// No gesture, or one that does not swipe (until the next `Began`).
    Idle,
    /// Began; the first movement is still being measured.
    Pending { dx: f64, dy: f64 },
    Active {
        dir: Dir,
        travel: f64,
        speed: f64,
        last_time: f64,
    },
}

/// The gesture state of one window.
#[derive(Clone, Copy, Debug)]
pub struct Swipe {
    state: State,
}

impl Default for Swipe {
    fn default() -> Self {
        Self::new()
    }
}

/// The distance in points that commits a swipe on a page `width` wide.
pub fn commit_distance(width: f64) -> f64 {
    (width * COMMIT_FRACTION).max(COMMIT_MIN)
}

/// The finger movement to the right (positive) or left (negative): the
/// system reports scroll deltas in content direction, which flips with
/// "natural scrolling"; a swipe follows the fingers, as in Safari.
pub fn finger_dx(dx: f64, natural: bool) -> f64 {
    if natural { dx } else { -dx }
}

impl Swipe {
    pub fn new() -> Self {
        Self { state: State::Idle }
    }

    /// Whether a gesture shows the indicator now.
    pub fn is_active(&self) -> bool {
        matches!(self.state, State::Active { .. })
    }

    /// Feeds one scroll event.
    pub fn feed(&mut self, input: Input, ctx: Context) -> Action {
        let Some(phase) = input.phase else {
            return Action::Nothing;
        };
        let fx = finger_dx(input.dx, input.natural);
        let mut out = Action::Nothing;
        if phase == Phase::Began {
            if let State::Active { dir, .. } = self.state {
                // The last gesture never ended: let go of it.
                out = Action::Release {
                    dir,
                    navigate: false,
                };
            }
            self.state = if ctx.enabled && !ctx.zoomed {
                State::Pending { dx: 0.0, dy: 0.0 }
            } else {
                State::Idle
            };
        }
        match (self.state, phase) {
            (State::Idle, _) => out,
            (State::Pending { dx, dy }, Phase::Began | Phase::Changed) => {
                let (dx, dy) = (dx + fx, dy + input.dy);
                if dx.abs() + dy.abs() < START_DISTANCE {
                    self.state = State::Pending { dx, dy };
                    return out;
                }
                let dir = if dx > 0.0 { Dir::Back } else { Dir::Forward };
                let has_history = match dir {
                    Dir::Back => ctx.can_back,
                    Dir::Forward => ctx.can_forward,
                };
                if dx.abs() > START_RATIO * dy.abs() && has_history {
                    self.state = State::Active {
                        dir,
                        travel: dx.abs(),
                        speed: 0.0,
                        last_time: input.time,
                    };
                    Action::Show {
                        dir,
                        progress: progress_of(dx.abs(), ctx.width),
                    }
                } else {
                    self.state = State::Idle;
                    out
                }
            }
            (State::Pending { .. }, _) => {
                self.state = State::Idle;
                out
            }
            (
                State::Active {
                    dir,
                    travel,
                    speed,
                    last_time,
                },
                Phase::Began | Phase::Changed,
            ) => {
                // Distance along the swipe direction; going back lowers it.
                let along = if dir == Dir::Back { fx } else { -fx };
                let travel = (travel + along).max(0.0);
                let dt = input.time - last_time;
                let speed = if dt > 0.0 {
                    // Smoothed speed in the swipe direction.
                    0.5 * speed + 0.5 * (along / dt)
                } else {
                    speed
                };
                self.state = State::Active {
                    dir,
                    travel,
                    speed,
                    // An event without movement does not make the speed recent.
                    last_time: if along != 0.0 { input.time } else { last_time },
                };
                Action::Show {
                    dir,
                    progress: progress_of(travel, ctx.width),
                }
            }
            (
                State::Active {
                    dir,
                    travel,
                    speed,
                    last_time,
                },
                Phase::Ended,
            ) => {
                self.state = State::Idle;
                // Fingers that rested before the release did not flick.
                let speed = if input.time - last_time <= FLICK_RECENT_S {
                    speed
                } else {
                    0.0
                };
                Action::Release {
                    dir,
                    navigate: commits(travel, speed, ctx.width),
                }
            }
            (State::Active { dir, .. }, Phase::Cancelled) => {
                self.state = State::Idle;
                Action::Release {
                    dir,
                    navigate: false,
                }
            }
        }
    }

    /// Forgets the gesture (a pinch began, ...):
    /// the host slides the indicator back.
    pub fn abort(&mut self) -> Action {
        let was = std::mem::replace(&mut self.state, State::Idle);
        match was {
            State::Active { dir, .. } => Action::Release {
                dir,
                navigate: false,
            },
            _ => Action::Nothing,
        }
    }
}

/// Progress 0..=1 of `travel` points on a page `width` wide.
pub fn progress_of(travel: f64, width: f64) -> f64 {
    (travel / commit_distance(width)).clamp(0.0, 1.0)
}

/// Whether a release at `travel` points with `speed` points per second goes.
pub fn commits(travel: f64, speed: f64, width: f64) -> bool {
    let need = commit_distance(width);
    travel >= need || (speed >= FLICK_SPEED && travel >= need * FLICK_MIN_SHARE)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTX: Context = Context {
        enabled: true,
        can_back: true,
        can_forward: true,
        zoomed: false,
        width: 1000.0,
    };

    fn ev(phase: Option<Phase>, dx: f64, dy: f64, t: f64) -> Input {
        Input {
            phase,
            dx,
            dy,
            natural: true,
            time: t,
        }
    }

    /// Fingers to the right with natural scrolling: positive deltas.
    fn started() -> Swipe {
        let mut s = Swipe::new();
        let a = s.feed(ev(Some(Phase::Began), 12.0, 1.0, 0.0), CTX);
        assert!(matches!(a, Action::Show { dir: Dir::Back, .. }));
        s
    }

    #[test]
    fn horizontal_start_begins_a_swipe() {
        let s = started();
        assert!(s.is_active());
    }

    #[test]
    fn small_first_movement_waits_for_ten_points() {
        let mut s = Swipe::new();
        assert_eq!(
            s.feed(ev(Some(Phase::Began), 4.0, 0.0, 0.0), CTX),
            Action::Nothing
        );
        assert!(!s.is_active());
        let a = s.feed(ev(Some(Phase::Changed), 8.0, 0.0, 0.01), CTX);
        assert!(matches!(a, Action::Show { dir: Dir::Back, .. }));
    }

    #[test]
    fn vertical_or_diagonal_start_does_not_swipe() {
        for (dx, dy) in [(1.0, 14.0), (8.0, 8.0), (10.0, 6.0)] {
            let mut s = Swipe::new();
            assert_eq!(
                s.feed(ev(Some(Phase::Began), dx, dy, 0.0), CTX),
                Action::Nothing
            );
            // Even a later horizontal run of the same gesture does not start it.
            assert_eq!(
                s.feed(ev(Some(Phase::Changed), 200.0, 0.0, 0.1), CTX),
                Action::Nothing
            );
            assert_eq!(
                s.feed(ev(Some(Phase::Ended), 0.0, 0.0, 0.2), CTX),
                Action::Nothing
            );
        }
    }

    #[test]
    fn mouse_wheel_and_momentum_do_not_swipe() {
        let mut s = Swipe::new();
        assert_eq!(s.feed(ev(None, 40.0, 0.0, 0.0), CTX), Action::Nothing);
        assert!(!s.is_active());
        // A gesture that never saw `Began` does not start on `Changed`.
        assert_eq!(
            s.feed(ev(Some(Phase::Changed), 40.0, 0.0, 0.0), CTX),
            Action::Nothing
        );
    }

    #[test]
    fn no_history_or_setting_off_means_no_swipe() {
        let mut s = Swipe::new();
        let no_back = Context {
            can_back: false,
            ..CTX
        };
        assert_eq!(
            s.feed(ev(Some(Phase::Began), 30.0, 0.0, 0.0), no_back),
            Action::Nothing
        );
        let mut s = Swipe::new();
        let no_forward = Context {
            can_forward: false,
            ..CTX
        };
        assert_eq!(
            s.feed(ev(Some(Phase::Began), -30.0, 0.0, 0.0), no_forward),
            Action::Nothing
        );
        let mut s = Swipe::new();
        let off = Context {
            enabled: false,
            ..CTX
        };
        assert_eq!(
            s.feed(ev(Some(Phase::Began), 30.0, 0.0, 0.0), off),
            Action::Nothing
        );
    }

    #[test]
    fn natural_scrolling_sign_follows_the_fingers() {
        assert_eq!(finger_dx(5.0, true), 5.0);
        assert_eq!(finger_dx(5.0, false), -5.0);
        // Natural off: fingers right means negative deltas, still Back.
        let mut s = Swipe::new();
        let mut e = ev(Some(Phase::Began), -30.0, 0.0, 0.0);
        e.natural = false;
        assert!(matches!(
            s.feed(e, CTX),
            Action::Show { dir: Dir::Back, .. }
        ));
        // Fingers left (natural on, negative deltas) goes forward.
        let mut s = Swipe::new();
        assert!(matches!(
            s.feed(ev(Some(Phase::Began), -30.0, 0.0, 0.0), CTX),
            Action::Show {
                dir: Dir::Forward,
                ..
            }
        ));
    }

    #[test]
    fn progress_grows_with_distance_and_is_capped() {
        let mut s = started();
        let mut last = progress_of(12.0, 1000.0);
        for i in 1..=40 {
            let Action::Show { progress, .. } = s.feed(
                ev(Some(Phase::Changed), 20.0, 0.0, 0.01 * f64::from(i)),
                CTX,
            ) else {
                panic!("expected Show");
            };
            assert!(progress >= last);
            assert!(progress <= 1.0);
            last = progress;
        }
        assert_eq!(last, 1.0);
    }

    #[test]
    fn release_past_threshold_commits_before_does_not() {
        // 250 px of 1000 is the commit point.
        let mut s = started();
        s.feed(ev(Some(Phase::Changed), 250.0, 0.0, 1.0), CTX);
        assert_eq!(
            s.feed(ev(Some(Phase::Ended), 0.0, 0.0, 2.0), CTX),
            Action::Release {
                dir: Dir::Back,
                navigate: true
            }
        );
        let mut s = started();
        s.feed(ev(Some(Phase::Changed), 100.0, 0.0, 1.0), CTX);
        assert_eq!(
            s.feed(ev(Some(Phase::Ended), 0.0, 0.0, 2.0), CTX),
            Action::Release {
                dir: Dir::Back,
                navigate: false
            }
        );
    }

    #[test]
    fn fast_flick_commits_short_travel() {
        let mut s = started();
        // 100 px in 50 ms is 2000 px/s, past half the commit distance.
        let mut t = 0.0;
        for _ in 0..7 {
            t += 0.01;
            s.feed(ev(Some(Phase::Changed), 20.0, 0.0, t), CTX);
        }
        assert_eq!(
            s.feed(ev(Some(Phase::Ended), 0.0, 0.0, t + 0.01), CTX),
            Action::Release {
                dir: Dir::Back,
                navigate: true
            }
        );
        // A fast but tiny movement does not.
        assert!(!commits(40.0, 3000.0, 1000.0));
    }

    #[test]
    fn flick_followed_by_a_rest_does_not_commit() {
        let mut s = started();
        let mut t = 0.0;
        for _ in 0..7 {
            t += 0.01;
            s.feed(ev(Some(Phase::Changed), 20.0, 0.0, t), CTX);
        }
        assert_eq!(
            s.feed(ev(Some(Phase::Ended), 0.0, 0.0, t + 0.5), CTX),
            Action::Release {
                dir: Dir::Back,
                navigate: false
            }
        );
    }

    #[test]
    fn cancel_never_commits() {
        let mut s = started();
        s.feed(ev(Some(Phase::Changed), 600.0, 0.0, 0.01), CTX);
        assert_eq!(
            s.feed(ev(Some(Phase::Cancelled), 0.0, 0.0, 0.02), CTX),
            Action::Release {
                dir: Dir::Back,
                navigate: false
            }
        );
        assert!(!s.is_active());
    }

    #[test]
    fn one_gesture_commits_at_most_once() {
        let mut s = started();
        s.feed(ev(Some(Phase::Changed), 400.0, 0.0, 1.0), CTX);
        let first = s.feed(ev(Some(Phase::Ended), 0.0, 0.0, 2.0), CTX);
        assert!(matches!(first, Action::Release { navigate: true, .. }));
        // Late events of the same gesture do nothing.
        assert_eq!(
            s.feed(ev(Some(Phase::Ended), 0.0, 0.0, 2.1), CTX),
            Action::Nothing
        );
        assert_eq!(
            s.feed(ev(Some(Phase::Changed), 400.0, 0.0, 2.2), CTX),
            Action::Nothing
        );
    }

    #[test]
    fn reversing_lowers_progress_and_abort_slides_back() {
        let mut s = started();
        s.feed(ev(Some(Phase::Changed), 300.0, 0.0, 1.0), CTX);
        let Action::Show { progress, .. } = s.feed(ev(Some(Phase::Changed), -400.0, 0.0, 2.0), CTX)
        else {
            panic!("expected Show");
        };
        assert_eq!(progress, 0.0);
        assert_eq!(
            s.abort(),
            Action::Release {
                dir: Dir::Back,
                navigate: false
            }
        );
        assert_eq!(s.abort(), Action::Nothing);
    }

    /// Whether a new horizontal gesture starts a swipe at this estimate.
    fn swipes(scale: &PageScale) -> bool {
        let ctx = Context {
            zoomed: scale.is_zoomed(),
            ..CTX
        };
        let mut s = Swipe::new();
        s.feed(ev(Some(Phase::Began), 30.0, 0.0, 0.0), ctx);
        s.is_active()
    }

    #[test]
    fn pinch_in_blocks_swipe_and_pinch_out_enables_it_again() {
        let mut scale = PageScale::default();
        assert!(swipes(&scale));
        scale.pinch(Pinch::Magnify(0.2));
        scale.pinch(Pinch::Magnify(0.2));
        assert!(!swipes(&scale));
        scale.pinch(Pinch::Magnify(-0.2));
        assert!(!swipes(&scale));
        scale.pinch(Pinch::Magnify(-0.4));
        assert!(swipes(&scale));
    }

    #[test]
    fn pinch_scale_is_clamped() {
        let mut scale = PageScale::default();
        scale.pinch(Pinch::Magnify(-0.9));
        assert_eq!(scale.scale, PAGE_SCALE_MIN);
        for _ in 0..20 {
            scale.pinch(Pinch::Magnify(0.5));
        }
        assert_eq!(scale.scale, PAGE_SCALE_MAX);
        // So one full pinch out from the top reaches 1 again.
        scale.pinch(Pinch::Magnify(-0.7));
        assert!(!scale.is_zoomed());
    }

    #[test]
    fn smart_magnify_toggles() {
        let mut scale = PageScale::default();
        scale.pinch(Pinch::Smart);
        assert!(!swipes(&scale));
        scale.pinch(Pinch::Smart);
        assert!(swipes(&scale));
        scale.pinch(Pinch::Magnify(0.5));
        scale.pinch(Pinch::Smart);
        assert!(!scale.is_zoomed());
    }

    #[test]
    fn new_document_or_tab_resets_the_scale() {
        let page = |tab, loading, progress| PageState {
            tab: Some(tab),
            loading,
            progress,
        };
        let zoom_then = |before, after| {
            let mut scale = PageScale::default();
            scale.observe(before);
            scale.pinch(Pinch::Smart);
            scale.observe(after);
            scale.is_zoomed()
        };
        let idle = page(1, false, 100);
        // Same document: title, address or history flags changed, load ended.
        assert!(zoom_then(idle, idle));
        assert!(zoom_then(page(1, true, 40), page(1, true, 80)));
        assert!(zoom_then(page(1, true, 80), idle));
        // A committed navigation, also over a running load, or another tab.
        assert!(!zoom_then(idle, page(1, true, 0)));
        assert!(!zoom_then(page(1, true, 80), page(1, true, 0)));
        assert!(!zoom_then(idle, page(2, false, 100)));
    }

    #[test]
    fn pinch_during_a_swipe_cancels_it() {
        let mut s = started();
        s.feed(ev(Some(Phase::Changed), 400.0, 0.0, 0.01), CTX);
        assert_eq!(
            s.abort(),
            Action::Release {
                dir: Dir::Back,
                navigate: false
            }
        );
        // The rest of the scroll gesture does nothing.
        for phase in [Phase::Changed, Phase::Ended] {
            assert_eq!(
                s.feed(ev(Some(phase), 400.0, 0.0, 0.02), CTX),
                Action::Nothing
            );
        }
    }

    #[test]
    fn narrow_page_keeps_a_minimum_commit_distance() {
        assert_eq!(commit_distance(300.0), COMMIT_MIN);
        assert_eq!(commit_distance(2000.0), 500.0);
    }
}
