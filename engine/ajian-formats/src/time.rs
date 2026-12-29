//! Dates as files write them: EXIF, PDF, XML and the QuickTime clock.

/// The dates that are believed: 1990-01-01 up to, not including, 2038-01-01.
/// Clocks that were never set say 1904, 1970 or 1980, and damaged fields say
/// anything. The range is fixed, so the same file always gives the same answer.
const BELIEVED: std::ops::Range<i64> = 631_152_000..2_145_916_800;

const DAY: i64 = 86_400;

/// A date and time as a file records it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    /// What the clock showed, in seconds since 1970-01-01 00:00:00 on that
    /// same clock. This is UTC only when `offset` is zero.
    pub seconds: i64,
    /// Thousandths of a second, when recorded.
    pub millis: Option<u16>,
    /// How many minutes the clock was ahead of UTC, when recorded.
    pub offset: Option<i16>,
    /// Only the day is recorded. `seconds` is its start, which stands for no
    /// time of day.
    pub day_only: bool,
}

impl Stamp {
    /// A time with nothing known about its zone. `None` when it is not
    /// believable.
    pub(crate) fn new(seconds: i64) -> Option<Self> {
        BELIEVED.contains(&seconds).then_some(Self {
            seconds,
            millis: None,
            offset: None,
            day_only: false,
        })
    }

    /// Reads year, month, day, hour, minute and second, with or without one
    /// separator between them, then a fraction and an offset when they are
    /// there. That is `2024:08:17 14:03:22` in EXIF, `20240817140322+07'00'`
    /// in PDF and `2024-08-17T07:03:22Z` in XML.
    pub(crate) fn parse(text: &[u8]) -> Option<Self> {
        let (year, mut rest) = digits(text, 4)?;
        let mut fields = [0i64; 5];
        for field in &mut fields {
            if let [b':' | b'-' | b'T' | b' ', after @ ..] = rest {
                rest = after;
            }
            (*field, rest) = digits(rest, 2)?;
        }
        let mut stamp = Self::new(seconds(year, fields)?)?;
        if let [b'.', fraction @ ..] = rest {
            stamp.millis = millis(fraction);
            let end = fraction.iter().position(|b| !b.is_ascii_digit());
            rest = fraction.get(end.unwrap_or(fraction.len())..)?;
        }
        stamp.offset = offset(rest);
        Some(stamp)
    }

    /// Reads a date that stops before the seconds, as PDF allows:
    /// `20240817`, or with an hour, or with an hour and a minute. Only the
    /// day is kept, because the rest is no whole time.
    pub(crate) fn parse_day(text: &[u8]) -> Option<Self> {
        let count = text.iter().take_while(|b| b.is_ascii_digit()).count();
        if !matches!(count, 8 | 10 | 12) {
            return None;
        }
        let mut whole = [b'0'; 14];
        for (slot, digit) in whole.iter_mut().zip(text.iter().take(count)) {
            *slot = *digit;
        }
        let seconds = Self::parse(&whole)?.seconds;
        Some(Self {
            seconds: seconds.div_euclid(DAY).checked_mul(DAY)?,
            millis: None,
            offset: None,
            day_only: true,
        })
    }

    /// The clock's year, month, day, hour, minute and second.
    #[must_use]
    pub fn civil(&self) -> [i64; 6] {
        let in_day = self.seconds.rem_euclid(DAY);
        let [year, month, day] = date(self.seconds.div_euclid(DAY));
        let part = |unit: i64, size: i64| {
            let whole = in_day.checked_div(unit).unwrap_or(0);
            whole.checked_rem(size).unwrap_or(0)
        };
        [year, month, day, part(3600, 24), part(60, 60), part(1, 60)]
    }
}

/// A number of exactly `count` digits, and what follows it.
fn digits(text: &[u8], count: usize) -> Option<(i64, &[u8])> {
    let (number, rest) = text.split_at_checked(count)?;
    let value = number.iter().try_fold(0i64, |n, b| {
        let digit = b.is_ascii_digit().then(|| b.wrapping_sub(b'0'))?;
        n.checked_mul(10)?.checked_add(i64::from(digit))
    })?;
    Some((value, rest))
}

/// The digits after a decimal point as thousandths.
pub(crate) fn millis(fraction: &[u8]) -> Option<u16> {
    let count = fraction.iter().take_while(|b| b.is_ascii_digit()).count();
    let mut padded = [b'0'; 3];
    for (slot, digit) in padded.iter_mut().zip(fraction.iter().take(count)) {
        *slot = *digit;
    }
    let (value, _) = digits(&padded, 3)?;
    u16::try_from(value).ok().filter(|_| count > 0)
}

