//! A Slack thread per task, and which of Matt's messages the bot has handled. The store keeps both
//! (`slack_threads` and `slack_last_handled`); this is how the bot reads Slack's timestamps.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How far a message's ts may be ahead of this instance's clock. Slack's clock and the instance's
/// agree to a second or so; one far ahead, kept as the newest handled, would make the bot take
/// every message until then as old.
const AHEAD_LIMIT: Duration = Duration::from_secs(5 * 60);

/// A Slack ts, such as `1700000000.000100`, as numbers that sort as the messages were sent.
pub(super) fn ts_order(ts: &str) -> (u64, u64) {
    let (seconds, micros) = ts.split_once('.').unwrap_or((ts, "0"));
    (seconds.parse().unwrap_or(0), micros.parse().unwrap_or(0))
}

/// Whether the message `ts` came after `last`, the newest one handled.
pub(super) fn is_new(ts: &str, last: &str) -> bool {
    ts_order(ts) > ts_order(last)
}

/// Whether the message `ts` isn't more than `AHEAD_LIMIT` ahead of now.
pub(super) fn is_plausible(ts: &str) -> bool {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    ts_order(ts).0 <= (now + AHEAD_LIMIT).as_secs()
}

/// The ts `by` before `ts`.
pub(super) fn ts_before(ts: &str, by: Duration) -> String {
    let (seconds, micros) = ts_order(ts);
    format!("{}.{micros:06}", seconds.saturating_sub(by.as_secs()))
}

/// Now, as a Slack ts.
pub(super) fn now_ts() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format!("{}.{:06}", now.as_secs(), now.subsec_micros())
}

/// A link that opens the thread `thread_ts` in `channel`.
pub(super) fn thread_link(workspace: &str, channel: &str, thread_ts: &str) -> String {
    format!(
        "{}/archives/{channel}/p{}",
        workspace.trim_end_matches('/'),
        thread_ts.replace('.', "")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_sort_as_numbers_and_links_drop_the_dot() {
        assert!(is_new("1700000000.000100", "1700000000.000099"));
        assert!(is_new("1700000001.000000", "1700000000.999999"));
        assert!(!is_new("1700000000.000100", "1700000000.000100"));
        let minute = Duration::from_secs(60);
        assert_eq!(ts_before("1700000060.000100", minute), "1700000000.000100");
        assert_eq!(ts_before("30.000100", minute), "0.000100");
        assert_eq!(
            thread_link(
                "https://invented.slack.com/",
                "D0INVENTED",
                "1700000000.000100"
            ),
            "https://invented.slack.com/archives/D0INVENTED/p1700000000000100"
        );
    }

    #[test]
    fn a_ts_more_than_minutes_ahead_of_now_is_implausible() {
        assert!(is_plausible(&now_ts()));
        assert!(is_plausible("1700000000.000100"));
        assert!(!is_plausible("99999999999.999999"));
    }
}
