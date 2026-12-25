//! Relative timestamp formatting utilities.

use jiff::Timestamp;

/// Format the elapsed duration between `time` and `now`.
///
/// When `compact` is `true`, uses short units (`s`, `m`, `h`, `d`).
/// When `compact` is `false`, uses full unit names (`seconds`, `minutes`, `hours`, `days`).
pub fn format_time_ago_from(now: Timestamp, time: Timestamp, compact: bool) -> String {
    let seconds = (now - time).as_secs();
    if seconds < 0 {
        return "just now".to_string();
    }

    if seconds < 60 {
        let n = seconds;
        if compact {
            format!("{}s ago", n)
        } else if n == 1 {
            "1 second ago".to_string()
        } else {
            format!("{} seconds ago", n)
        }
    } else if seconds / 60 < 60 {
        let n = seconds / 60;
        if compact {
            format!("{}m ago", n)
        } else if n == 1 {
            "1 minute ago".to_string()
        } else {
            format!("{} minutes ago", n)
        }
    } else if seconds / 3_600 < 24 {
        let n = seconds / 3_600;
        if compact {
            format!("{}h ago", n)
        } else if n == 1 {
            "1 hour ago".to_string()
        } else {
            format!("{} hours ago", n)
        }
    } else {
        let n = seconds / 86_400;
        if compact {
            format!("{}d ago", n)
        } else if n == 1 {
            "1 day ago".to_string()
        } else {
            format!("{} days ago", n)
        }
    }
}

/// Format the elapsed duration between `time` and the current UTC time.
pub fn format_time_ago(time: Timestamp, compact: bool) -> String {
    format_time_ago_from(crate::time::now(), time, compact)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::SignedDuration;

    fn ts(raw: &str) -> Timestamp {
        raw.parse().unwrap()
    }

    #[test]
    fn formats_seconds_minutes_hours_and_days() {
        let now = ts("2026-12-19T12:00:00Z");

        assert_eq!(
            format_time_ago_from(now, now - SignedDuration::from_secs(42), false),
            "42 seconds ago"
        );
        assert_eq!(
            format_time_ago_from(now, now - SignedDuration::from_secs(42), true),
            "42s ago"
        );
        assert_eq!(
            format_time_ago_from(now, now - SignedDuration::from_secs(5 * 60), false),
            "5 minutes ago"
        );
        assert_eq!(
            format_time_ago_from(now, now - SignedDuration::from_secs(5 * 60), true),
            "5m ago"
        );
        assert_eq!(
            format_time_ago_from(now, now - SignedDuration::from_secs(3 * 3_600), false),
            "3 hours ago"
        );
        assert_eq!(
            format_time_ago_from(now, now - SignedDuration::from_secs(3 * 3_600), true),
            "3h ago"
        );
        assert_eq!(
            format_time_ago_from(now, now - SignedDuration::from_secs(2 * 86_400), false),
            "2 days ago"
        );
        assert_eq!(
            format_time_ago_from(now, now - SignedDuration::from_secs(2 * 86_400), true),
            "2d ago"
        );
    }

    #[test]
    fn respects_unit_boundary_cutoffs() {
        let now = ts("2026-12-19T12:00:00Z");

        assert_eq!(
            format_time_ago_from(now, now - SignedDuration::from_secs(59), false),
            "59 seconds ago"
        );
        assert_eq!(
            format_time_ago_from(now, now - SignedDuration::from_secs(59), true),
            "59s ago"
        );
        assert_eq!(
            format_time_ago_from(now, now + SignedDuration::from_secs(30), false),
            "just now"
        );
        assert_eq!(
            format_time_ago_from(now, now - SignedDuration::from_secs(1), false),
            "1 second ago"
        );
        assert_eq!(
            format_time_ago_from(now, now - SignedDuration::from_secs(60), false),
            "1 minute ago"
        );
        assert_eq!(
            format_time_ago_from(now, now - SignedDuration::from_secs(60), true),
            "1m ago"
        );
        assert_eq!(
            format_time_ago_from(now, now - SignedDuration::from_secs(59 * 60), false),
            "59 minutes ago"
        );
        assert_eq!(
            format_time_ago_from(now, now - SignedDuration::from_secs(59 * 60), true),
            "59m ago"
        );
        assert_eq!(
            format_time_ago_from(now, now - SignedDuration::from_secs(60 * 60), false),
            "1 hour ago"
        );
        assert_eq!(
            format_time_ago_from(now, now - SignedDuration::from_secs(60 * 60), true),
            "1h ago"
        );
        assert_eq!(
            format_time_ago_from(now, now - SignedDuration::from_secs(23 * 3_600), false),
            "23 hours ago"
        );
        assert_eq!(
            format_time_ago_from(now, now - SignedDuration::from_secs(23 * 3_600), true),
            "23h ago"
        );
        assert_eq!(
            format_time_ago_from(now, now - SignedDuration::from_secs(24 * 3_600), false),
            "1 day ago"
        );
        assert_eq!(
            format_time_ago_from(now, now - SignedDuration::from_secs(24 * 3_600), true),
            "1d ago"
        );
    }
}
