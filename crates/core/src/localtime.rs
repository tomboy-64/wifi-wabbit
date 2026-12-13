//! The wall clock of the user's time zone, in one place: the rest of the program asks for the
//! parts of a local time or a ready-made text and never learns which crate has the answer.
//!
//! The time zone is the system's (`TZ` and `/etc/localtime` on Linux, the system setting on
//! Windows, the system property on Android); it is looked up again every few minutes, so a change
//! of the zone – or of summer time – shows without a restart.

use std::time::SystemTime;

use jiff::Timestamp;
use jiff::tz::TimeZone;

/// A moment in local time, to the second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalTime {
    pub year: i16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl LocalTime {
    /// Unix time in milliseconds; `None` for a time no calendar has.
    pub fn from_millis(ms: i64) -> Option<Self> {
        Self::at(Timestamp::from_millisecond(ms).ok()?)
    }

    pub fn from_system_time(t: SystemTime) -> Option<Self> {
        Self::at(Timestamp::try_from(t).ok()?)
    }

    pub fn now() -> Option<Self> {
        Self::from_system_time(SystemTime::now())
    }

    fn at(ts: Timestamp) -> Option<Self> {
        let dt = TimeZone::system().to_datetime(ts);
        Some(Self {
            year: dt.year(),
            month: u8::try_from(dt.month()).ok()?,
            day: u8::try_from(dt.day()).ok()?,
            hour: u8::try_from(dt.hour()).ok()?,
            minute: u8::try_from(dt.minute()).ok()?,
            second: u8::try_from(dt.second()).ok()?,
        })
    }

    pub fn same_day(&self, other: &Self) -> bool {
        (self.year, self.month, self.day) == (other.year, other.month, other.day)
    }

    /// `11:52:04`
    pub fn time(&self) -> String {
        format!("{:02}:{:02}:{:02}", self.hour, self.minute, self.second)
    }

    /// `2026-12-10 11:52:04`
    pub fn date_time(&self) -> String {
        format!(
            "{:04}-{:02}-{:02} {}",
            self.year,
            self.month,
            self.day,
            self.time()
        )
    }

    /// `20261210_115204`, the form of file and folder names.
    pub fn stamp(&self) -> String {
        format!(
            "{:04}{:02}{:02}_{:02}{:02}{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }
}

/// The stamp of file and folder names for now (`20261210_115204`).
pub fn stamp_now() -> String {
    LocalTime::now().map_or_else(|| "00000000_000000".into(), |t| t.stamp())
}

/// Unix time in milliseconds of a local date and time – for tests, which need a moment whose
/// local text they know whatever zone the machine is in.
#[cfg(test)]
pub fn millis_of(year: i16, month: i8, day: i8, hour: i8, minute: i8, second: i8) -> i64 {
    TimeZone::system()
        .to_timestamp(jiff::civil::date(year, month, day).at(hour, minute, second, 0))
        .expect("a local time that exists")
        .as_millisecond()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_local_time_is_read_back_as_it_was_made() {
        let ms = millis_of(2026, 12, 10, 11, 52, 4);
        let t = LocalTime::from_millis(ms).unwrap();
        assert_eq!(
            (t.year, t.month, t.day, t.hour, t.minute, t.second),
            (2026, 12, 10, 11, 52, 4)
        );
        assert_eq!(t.time(), "11:52:04");
        assert_eq!(t.date_time(), "2026-12-10 11:52:04");
        assert_eq!(t.stamp(), "20261210_115204");
    }

    #[test]
    fn single_digits_are_padded() {
        let t = LocalTime::from_millis(millis_of(2026, 1, 2, 3, 4, 5)).unwrap();
        assert_eq!(t.date_time(), "2026-01-02 03:04:05");
        assert_eq!(t.stamp(), "20260102_030405");
    }

    #[test]
    fn the_same_day_is_a_matter_of_local_midnight() {
        let at = |h, m, s| LocalTime::from_millis(millis_of(2026, 12, 10, h, m, s)).unwrap();
        assert!(at(0, 0, 0).same_day(&at(23, 59, 59)));
        let next = LocalTime::from_millis(millis_of(2026, 12, 11, 0, 0, 0)).unwrap();
        assert!(!at(23, 59, 59).same_day(&next));
    }

    #[test]
    fn a_time_no_calendar_has_gives_none_and_now_works() {
        assert_eq!(LocalTime::from_millis(i64::MAX), None);
        assert_eq!(LocalTime::from_millis(i64::MIN), None);
        assert!(LocalTime::now().is_some());
        let s = stamp_now();
        assert_eq!(s.len(), 15);
        assert!(s.as_bytes()[8] == b'_' && s.bytes().filter(u8::is_ascii_digit).count() == 14);
    }
}
