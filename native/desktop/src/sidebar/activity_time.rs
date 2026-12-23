//! Compact relative activity time for sidebar session rows.
//! Mirrors `src/shared/sidebar-activity-time.ts` and `SessionRowTime` in `session-row.tsx`.

use crate::{Session, ui::Theme};

pub(crate) const MINUTE_MS: i64 = 60_000;
pub(crate) const HOUR_MS: i64 = 60 * MINUTE_MS;
pub(crate) const DAY_MS: i64 = 24 * HOUR_MS;
pub(crate) const WEEK_MS: i64 = 7 * DAY_MS;
pub(crate) const YEAR_WEEKS_MS: i64 = 52 * WEEK_MS;
pub(crate) const YEAR_MS: i64 = 365 * DAY_MS;

/// Formats an activity timestamp into a compact relative age for sidebar rows.
/// Only the `< 1 min` bucket is localized via `now_label`; larger units stay terse (`5m`, `2h`,
/// `3d`, `2w`, `1y`) so narrow sidebars never lose title space to localized unit words.
pub(crate) fn format_compact_ago(at_ms: i64, now_ms: i64, now_label: &str) -> String {
    let delta = now_ms.saturating_sub(at_ms).max(0);
    if delta < MINUTE_MS {
        return now_label.to_owned();
    }
    if delta < HOUR_MS {
        return format!("{}m", delta / MINUTE_MS);
    }
    if delta < DAY_MS {
        return format!("{}h", delta / HOUR_MS);
    }
    if delta < WEEK_MS {
        return format!("{}d", delta / DAY_MS);
    }
    if delta < YEAR_WEEKS_MS {
        return format!("{}w", delta / WEEK_MS);
    }
    format!("{}y", (delta / YEAR_MS).max(1))
}

/// Localized `< 1 min` label matching `common.json` / `sidebar.json` (`now` / `刚刚`).
pub(crate) fn compact_now_label(t: Theme) -> &'static str {
    t.tr("now", "刚刚")
}

/// Whether a sidebar session row should render its compact activity time in the trailing status
/// slot. Active status marks always win over the idle timestamp.
pub(crate) fn should_show_session_row_time(
    enabled: bool,
    away: bool,
    has_indicator: bool,
    updated_at_ms: Option<i64>,
) -> bool {
    enabled && !away && !has_indicator && updated_at_ms.is_some_and(|ts| ts > 0)
}

/// Resolves the best-effort activity timestamp (epoch ms) for a sidebar session row.
/// Prefers the host-reported `updated_at`, falling back to local `started_at`.
pub(crate) fn session_activity_timestamp_ms(session: &Session) -> Option<i64> {
    if let Some(updated) = session.host_info.updated_at
        && updated > 0
    {
        return Some(updated);
    }
    let started = session
        .started_at
        .and_then(|t| i64::try_from(t.unix_timestamp_nanos().div_euclid(1_000_000)).ok())?;
    (started > 0).then_some(started)
}

