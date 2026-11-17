//! Time ranges for clearing the browsing history.
//!
//! The ranges are computed by a pure function of the clock reading and the
//! local UTC offset, so tests (and callers) never depend on wall time.

const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 24 * HOUR_MS;

/// Which part of the history "Clear history" removes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryRange {
    /// Visits of the last 60 minutes.
    LastHour,
    /// Visits since local midnight.
    Today,
    /// Every visit.
    All,
}

impl HistoryRange {
    /// The inclusive Unix-millisecond bounds `(from, to)` of this range.
    ///
    /// `now_ms` is the actor's clock reading and `utc_offset_ms` the local
    /// time zone's offset from UTC (east is positive); only [`Self::Today`]
    /// uses the offset, to find the local midnight.
    #[must_use]
    pub fn bounds(self, now_ms: i64, utc_offset_ms: i64) -> (i64, i64) {
        match self {
            Self::LastHour => (now_ms.saturating_sub(HOUR_MS), now_ms),
            Self::Today => {
                let local = now_ms.saturating_add(utc_offset_ms);
                let midnight_local = local.div_euclid(DAY_MS) * DAY_MS;
                (midnight_local.saturating_sub(utc_offset_ms), now_ms)
            }
            Self::All => (i64::MIN, i64::MAX),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_hour_is_sixty_minutes_back() {
        assert_eq!(
            HistoryRange::LastHour.bounds(10_000_000, 0),
            (10_000_000 - HOUR_MS, 10_000_000)
        );
    }

    #[test]
    fn today_starts_at_local_midnight() {
        // 2024-01-02 01:30 UTC; in UTC+3 it is 04:30 on the 2nd, midnight was 2024-01-01 21:00 UTC.
        let now = 1_704_159_000_000;
        let off = 3 * HOUR_MS;
        let (from, to) = HistoryRange::Today.bounds(now, off);
        assert_eq!(to, now);
        assert_eq!(from, 1_704_142_800_000);
        assert!(from <= now && now - from < DAY_MS);
        // In UTC-5 it is still the 1st (20:30): midnight was 05:00 UTC on the 1st.
        let (from, _) = HistoryRange::Today.bounds(now, -5 * HOUR_MS);
        assert_eq!(from, 1_704_085_200_000);
    }

    #[test]
    fn all_covers_everything() {
        assert_eq!(HistoryRange::All.bounds(5, 0), (i64::MIN, i64::MAX));
    }
}
