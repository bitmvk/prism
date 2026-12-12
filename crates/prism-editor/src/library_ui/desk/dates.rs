use super::DayNumber;

pub(super) const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

pub(super) fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub(super) fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (
        if m <= 2 {
            yoe + era * 400 + 1
        } else {
            yoe + era * 400
        },
        m,
        d,
    )
}

pub(crate) fn exif_secs(taken: &str) -> Option<i64> {
    let n: Vec<i64> = taken
        .split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .take(6)
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    let [y, mo, d, h, mi, s] = n[..] else {
        return None;
    };
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || y < 1900 {
        return None;
    }
    Some(DayNumber(days_from_civil(y, mo, d)).first_second() + h * 3600 + mi * 60 + s)
}

pub(super) fn day_label(day: DayNumber) -> String {
    let (y, m, d) = civil_from_days(day.0);
    format!("{d} {} {y}", MONTHS[(m - 1) as usize])
}

pub(super) fn when_label(secs: i64) -> String {
    let day = DayNumber::of(secs);
    let (y, m, d) = civil_from_days(day.0);
    let t = secs - day.first_second();
    format!(
        "{d} {} {y}, {:02}:{:02}",
        &MONTHS[(m - 1) as usize][..3],
        t / 3600,
        t % 3600 / 60
    )
}
