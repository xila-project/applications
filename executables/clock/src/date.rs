//! The dates of the date picker, and their French Republican dates.
//!
//! The rollers of the picker select a day by day, month, decade and last digit
//! of the year, in one of the two calendars. A `republican` argument selects
//! the calendar. It has an effect only with the `republican_calendar` feature.
use alloc::string::String;
use time_zone::DateTime;

/// The first decade of the picker: the Republican calendar starts in 1792.
pub const FIRST_DECADE: u32 = 179;
/// The last decade is 2290. A roller accepts at most 64 options.
pub const DECADE_COUNT: u32 = 51;
/// The decades of the Republican years, from 0. The last day of the range is in
/// the year 508.
pub const REPUBLICAN_DECADE_COUNT: u32 = 51;

/// A day of the Gregorian calendar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Day {
    pub year: u32,
    pub month: u32,
    pub day: u32,
}

impl Day {
    /// The day of local seconds since 1970, if the picker can show it.
    pub fn from_local_seconds(seconds: i64) -> Option<Self> {
        let utc = crate::zone_from_environment(None);
        let local = utc.from_utc(seconds).date_time;
        let year = u32::try_from(local.year).ok()?;
        (FIRST_DECADE..FIRST_DECADE + DECADE_COUNT)
            .contains(&(year / 10))
            .then_some(Self {
                year,
                month: local.month.into(),
                day: local.day.into(),
            })
    }

    /// The last day of the picker.
    #[cfg(feature = "republican_calendar")]
    const LAST: Self = Self {
        year: (FIRST_DECADE + DECADE_COUNT) * 10 - 1,
        month: 12,
        day: 31,
    };