/// Computes the exact epoch millisecond at which `format_compact_ago(at_ms, now_ms, _)` will
/// advance to the next displayed bucket, so the sidebar schedules wakeups only when needed.
pub(crate) fn next_compact_ago_wakeup_at(at_ms: i64, now_ms: i64) -> Option<i64> {
    if at_ms <= 0 {
        return None;
    }
    let delta = now_ms.saturating_sub(at_ms).max(0);
    let next_delta = if delta < MINUTE_MS {
        MINUTE_MS
    } else if delta < HOUR_MS {
        (delta / MINUTE_MS + 1).saturating_mul(MINUTE_MS)
    } else if delta < DAY_MS {
        (delta / HOUR_MS + 1).saturating_mul(HOUR_MS)
    } else if delta < WEEK_MS {
        (delta / DAY_MS + 1).saturating_mul(DAY_MS)
    } else {
        return None;
    };
    let target = at_ms.saturating_add(next_delta);
    (target > now_ms).then_some(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{FAKE_AGENT, Message};

    #[test]
    fn format_compact_ago_matches_upstream_buckets_and_localization() {
        let base = 1_700_000_000_000i64;
        assert_eq!(format_compact_ago(base, base, "now"), "now");
        assert_eq!(format_compact_ago(base, base + 59_999, "刚刚"), "刚刚");
        // Future clock skew clamps to 0 -> now label.
        assert_eq!(format_compact_ago(base + 10_000, base, "now"), "now");

        assert_eq!(format_compact_ago(base, base + MINUTE_MS, "now"), "1m");
        assert_eq!(
            format_compact_ago(base, base + 59 * MINUTE_MS + 59_999, "刚刚"),
            "59m"
        );
        assert_eq!(format_compact_ago(base, base + HOUR_MS, "now"), "1h");
        assert_eq!(format_compact_ago(base, base + 23 * HOUR_MS, "刚刚"), "23h");
        assert_eq!(format_compact_ago(base, base + DAY_MS, "now"), "1d");
        assert_eq!(format_compact_ago(base, base + 6 * DAY_MS, "now"), "6d");
        assert_eq!(format_compact_ago(base, base + WEEK_MS, "now"), "1w");
        assert_eq!(format_compact_ago(base, base + 51 * WEEK_MS, "now"), "51w");
        assert_eq!(format_compact_ago(base, base + YEAR_WEEKS_MS, "now"), "1y");
        assert_eq!(format_compact_ago(base, base + 3 * YEAR_MS, "刚刚"), "3y");
    }

    #[test]
    fn should_show_session_row_time_respects_enabled_away_indicator_and_timestamp() {
        assert!(should_show_session_row_time(true, false, false, Some(1000)));
        assert!(!should_show_session_row_time(
            false,
            false,
            false,
            Some(1000)
        ));
        assert!(!should_show_session_row_time(true, true, false, Some(1000)));
        assert!(!should_show_session_row_time(true, false, true, Some(1000)));
        assert!(!should_show_session_row_time(true, false, false, None));
        assert!(!should_show_session_row_time(true, false, false, Some(0)));
        assert!(!should_show_session_row_time(true, false, false, Some(-5)));
    }

    #[test]
    fn session_activity_timestamp_prefers_host_updated_at_over_started_at() {
        let mut s = Session::new("/repo".into(), "Hello", FAKE_AGENT, vec![]);
        assert_eq!(session_activity_timestamp_ms(&s), None);

        s = Session::new(
            "/repo".into(),
            "Hello",
            FAKE_AGENT,
            vec![Message::User("hi".into())],
        );
        let fallback = session_activity_timestamp_ms(&s);
        assert!(fallback.is_some_and(|ts| ts > 0));

        s.host_info.updated_at = Some(1_710_000_000_000);
        assert_eq!(session_activity_timestamp_ms(&s), Some(1_710_000_000_000));
    }

    #[test]
    fn next_compact_ago_wakeup_tracks_exact_bucket_boundaries() {
        let base = 1_700_000_000_000i64;
        assert_eq!(
            next_compact_ago_wakeup_at(base, base + 12_000),
            Some(base + MINUTE_MS)
        );
        assert_eq!(
            next_compact_ago_wakeup_at(base, base + MINUTE_MS),
            Some(base + 2 * MINUTE_MS)
        );
        assert_eq!(
            next_compact_ago_wakeup_at(base, base + 2 * HOUR_MS + 100),
            Some(base + 3 * HOUR_MS)
        );
        assert_eq!(
            next_compact_ago_wakeup_at(base, base + 2 * DAY_MS),
            Some(base + 3 * DAY_MS)
        );
        assert_eq!(next_compact_ago_wakeup_at(base, base + WEEK_MS), None);
        assert_eq!(next_compact_ago_wakeup_at(0, base), None);
    }
}
