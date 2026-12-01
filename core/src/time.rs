//! Dates of the proleptic Gregorian calendar from seconds since the Unix epoch, by Howard
//! Hinnant's `civil_from_days` and `days_from_civil`: the one copy the core, the front end,
//! the bench and the packages share. The local time zone is [`crate::local_time`]'s.

use crate::LocalTime;

/// The date (year, month 1 to 12, day 1 to 31) of the day `days` after 1970-01-01.
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

/// The days from 1970-01-01 to the date `year`-`month`-`day` (month 1 to 12), the inverse
/// of [`civil_from_days`].
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let (month, day) = (i64::from(month), i64::from(day));
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `secs` after the epoch as a date and time of day in UTC.
pub fn utc_time(secs: i64) -> LocalTime {
    let (year, month, day) = civil_from_days(secs.div_euclid(86_400));
    let of_day = secs.rem_euclid(86_400);
    LocalTime {
        year: i32::try_from(year).unwrap_or(if year < 0 { i32::MIN } else { i32::MAX }),
        month: month as u8,
        day: day as u8,
        hour: (of_day / 3_600) as u8,
        minute: (of_day % 3_600 / 60) as u8,
    }
}

/// `YYYY-MM-DD` of the day `secs` after the epoch, in UTC.
pub fn utc_date(secs: i64) -> String {
    let (year, month, day) = civil_from_days(secs.div_euclid(86_400));
    format!("{year:04}-{month:02}-{day:02}")
}

/// `secs` after the epoch in UTC as `YYYY-MM-DDThh:mm:ssZ`.
pub fn utc_date_time(secs: i64) -> String {
    let rest = secs.rem_euclid(86_400);
    format!(
        "{}T{:02}:{:02}:{:02}Z",
        utc_date(secs),
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

/// The date `secs` after the epoch in the local time zone, UTC's if the C library cannot
/// convert it ([`crate::local_time`]).
pub fn local_date(secs: i64) -> (i64, u32, u32) {
    match crate::local_time(secs) {
        Some(t) => (i64::from(t.year), u32::from(t.month), u32::from(t.day)),
        None => civil_from_days(secs.div_euclid(86_400)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_and_dates_go_both_ways() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
        for days in (-800_000..800_000).step_by(997) {
            let (y, m, d) = civil_from_days(days);
            assert_eq!(days_from_civil(y, m, d), days);
        }
    }

    #[test]
    fn utc_times_are_written_as_iso_dates() {
        assert_eq!(utc_date(1_700_000_000), "2023-11-14");
        assert_eq!(utc_date_time(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(utc_date_time(-1), "1969-12-31T23:59:59Z");
        let t = utc_time(1_700_000_000);
        assert_eq!(
            (t.year, t.month, t.day, t.hour, t.minute),
            (2023, 11, 14, 22, 13)
        );
    }
}