    /// The day of the picker rollers. A day after the end of the month becomes
    /// its last day, and a day after the range becomes its last day.
    pub fn from_rollers([day, month, decade, digit]: [u32; 4], republican: bool) -> Self {
        #[cfg(feature = "republican_calendar")]
        if republican {
            let year = republican_year(decade, digit);
            let month = month.min(12) + 1;
            let day = (day + 1).min(republican_month_length(year, month));
            return calendrier::Date::try_from_ymd(year.into(), month.into(), day.into())
                .map(|date| date.to_gregorian())
                .filter(|(year, ..)| *year <= i64::from(Self::LAST.year))
                .map_or(Self::LAST, |(year, month, day)| Self {
                    year: year as u32,
                    month: month as u32,
                    day: day as u32,
                });
        }
        let _ = republican;
        let year = (FIRST_DECADE + decade.min(DECADE_COUNT - 1)) * 10 + digit.min(9);
        let month = month.min(11) + 1;
        let last = match month {
            2 if year.is_multiple_of(4)
                && (!year.is_multiple_of(100) || year.is_multiple_of(400)) =>
            {
                29
            }
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        Self {
            year,
            month,
            day: (day + 1).min(last),
        }
    }

    /// The rollers of the day. The Republican rollers cannot show a day before
    /// the Republic: they show its first day.
    pub fn rollers(self, republican: bool) -> [u32; 4] {
        #[cfg(feature = "republican_calendar")]
        if republican {
            return self.republican_parts().map_or([0, 0, 0, 1], |date| {
                let year = date.year() as u32;
                [
                    date.day() as u32 - 1,
                    date.num_month0() as u32,
                    year / 10,
                    year % 10,
                ]
            });
        }
        let _ = republican;
        [
            self.day - 1,
            self.month - 1,
            self.year / 10 - FIRST_DECADE,
            self.year % 10,
        ]
    }

    /// The number of options of the day roller, for the month and year of the
    /// rollers. The Gregorian list keeps 31 days; the Republican list has 30
    /// days, or the 5 or 6 complementary days of the thirteenth month.
    pub fn day_options(rollers: [u32; 4], republican: bool) -> u32 {
        #[cfg(feature = "republican_calendar")]
        if republican {
            let [_, month, decade, digit] = rollers;
            return republican_month_length(republican_year(decade, digit), month.min(12) + 1);
        }
        let _ = (rollers, republican);
        31
    }

    #[cfg(feature = "republican_calendar")]
    fn republican_parts(self) -> Option<calendrier::Date> {
        calendrier::Date::from_gregorian(self.year.into(), self.month.into(), self.day.into())
            .filter(|date| date.year() >= 1)
    }

    /// Noon of the day, in seconds since 1970 without a time zone.
    pub fn noon(self) -> i64 {
        crate::zone_from_environment(None)
            .to_utc(DateTime {
                year: self.year.into(),
                month: self.month as u8,
                day: self.day as u8,
                hour: 12,
                minute: 0,
                second: 0,
            })
            .earliest()
            .unwrap_or(0)
    }

    /// The Republican date with the name of the day, for example
    /// `2 Nivôse 235, Houille`. `None` before the first day of the Republic,
    /// and without the `republican_calendar` feature.
    ///
    /// The names are French in all languages. Only the fonts of French builds
    /// have all their letters, so `accents` keeps or removes the accents.
    pub fn republican(self, accents: bool) -> Option<String> {
        #[cfg(feature = "republican_calendar")]
        {
            use core::fmt::Write;
            let date = self.republican_parts()?;
            let mut text = String::new();
            write!(
                text,
                "{} {} {}, {}",
                date.day(),
                date.month().name(),
                date.year(),
                date.day_name()
            )
            .ok()?;
            Some(if accents {
                text
            } else {
                without_accents(&text)
            })
        }
        #[cfg(not(feature = "republican_calendar"))]
        {
            let _ = accents;
            None
        }
    }
}

/// The names of the thirteen Republican months, or none without the
/// `republican_calendar` feature.
pub fn republican_months(accents: bool) -> impl Iterator<Item = String> {
    #[cfg(feature = "republican_calendar")]
    {
        (0..13).map(move |month| {
            let name = calendrier::Month::from_num0(month).name();
            if accents {
                name.into()
            } else {
                without_accents(name)
            }
        })
    }
    #[cfg(not(feature = "republican_calendar"))]
    {
        let _ = accents;
        core::iter::empty()
    }
}

#[cfg(feature = "republican_calendar")]
fn republican_year(decade: u32, digit: u32) -> u32 {
    (decade.min(REPUBLICAN_DECADE_COUNT - 1) * 10 + digit.min(9)).max(1)
}

#[cfg(feature = "republican_calendar")]
fn republican_month_length(year: u32, month: u32) -> u32 {
    if month == 13 {
        calendrier::get_day_count(year.into()) as u32 - 360
    } else {
        30
    }
}

#[cfg(feature = "republican_calendar")]
fn without_accents(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    for letter in text.chars() {
        match letter {
            'œ' => plain.push('o'),
            'Œ' => plain.push('O'),
            _ => {}
        }
        plain.push(match letter {
            'à' | 'â' => 'a',
            'Â' => 'A',
            'ç' => 'c',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'É' => 'E',
            'î' | 'ï' => 'i',
            'ô' => 'o',
            'û' => 'u',
            '’' => '\'',
            'œ' | 'Œ' => 'e',
            other => other,
        });
    }
    plain
}

#[cfg(test)]
mod tests {
    use super::*;

    fn every_day() -> impl Iterator<Item = Day> {
        (1790..2300).flat_map(|year| {
            (0..12).flat_map(move |month| {
                let rollers = [30, month, year / 10 - FIRST_DECADE, year % 10];
                (1..=Day::from_rollers(rollers, false).day).map(move |day| Day {
                    year,
                    month: month + 1,
                    day,
                })
            })
        })
    }

    #[test]
    fn every_day_of_the_picker_follows_the_previous_one() {
        let mut noon = None;
        for day in every_day() {
            assert_eq!(Day::from_rollers(day.rollers(false), false), day);
            assert_eq!(Day::from_local_seconds(day.noon()), Some(day));
            assert!(noon.is_none_or(|noon| noon + 86_400 == day.noon()));
            noon = Some(day.noon());
        }
        assert_eq!(Day::from_local_seconds(noon.unwrap() + 86_400), None);
    }

