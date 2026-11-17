//! Results of a find-in-page search of a view.

use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

use cef::{Browser, FindHandler, Rect, *};
use engine_api::{EngineEvent, ViewId};

use crate::Inner;

wrap_find_handler! {
    pub struct OxiraFindHandler {
        view: ViewId,
        inner: Arc<Inner>,
        // Match count of the last search: a "next" or "previous" step reports
        // only the selected match (count -1), so the count is remembered.
        last_count: Arc<AtomicI32>,
    }

    impl FindHandler {
        fn on_find_result(
            &self,
            _browser: Option<&mut Browser>,
            _identifier: ::std::os::raw::c_int,
            count: ::std::os::raw::c_int,
            _selection_rect: Option<&Rect>,
            active_match_ordinal: ::std::os::raw::c_int,
            final_update: ::std::os::raw::c_int,
        ) {
            // Updates while the search runs carry partial counts.
            if final_update != 1 {
                return;
            }
            if count >= 0 {
                self.last_count.store(count, Ordering::Relaxed);
            }
            let (count, active) = result_numbers(
                self.last_count.load(Ordering::Relaxed),
                active_match_ordinal,
            );
            self.inner.emit(EngineEvent::FindResult {
                view: self.view,
                count,
                active,
            });
        }
    }
}

/// CEF's numbers as unsigned ones: negative values mean "none", and the
/// selected match never exceeds the count.
fn result_numbers(count: i32, active: i32) -> (u32, u32) {
    let count = u32::try_from(count).unwrap_or(0);
    let active = u32::try_from(active).unwrap_or(0);
    (count, active.min(count))
}

#[cfg(test)]
mod tests {
    use super::result_numbers;

    #[test]
    fn negative_numbers_become_zero_and_active_is_capped() {
        assert_eq!(result_numbers(12, 3), (12, 3));
        assert_eq!(result_numbers(0, 0), (0, 0));
        assert_eq!(result_numbers(-1, 4), (0, 0));
        assert_eq!(result_numbers(5, 9), (5, 5));
        assert_eq!(result_numbers(5, -1), (5, 0));
    }
}
