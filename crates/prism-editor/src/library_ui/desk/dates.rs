use super::DayNumber;
use chrono::{DateTime, NaiveDate, Utc};

pub(crate) fn exif_secs(taken: &str) -> Option<i64> {
    let n: Vec<u32> = taken
        .split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .take(6)
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    let [y, mo, d, h, mi, s] = n[..] else {
        return None;
    };
    let day = NaiveDate::from_ymd_opt(y.try_into().ok()?, mo, d).filter(|_| y >= 1900)?;
    Some(day.and_hms_opt(h, mi, s)?.and_utc().timestamp())
}

pub(super) fn day_label(day: DayNumber) -> String {
    shown(day.first_second(), "%-d %B %Y")
}

pub(super) fn when_label(secs: i64) -> String {
    shown(secs, "%-d %b %Y, %H:%M")
}

fn shown(secs: i64, format: &str) -> String {
    let at: DateTime<Utc> = DateTime::from_timestamp(secs, 0).unwrap_or_default();
    at.format(format).to_string()
}
