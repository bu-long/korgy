//! UTC timestamps without a date crate.

use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds since the Unix epoch, now (0 if the clock is before 1970).
pub fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

/// `YYYY-MM-DD HH:MM` in UTC, for tables.
pub fn utc_minutes(secs: i64) -> String {
    let (y, mo, d, h, mi, _) = utc(secs);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}")
}

/// `YYYY-MM-DDTHH:MM:SSZ`, for structured output.
pub fn utc_rfc3339(secs: i64) -> String {
    let (y, mo, d, h, mi, s) = utc(secs);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")
}

/// Calendar date and time in UTC from Unix seconds (Howard Hinnant's
/// `civil_from_days`), to avoid a date crate for one function.
fn utc(secs: i64) -> (i64, i64, i64, i64, i64, i64) {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d, rem / 3600, rem % 3600 / 60, rem % 60)
}

/// `YYYY-MM-DD HH:MM:SS +0000` (`ls --time-style=full-iso`, in UTC).
pub fn utc_seconds(secs: i64) -> String {
    let (y, mo, d, h, mi, s) = utc(secs);
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02} +0000")
}

/// `YYYY-MM-DD`.
pub fn utc_date(secs: i64) -> String {
    let (y, mo, d, ..) = utc(secs);
    format!("{y:04}-{mo:02}-{d:02}")
}

/// `YYYYMMDDTHHMMSSZ`, for file names that sort chronologically.
pub fn utc_compact(secs: i64) -> String {
    let (y, mo, d, h, mi, s) = utc(secs);
    format!("{y:04}{mo:02}{d:02}T{h:02}{mi:02}{s:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(utc_rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc_rfc3339(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(utc_rfc3339(1_764_806_400 + 3_723), "2025-12-04T01:02:03Z");
        assert_eq!(utc_minutes(-1), "1969-12-31 23:59");
        assert_eq!(utc_compact(1_764_806_400 + 3_723), "20251204T010203Z");
        assert_eq!(
            utc_seconds(1_764_806_400 + 3_723),
            "2025-12-04 01:02:03 +0000"
        );
        assert_eq!(utc_date(1_764_806_400 + 3_723), "2025-12-04");
    }
}