/// `Z`, `+07:00` or `+07'00'` in minutes ahead of UTC.
pub(crate) fn offset(text: &[u8]) -> Option<i16> {
    let (sign, rest) = text.split_first()?;
    let sign = match sign {
        b'Z' => return Some(0),
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let (hours, rest) = digits(rest, 2)?;
    let rest = match rest {
        [b':' | b'\'', after @ ..] => after,
        _ => rest,
    };
    let minutes = digits(rest, 2).map_or(0, |(minutes, _)| minutes);
    let total = hours.checked_mul(60)?.checked_add(minutes)?;
    // The clocks furthest ahead are on UTC+14.
    let total = (minutes < 60 && total <= 14 * 60).then_some(total)?;
    i16::try_from(total.checked_mul(sign)?).ok()
}

/// The seconds from 1970 to a date and a time of day. `None` for a day or a
/// time that does not exist.
fn seconds(year: i64, [month, day, hour, minute, second]: [i64; 5]) -> Option<i64> {
    let sane = (1..=12).contains(&month) && hour < 24 && minute < 60 && second <= 60;
    let days = sane.then(|| days(year, month, day))??;
    // A 31 February would come back as a day in March.
    if date(days) != [year, month, day] {
        return None;
    }
    let time = hour.checked_mul(3600)?;
    let time = time.checked_add(minute.checked_mul(60)?)?;
    days.checked_mul(DAY)?
        .checked_add(time)?
        .checked_add(second)
}

/// Days from 1970-01-01 to a date in the Gregorian calendar.
fn days(year: i64, month: i64, day: i64) -> Option<i64> {
    // Count years from March, so that the leap day is the last day of a year.
    let year = year.checked_sub(i64::from(month <= 2))?;
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let month_from_march = month.checked_add(9)?.checked_rem(12)?;
    let day_of_year = month_from_march
        .checked_mul(153)?
        .checked_add(2)?
        .checked_div(5)?
        .checked_add(day)?
        .checked_sub(1)?;
    let day_of_era = year_of_era
        .checked_mul(365)?
        .checked_add(year_of_era.checked_div(4)?)?
        .checked_sub(year_of_era.checked_div(100)?)?
        .checked_add(day_of_year)?;
    era.checked_mul(146_097)?
        .checked_add(day_of_era)?
        .checked_sub(719_468)
}

/// The date that many days after 1970-01-01: the reverse of [`days`].
///
/// Only called with days of the years 0 to 9999, far from any overflow.
#[allow(clippy::arithmetic_side_effects)]
fn date(days: i64) -> [i64; 3] {
    let days = days.clamp(-1_000_000, 3_000_000) + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = (month_from_march + 2) % 12 + 1;
    [year_of_era + era * 400 + i64::from(month <= 2), month, day]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(seconds: i64, millis: Option<u16>, offset: Option<i16>) -> Option<Stamp> {
        Some(Stamp {
            seconds,
            millis,
            offset,
            day_only: false,
        })
    }

    #[test]
    fn a_date_that_stops_early_is_a_day() {
        let day = Some(Stamp {
            seconds: 1_723_852_800,
            millis: None,
            offset: None,
            day_only: true,
        });
        for text in [
            &b"20240817"[..],
            b"2024081714",
            b"202408171403",
            b"20240817+07'00'",
        ] {
            assert_eq!(Stamp::parse_day(text), day, "{text:?}");
        }
        for text in [
            &b""[..],
            b"2024",
            b"202408",
            b"20240230",
            b"2024081725",
            b"202408171460",
            b"2024081714032",
            b"20240817140322",
            b"19700101",
        ] {
            assert_eq!(Stamp::parse_day(text), None, "{text:?}");
        }
    }

    #[test]
    fn every_day_goes_there_and_back() {
        for day in -719_000..100_000 {
            let [year, month, of_month] = date(day);
            assert_eq!(days(year, month, of_month), Some(day));
        }
        assert_eq!(date(0), [1970, 1, 1]);
        assert_eq!(date(11_016), [2000, 2, 29]);
    }

    #[test]
    fn the_same_moment_in_every_spelling() {
        let at = 1_723_903_402;
        assert_eq!(Stamp::parse(b"2024:08:17 14:03:22"), stamp(at, None, None));
        assert_eq!(
            Stamp::parse(b"20240817140322+07'00'"),
            stamp(at, None, Some(420))
        );
        assert_eq!(
            Stamp::parse(b"20240817140322-0330"),
            stamp(at, None, Some(-210))
        );
        assert_eq!(
            Stamp::parse(b"2024-08-17T14:03:22.4567Z"),
            stamp(at, Some(456), Some(0))
        );
        let clock = Stamp::parse(b"2024-08-17T14:03:22").unwrap().civil();
        assert_eq!(clock, [2024, 8, 17, 14, 3, 22]);
    }

    #[test]
    fn times_no_clock_can_have_are_no_dates() {
        for text in [
            &b"0000:00:00 00:00:00"[..],
            b"    :  :     :  :  ",
            b"1904-01-01T00:00:00Z",
            b"1970:01:01 00:00:00",
            b"1989:12:31 23:59:59",
            b"2038:01:01 00:00:00",
            b"9999-12-31T23:59:59Z",
            b"2024:13:01 00:00:00",
            b"2023:02:29 00:00:00",
            b"2024:01:00 00:00:00",
            b"2024:01:01 25:00:00",
            b"2024:01:01 00:60:00",
            b"2024:01:01",
            b"2024",
            b"",
        ] {
            assert_eq!(Stamp::parse(text), None, "{text:?}");
        }
        assert!(Stamp::parse(b"1990:01:01 00:00:00").is_some());
        assert!(Stamp::parse(b"2037:12:31 23:59:59").is_some());
    }

    #[test]
    fn offsets_and_fractions_that_make_no_sense_are_left_out() {
        for text in [
            &b""[..],
            b"+",
            b"+7",
            b"+15:00",
            b"-99:00",
            b"+07:60",
            b"x07:00",
        ] {
            assert_eq!(offset(text), None, "{text:?}");
        }
        assert_eq!(offset(b"+07"), Some(420));
        assert_eq!(millis(b"5"), Some(500));
        assert_eq!(millis(b"45 9"), Some(450));
        assert_eq!(millis(b"007999"), Some(7));
        assert_eq!(millis(b" "), None);
    }
}