    #[test]
    fn a_day_after_the_end_of_the_month_becomes_the_last_day() {
        let february =
            |year: u32| Day::from_rollers([30, 1, year / 10 - FIRST_DECADE, year % 10], false).day;
        assert_eq!([2000, 2023, 2024, 2100].map(february), [29, 28, 29, 28]);
    }

    #[cfg(feature = "republican_calendar")]
    #[test]
    fn republican_dates_and_letters() {
        let text = |year, month, day, accents| Day { year, month, day }.republican(accents);
        assert_eq!(text(1792, 9, 21, true), None);
        assert_eq!(
            text(1792, 9, 22, true).as_deref(),
            Some("1 Vendémiaire 1, Raisin")
        );
        assert_eq!(
            text(2026, 12, 23, false).as_deref(),
            Some("2 Nivose 235, Houille")
        );
        for day in every_day().filter_map(|day| day.republican(false)) {
            assert!(day.is_ascii(), "{day}");
        }
    }

    #[cfg(feature = "republican_calendar")]
    fn day(year: u32, month: u32, day: u32) -> Day {
        Day { year, month, day }
    }

    #[cfg(feature = "republican_calendar")]
    #[test]
    fn republican_rollers_convert_in_both_directions() {
        // 2 Nivose 235 is 23 December 2026.
        let rollers = day(2026, 12, 23).rollers(true);
        assert_eq!(rollers, [1, 3, 23, 5]);
        assert_eq!(Day::from_rollers(rollers, true), day(2026, 12, 23));
        for gregorian in every_day().filter(|day| day.republican(false).is_some()) {
            let rollers = gregorian.rollers(true);
            assert!(
                rollers[0] < Day::day_options(rollers, true),
                "{gregorian:?}"
            );
            assert_eq!(Day::from_rollers(rollers, true), gregorian);
        }
    }

    #[cfg(feature = "republican_calendar")]
    #[test]
    fn complementary_days_and_a_sextile_year() {
        // The thirteenth month has 5 days, or 6 days in a sextile year.
        assert_eq!(Day::day_options([0, 12, 0, 2], true), 5);
        assert_eq!(Day::day_options([0, 12, 0, 3], true), 6);
        assert_eq!(Day::day_options([0, 11, 0, 3], true), 30);
        assert_eq!(Day::day_options([0, 1, 23, 3], false), 31);
        // The year III ended with the sixth complementary day.
        assert_eq!(Day::from_rollers([5, 12, 0, 3], true), day(1795, 9, 22));
        assert_eq!(Day::from_rollers([0, 0, 0, 4], true), day(1795, 9, 23));
        // A day after the end of the month becomes its last day.
        assert_eq!(Day::from_rollers([29, 12, 0, 2], true), day(1794, 9, 21));
        assert_eq!(day(1794, 9, 21).rollers(true), [4, 12, 0, 2]);
    }

    #[cfg(feature = "republican_calendar")]
    #[test]
    fn republican_rollers_at_the_ends_of_the_range() {
        // The Republic started after the first day of the picker.
        assert_eq!(day(1790, 1, 1).rollers(true), [0, 0, 0, 1]);
        assert_eq!(Day::from_rollers([0, 0, 0, 1], true), day(1792, 9, 22));
        // Year 0 does not exist.
        assert_eq!(Day::from_rollers([0, 0, 0, 0], true), day(1792, 9, 22));
        let rollers = day(2299, 12, 31).rollers(true);
        assert_eq!(&rollers[2..], [50, 8]);
        assert_eq!(Day::from_rollers(rollers, true), day(2299, 12, 31));
        assert_eq!(Day::from_rollers([0, 6, 50, 8], true), day(2299, 12, 31));
        assert_eq!(Day::from_rollers([29, 12, 50, 9], true), day(2299, 12, 31));
    }

    #[cfg(not(feature = "republican_calendar"))]
    #[test]
    fn no_republican_date_without_the_feature() {
        assert!(every_day().all(|day| day.republican(true).is_none()));
    }
}
