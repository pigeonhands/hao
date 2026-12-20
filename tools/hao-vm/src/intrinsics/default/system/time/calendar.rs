//! The proleptic Gregorian calendar `DateTime` counts in: days since
//! 0001-01-01 to and from year, month and day.

pub(super) const TICKS_PER_MILLISECOND: i64 = 10_000;
pub(super) const TICKS_PER_SECOND: i64 = TICKS_PER_MILLISECOND * 1000;
pub(super) const TICKS_PER_MINUTE: i64 = TICKS_PER_SECOND * 60;
pub(super) const TICKS_PER_HOUR: i64 = TICKS_PER_MINUTE * 60;
pub(super) const TICKS_PER_DAY: i64 = TICKS_PER_HOUR * 24;
/// The last tick of 9999-12-31, `DateTime.MaxValue`.
pub(super) const MAX_TICKS: i64 = 3_155_378_975_999_999_999;
/// The days from 0001-01-01 to 10000-01-01.
pub(super) const DAYS_TO_10000: i64 = 3_652_059;

/// Whether `year` has a February 29th.
pub(super) fn is_leap_year(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// The days in `month` (1–12) of `year`.
pub(super) fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 if is_leap_year(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The days from 0001-01-01 to `year-month-day`, a valid date.
pub(super) fn days_from_date(year: i64, month: i64, day: i64) -> i64 {
    // Counted in years that start in March, so February's length is last.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let shifted_month = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    // 0000-03-01 is 306 days before 0001-01-01.
    era * 146_097 + day_of_era - 306
}

/// The year, month and day `days` after 0001-01-01.
pub(super) fn date_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 306;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_and_dates_round_trip() {
        assert_eq!(days_from_date(1, 1, 1), 0);
        assert_eq!(date_from_days(0), (1, 1, 1));
        // 2000-01-01, the default clock.
        assert_eq!(
            days_from_date(2000, 1, 1) * TICKS_PER_DAY,
            630_822_816_000_000_000
        );
        assert_eq!(date_from_days(DAYS_TO_10000 - 1), (9999, 12, 31));
        for days in (0..DAYS_TO_10000).step_by(97) {
            let (year, month, day) = date_from_days(days);
            assert_eq!(
                days_from_date(year, month, day),
                days,
                "{year}-{month}-{day}"
            );
        }
    }
}
