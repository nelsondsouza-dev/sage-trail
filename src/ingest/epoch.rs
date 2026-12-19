/// Parse a timestamp string or numeric epoch into milliseconds.
pub(crate) fn parse_time_ms(raw: &str) -> Option<i64> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(text) {
        return Some(parsed.timestamp_millis());
    }
    if let Ok(parsed) = chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S") {
        return Some(parsed.and_utc().timestamp_millis());
    }
    if let Ok(parsed) = chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S") {
        return Some(parsed.and_utc().timestamp_millis());
    }
    text.parse::<f64>().ok().map(normalize_epoch)
}

/// Normalize an epoch in seconds, milliseconds, microseconds, or nanoseconds to milliseconds.
pub(crate) fn normalize_epoch(value: f64) -> i64 {
    if !value.is_finite() {
        return 0;
    }
    let magnitude = value.abs();
    if magnitude >= 1.0e17 {
        (value / 1.0e6).round() as i64
    } else if magnitude >= 1.0e14 {
        (value / 1.0e3).round() as i64
    } else if magnitude >= 1.0e11 {
        value.round() as i64
    } else {
        (value * 1000.0).round() as i64
    }
}
