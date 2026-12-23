//! The dates of the date picker, and their French Republican dates.
use alloc::string::String;

/// The first decade of the picker: the Republican calendar starts in 1792.
pub const FIRST_DECADE: u32 = 179;
/// The last decade is 2290. A roller accepts at most 64 options.
pub const DECADE_COUNT: u32 = 51;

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

    /// The day of the picker rollers: day, month, decade and last digit of the
    /// year. A day after the end of the month becomes its last day.
    pub fn from_rollers([day, month, decade, digit]: [u32; 4]) -> Self {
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

    pub fn rollers(self) -> [u32; 4] {
        [
            self.day - 1,
            self.month - 1,
            self.year / 10 - FIRST_DECADE,
            self.year % 10,
        ]
    }

    /// Noon of the day, in seconds since 1970 without a time zone.
    pub fn noon(self) -> i64 {
        let years = i64::from(self.year) - 1;
        let leap_days = years / 4 - years / 100 + years / 400;
        let first_of_january = years * 365 + leap_days - 719_162;
        let days_before_month = (1..self.month)
            .map(|month| {
                let last = Self::from_rollers([
                    30,
                    month - 1,
                    self.year / 10 - FIRST_DECADE,
                    self.year % 10,
                ]);
                i64::from(last.day)
            })
            .sum::<i64>();
        (first_of_january + days_before_month + i64::from(self.day) - 1) * 86_400 + 43_200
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
            let date = calendrier::Date::from_gregorian(
                self.year.into(),
                self.month.into(),
                self.day.into(),
            )?;
            if date.year() < 1 {
                return None;
            }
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
                (1..=Day::from_rollers(rollers).day).map(move |day| Day {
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
            assert_eq!(Day::from_rollers(day.rollers()), day);
            assert_eq!(Day::from_local_seconds(day.noon()), Some(day));
            assert!(noon.is_none_or(|noon| noon + 86_400 == day.noon()));
            noon = Some(day.noon());
        }
        assert_eq!(Day::from_local_seconds(noon.unwrap() + 86_400), None);
    }

    #[test]
    fn a_day_after_the_end_of_the_month_becomes_the_last_day() {
        let february =
            |year: u32| Day::from_rollers([30, 1, year / 10 - FIRST_DECADE, year % 10]).day;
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

    #[cfg(not(feature = "republican_calendar"))]
    #[test]
    fn no_republican_date_without_the_feature() {
        assert!(every_day().all(|day| day.republican(true).is_none()));
    }
}
