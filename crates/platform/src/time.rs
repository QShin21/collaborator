//! Local-time formatting for output a person reads.

use chrono::{Local, TimeZone};

/// `12:04` in the machine's local time zone.
pub fn local_hm(unix_ms: i64) -> String {
    match Local.timestamp_millis_opt(unix_ms).single() {
        Some(t) => t.format("%H:%M").to_string(),
        None => String::new(),
    }
}

/// `2026-12-16 12:04:31` in the machine's local time zone.
pub fn local_datetime(unix_ms: i64) -> String {
    match Local.timestamp_millis_opt(unix_ms).single() {
        Some(t) => t.format("%Y-%m-%d %H:%M:%S").to_string(),
        None => String::new(),
    }
}

/// The local calendar day of a timestamp as `2026-12-16`. Daily budgets reset on this boundary.
pub fn local_day(unix_ms: i64) -> String {
    match Local.timestamp_millis_opt(unix_ms).single() {
        Some(t) => t.format("%Y-%m-%d").to_string(),
        None => String::new(),
    }
}

/// The Unix time in milliseconds at which the local calendar day of `unix_ms` began.
pub fn local_day_start_ms(unix_ms: i64) -> i64 {
    use chrono::Timelike;
    match Local.timestamp_millis_opt(unix_ms).single() {
        Some(t) => unix_ms - i64::from(t.num_seconds_from_midnight()) * 1000 - i64::from(t.timestamp_subsec_millis()),
        None => unix_ms - unix_ms.rem_euclid(86_400_000),
    }
}

/// How long ago, in the words used by `doctor`: `刚刚`, `3 分钟前`, `2 小时前`, `5 天前`.
pub fn ago(now_ms: i64, then_ms: i64) -> String {
    let secs = (now_ms - then_ms).max(0) / 1000;
    match secs {
        0..=59 => "刚刚".to_string(),
        60..=3599 => format!("{} 分钟前", secs / 60),
        3600..=86_399 => format!("{} 小时前", secs / 3600),
        _ => format!("{} 天前", secs / 86_400),
    }
}

/// A duration in the words used by `doctor`: `已运行 3 小时`.
pub fn duration_words(ms: i64) -> String {
    let secs = ms.max(0) / 1000;
    match secs {
        0..=59 => format!("{secs} 秒"),
        60..=3599 => format!("{} 分钟", secs / 60),
        3600..=86_399 => format!("{} 小时", secs / 3600),
        _ => format!("{} 天", secs / 86_400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_times_use_the_largest_fitting_unit() {
        let now = 10_000_000_000;
        assert_eq!(ago(now, now - 5_000), "刚刚");
        assert_eq!(ago(now, now - 180_000), "3 分钟前");
        assert_eq!(ago(now, now - 2 * 3_600_000), "2 小时前");
        assert_eq!(ago(now, now - 5 * 86_400_000), "5 天前");
        assert_eq!(ago(now, now + 9_000), "刚刚", "a clock that went backwards is not an error");
        assert_eq!(duration_words(3 * 3_600_000 + 5), "3 小时");
        assert_eq!(duration_words(42_000), "42 秒");
    }

    #[test]
    fn local_formats_have_the_expected_shape() {
        let hm = local_hm(1_797_422_671_000);
        assert_eq!(hm.len(), 5);
        assert_eq!(&hm[2..3], ":");
        assert_eq!(local_day(1_797_422_671_000).len(), 10);
        assert_eq!(local_datetime(1_797_422_671_000).len(), 19);
    }
}
