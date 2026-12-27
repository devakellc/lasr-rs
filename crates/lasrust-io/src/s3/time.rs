//! The two forms of time that S3 access uses: the date of a signature,
//! `20130524T000000Z`, and the expiration of temporary credentials, ISO 8601.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The last second of the year 9999, past which neither form is defined.
#[cfg(any(feature = "remote", test))]
const LAST: u64 = 253_402_300_799;

/// The time of a signature in UTC, `YYYYMMDD'T'HHMMSS'Z'`, the fraction of a
/// second dropped. A time before 1970 is given as 1970, and one after 9999 as
/// the end of 9999: S3 refuses both, as it refuses any clock that is wrong.
#[cfg(any(feature = "remote", test))]
pub(super) fn amz_date(time: SystemTime) -> String {
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
        .min(LAST);
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    let (year, month, day) = civil(days);
    format!(
        "{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

/// Reads a time of ISO 8601 as the credential endpoints write it,
/// `2017-05-17T15:09:54Z`, with or without a fraction of a second, which is
/// dropped, in UTC or with an offset (`+02:00`). `None` for anything else, a
/// date that does not exist and a time before 1970 included.
pub(super) fn parse_iso8601(text: &str) -> Option<SystemTime> {
    let bytes = text.as_bytes();
    let number = |range: std::ops::Range<usize>| -> Option<u64> {
        bytes.get(range)?.iter().try_fold(0u64, |value, b| {
            b.is_ascii_digit().then(|| value * 10 + u64::from(b - b'0'))
        })
    };
    let is = |at: usize, expected: u8| bytes.get(at) == Some(&expected);
    if !(is(4, b'-') && is(7, b'-') && is(10, b'T') && is(13, b':') && is(16, b':')) {
        return None;
    }
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let last_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    // A leap second is written 60.
    if year < 1970 || day == 0 || day > last_day || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let mut at = 19;
    if is(at, b'.') {
        let digits = bytes[at + 1..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if digits == 0 {
            return None;
        }
        at += 1 + digits;
    }
    let local = days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second;
    let seconds = match bytes.get(at)? {
        b'Z' if bytes.len() == at + 1 => local,
        sign @ (b'+' | b'-') if bytes.len() == at + 6 && is(at + 3, b':') => {
            let (hours, minutes) = (number(at + 1..at + 3)?, number(at + 4..at + 6)?);
            if hours > 23 || minutes > 59 {
                return None;
            }
            let offset = hours * 3600 + minutes * 60;
            if *sign == b'+' {
                local.checked_sub(offset)?
            } else {
                local + offset
            }
        }
        _ => return None,
    };
    UNIX_EPOCH.checked_add(Duration::from_secs(seconds))
}

/// The year, month and day of a number of days since 1970-01-01, by Howard
/// Hinnant's `civil_from_days` ("chrono-Compatible Low-Level Date
/// Algorithms"), for days that are not negative.
#[cfg(any(feature = "remote", test))]
fn civil(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + u64::from(month <= 2), month, day)
}

/// The days from 1970-01-01 to a date that is not before it, by the same
/// author's `days_from_civil`.
fn days_from_civil(year: u64, month: u64, day: u64) -> u64 {
    let year = year - u64::from(month <= 2);
    let era = year / 400;
    let yoe = year % 400;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(seconds: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(seconds)
    }

    #[test]
    fn dates_of_signatures() {
        for (seconds, expected) in [
            (0, "19700101T000000Z"),
            (951_825_599, "20000229T115959Z"),
            (1_369_353_600, "20130524T000000Z"),
            (1_440_938_160, "20150830T123600Z"),
            (LAST, "99991231T235959Z"),
            (LAST + 1, "99991231T235959Z"),
        ] {
            assert_eq!(amz_date(at(seconds)), expected);
        }
        assert_eq!(
            amz_date(UNIX_EPOCH - Duration::from_secs(1)),
            "19700101T000000Z"
        );
    }

    #[test]
    fn expirations() {
        for (text, seconds) in [
            ("1970-01-01T00:00:00Z", 0),
            ("2015-08-30T12:36:00Z", 1_440_938_160),
            ("2015-08-30T12:36:00.123456Z", 1_440_938_160),
            ("2015-08-30T14:36:00+02:00", 1_440_938_160),
            ("2015-08-30T07:06:00-05:30", 1_440_938_160),
            ("2000-02-29T11:59:59Z", 951_825_599),
            ("9999-12-31T23:59:59Z", LAST),
        ] {
            assert_eq!(parse_iso8601(text), Some(at(seconds)), "{text}");
        }
        for text in [
            "",
            "token",
            "2015-08-30",
            "2015-08-30T12:36:00",
            "2015-08-30 12:36:00Z",
            "2015-08-30T12:36:00.Z",
            "2015-08-30T12:36:00Zx",
            "2015-08-30T12:36:00+0200",
            "2015-08-30T12:36:00+24:00",
            "2015-02-29T00:00:00Z",
            "2015-13-01T00:00:00Z",
            "2015-00-01T00:00:00Z",
            "2015-01-00T00:00:00Z",
            "2015-01-01T24:00:00Z",
            "2015-01-01T00:60:00Z",
            "1969-12-31T23:59:59Z",
            "1970-01-01T00:00:00+01:00",
            "+015-01-01T00:00:00Z",
            "2015-08-30T12:36:0\u{e9}Z",
        ] {
            assert_eq!(parse_iso8601(text), None, "{text}");
        }
    }

    /// Both forms agree on every day from 1970 to 2170.
    #[test]
    fn days_round_trip() {
        for day in 0..73_049 {
            let (year, month, date) = civil(day);
            assert_eq!(days_from_civil(year, month, date), day);
        }
    }
}
