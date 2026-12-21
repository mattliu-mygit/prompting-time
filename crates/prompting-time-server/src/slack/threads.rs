//! A Slack thread per task, and which of Matt's messages the bot has handled. The store keeps both
//! (`slack_threads` and `slack_last_handled`); this is how the bot reads Slack's timestamps.

use std::time::{SystemTime, UNIX_EPOCH};

/// A Slack ts, such as `1700000000.000100`, as numbers that sort as the messages were sent.
pub(super) fn ts_order(ts: &str) -> (u64, u64) {
    let (seconds, micros) = ts.split_once('.').unwrap_or((ts, "0"));
    (seconds.parse().unwrap_or(0), micros.parse().unwrap_or(0))
}

/// Whether the message `ts` came after `last`, the newest one handled.
pub(super) fn is_new(ts: &str, last: &str) -> bool {
    ts_order(ts) > ts_order(last)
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
        assert_eq!(
            thread_link(
                "https://invented.slack.com/",
                "D0INVENTED",
                "1700000000.000100"
            ),
            "https://invented.slack.com/archives/D0INVENTED/p1700000000000100"
        );
    }
}
