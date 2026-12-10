//! Five-field cron, evaluated in an IANA time zone.
//!
//! The five fields are minute, hour, day of month, month, and day of week, in the
//! usual order. A field accepts `*`, a number, a range `a-b`, a step `*/n` or
//! `a-b/n`, and a comma-separated list of those. `7` and `0` both mean Sunday.
//!
//! The wall clock decides when a run is due, so the time zone matters twice:
//!
//! - A time that does not exist, because the clock jumped forward, is skipped.
//!   A run at 02:30 in a zone that loses 02:00 to 03:00 simply does not happen
//!   that day.
//! - A time that exists twice, because the clock fell back, runs once. The search
//!   starts strictly after the previous run, so the second 01:30 is not a second
//!   firing.
//!
//! A day-of-month and a day-of-week that are both restricted are combined with
//! "or", which is what `cron(8)` does and what a reader expects from
//! `0 0 1 * 1` — the first of the month and every Monday.

use aerie_core::{AerieError, Result};
use chrono::{DateTime, Datelike, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;

/// How far ahead the search looks before it gives up.
///
/// A schedule that fires once a year is still found. A schedule that can never
/// fire — `0 0 30 2 *` — is refused instead of searched for ever.
const HORIZON_DAYS: i64 = 366 * 8;

/// One parsed field.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Field {
    /// Every value the field can hold.
    Any,
    /// The values that are named, sorted and deduplicated.
    Values(Vec<u32>),
}

impl Field {
    /// Returns true when the value is in the field.
    fn matches(&self, value: u32) -> bool {
        match self {
            Self::Any => true,
            Self::Values(values) => values.binary_search(&value).is_ok(),
        }
    }
}

/// One parsed expression.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Cron {
    minute: Field,
    hour: Field,
    day_of_month: Field,
    month: Field,
    day_of_week: Field,
    /// True when the day-of-month field was not `*`.
    dom_restricted: bool,
    /// True when the day-of-week field was not `*`.
    dow_restricted: bool,
    /// The expression as the operator wrote it.
    text: String,
}

/// Parses a five-field expression.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a field count other than five, a value
/// outside its range, or a range that runs backwards.
pub fn parse(text: &str) -> Result<Cron> {
    let fields: Vec<&str> = text.split_whitespace().collect();
    if fields.len() != 5 {
        return Err(AerieError::Invalid(format!(
            "a cron expression has five fields (minute hour day-of-month month day-of-week), and \
             {text} has {}",
            fields.len()
        )));
    }
    let minute = field(fields[0], 0, 59, "minute")?;
    let hour = field(fields[1], 0, 23, "hour")?;
    let day_of_month = field(fields[2], 1, 31, "day of month")?;
    let month = field(fields[3], 1, 12, "month")?;
    let day_of_week = field(fields[4], 0, 7, "day of week")?;
    let day_of_week = normalise_sunday(day_of_week);
    Ok(Cron {
        minute,
        hour,
        day_of_month,
        month,
        day_of_week,
        dom_restricted: fields[2] != "*",
        dow_restricted: fields[4] != "*",
        text: text.to_owned(),
    })
}

/// Turns a `7` into a `0`, so Sunday has one value.
fn normalise_sunday(field: Field) -> Field {
    match field {
        Field::Any => Field::Any,
        Field::Values(values) => {
            let mut values: Vec<u32> = values
                .into_iter()
                .map(|value| if value == 7 { 0 } else { value })
                .collect();
            values.sort_unstable();
            values.dedup();
            Field::Values(values)
        }
    }
}

/// Parses one field.
fn field(text: &str, low: u32, high: u32, name: &str) -> Result<Field> {
    if text == "*" {
        return Ok(Field::Any);
    }
    let mut values = Vec::new();
    for part in text.split(',') {
        let (start, end, step) = field_part(text, part, low, high, name)?;
        let mut value = start;
        while value <= end {
            values.push(value);
            match value.checked_add(step) {
                Some(next) => value = next,
                None => break,
            }
        }
    }
    values.sort_unstable();
    values.dedup();
    if values.is_empty() {
        return Err(AerieError::Invalid(format!(
            "the {name} field {text} names no value"
        )));
    }
    Ok(Field::Values(values))
}

/// Parses one comma-separated entry into its inclusive bounds and its step.
fn field_part(text: &str, part: &str, low: u32, high: u32, name: &str) -> Result<(u32, u32, u32)> {
    if part.is_empty() {
        return Err(AerieError::Invalid(format!(
            "the {name} field {text} holds an empty entry"
        )));
    }
    let (range, step) = match part.split_once('/') {
        Some((range, step)) => {
            let step: u32 = step.parse().map_err(|_| {
                AerieError::Invalid(format!("the {name} step {step} is not a number"))
            })?;
            if step == 0 {
                return Err(AerieError::Invalid(format!(
                    "the {name} field {text} has a step of zero"
                )));
            }
            (range, Some(step))
        }
        None => (part, None),
    };
    let (start, end) = if range == "*" {
        (low, high)
    } else if let Some((start, end)) = range.split_once('-') {
        let start = number(start, low, high, name)?;
        let end = number(end, low, high, name)?;
        if start > end {
            return Err(AerieError::Invalid(format!(
                "the {name} range {range} runs backwards"
            )));
        }
        (start, end)
    } else {
        let single = number(range, low, high, name)?;
        // `5/10` means "from 5, every 10" in some cron dialects and "5" in
        // others. This build refuses it rather than guess.
        if step.is_some() {
            return Err(AerieError::Invalid(format!(
                "the {name} field {text} needs a range before a step, as in */{step:?} or 1-30/2"
            )));
        }
        (single, single)
    };
    Ok((start, end, step.unwrap_or(1)))
}

/// Parses one number inside its range.
fn number(text: &str, low: u32, high: u32, name: &str) -> Result<u32> {
    let value: u32 = text
        .parse()
        .map_err(|_| AerieError::Invalid(format!("the {name} value {text} is not a number")))?;
    if value < low || value > high {
        return Err(AerieError::Invalid(format!(
            "the {name} value {value} is outside {low} to {high}"
        )));
    }
    Ok(value)
}

/// Parses the time zone name.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the name is not an IANA zone.
pub fn time_zone(name: &str) -> Result<Tz> {
    name.parse::<Tz>().map_err(|_| {
        AerieError::Invalid(format!(
            "{name} is not an IANA time zone; name one such as UTC or Europe/Berlin"
        ))
    })
}

/// Formats a Unix time in a zone, for a human to read.
#[must_use]
pub fn format(stamp: i64, zone: Tz) -> String {
    match DateTime::<Utc>::from_timestamp(stamp, 0) {
        Some(time) => time
            .with_timezone(&zone)
            .format("%Y-%m-%d %H:%M:%S %Z")
            .to_string(),
        None => format!("{stamp} (not representable)"),
    }
}

impl Cron {
    /// Returns true when the calendar day matches.
    fn day_matches(&self, day: &DateTime<Tz>) -> bool {
        if !self.month.matches(day.month()) {
            return false;
        }
        let dom = self.day_of_month.matches(day.day());
        // Sunday is 0 in both chrono and cron.
        let dow = self
            .day_of_week
            .matches(day.weekday().num_days_from_sunday());
        match (self.dom_restricted, self.dow_restricted) {
            // The day-of-month and the day-of-week are combined with "or" when
            // both are restricted, and the other field is "any" otherwise.
            (true, true) => dom || dow,
            (true, false) => dom,
            (false, true) => dow,
            (false, false) => true,
        }
    }

    /// Returns the next time strictly after `after`, in the given zone.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when no matching time exists within the
    /// search horizon, and [`AerieError::Storage`] when an internal conversion
    /// fails.
    pub fn next_after(&self, after: i64, zone: Tz) -> Result<i64> {
        // The search starts at the next whole minute, counted in absolute time,
        // so the repeated hour of a fall-back cannot make "the next minute"
        // ambiguous. Every candidate is then compared against `after` in absolute
        // time, which is what makes the second 01:30 harmless.
        let next_minute = after - after.rem_euclid(60) + 60;
        let start = DateTime::<Utc>::from_timestamp(next_minute, 0)
            .ok_or_else(|| {
                AerieError::Storage(format!("timestamp {next_minute} is not representable"))
            })?
            .with_timezone(&zone);

        for day_offset in 0..=HORIZON_DAYS {
            let day = start.date_naive() + chrono::Duration::days(day_offset);
            let probe = zone
                .from_local_datetime(&day.and_hms_opt(0, 0, 0).unwrap_or_default())
                .earliest();
            let Some(probe) = probe else { continue };
            if !self.day_matches(&probe) {
                continue;
            }
            if let Some(stamp) = self.first_run_on_day(day, after, zone) {
                return Ok(stamp);
            }
        }
        Err(AerieError::Invalid(format!(
            "the cron expression {} never fires in {zone}",
            self.text
        )))
    }

    /// Returns the earliest run on local calendar day `day` strictly after `after`.
    fn first_run_on_day(&self, day: NaiveDate, after: i64, zone: Tz) -> Option<i64> {
        for hour in self.hours() {
            for minute in self.minutes() {
                let Some(local) = day.and_hms_opt(hour, minute, 0) else {
                    continue;
                };
                let resolved = match zone.from_local_datetime(&local) {
                    chrono::LocalResult::Single(time) => Some(time),
                    // A time that exists twice: the earlier one is the run.
                    chrono::LocalResult::Ambiguous(first, _) => Some(first),
                    // A time the clock skipped.
                    chrono::LocalResult::None => None,
                };
                let Some(resolved) = resolved else { continue };
                let stamp = resolved.timestamp();
                if stamp > after {
                    return Some(stamp);
                }
            }
        }
        None
    }

    /// Returns the hours the expression names.
    fn hours(&self) -> Vec<u32> {
        match &self.hour {
            Field::Any => (0..24).collect(),
            Field::Values(values) => values.clone(),
        }
    }

    /// Returns the minutes the expression names.
    fn minutes(&self) -> Vec<u32> {
        match &self.minute {
            Field::Any => (0..60).collect(),
            Field::Values(values) => values.clone(),
        }
    }

    /// Returns the next `count` run times, for the tests and a preview.
    ///
    /// # Errors
    ///
    /// Returns the error from [`Cron::next_after`].
    #[cfg(test)]
    fn preview(&self, after: i64, zone: Tz, count: usize) -> Result<Vec<i64>> {
        let mut runs = Vec::with_capacity(count);
        let mut cursor = after;
        for _ in 0..count {
            let next = self.next_after(cursor, zone)?;
            runs.push(next);
            cursor = next;
        }
        Ok(runs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(text: &str, from: &str) -> i64 {
        let zone = time_zone("UTC").unwrap();
        let start = DateTime::parse_from_rfc3339(from).unwrap().timestamp();
        parse(text).unwrap().next_after(start, zone).unwrap()
    }

    fn stamp(text: &str) -> i64 {
        DateTime::parse_from_rfc3339(text).unwrap().timestamp()
    }

    #[test]
    fn every_minute_fires_at_the_next_minute() {
        assert_eq!(
            utc("* * * * *", "2026-01-01T00:00:30Z"),
            stamp("2026-01-01T00:01:00Z")
        );
    }

    #[test]
    fn a_daily_expression_fires_once_a_day() {
        assert_eq!(
            utc("0 9 * * *", "2026-01-01T09:30:00Z"),
            stamp("2026-01-02T09:00:00Z")
        );
        assert_eq!(
            utc("0 9 * * *", "2026-01-01T08:30:00Z"),
            stamp("2026-01-01T09:00:00Z")
        );
    }

    #[test]
    fn the_zone_decides_when_the_wall_clock_says_so() {
        let berlin = time_zone("Europe/Berlin").unwrap();
        // 09:00 in Berlin in January is 08:00 UTC.
        assert_eq!(
            parse("0 9 * * *")
                .unwrap()
                .next_after(stamp("2026-01-01T00:00:00Z"), berlin)
                .unwrap(),
            stamp("2026-01-01T08:00:00Z")
        );
        // The same expression in July is 07:00 UTC.
        assert_eq!(
            parse("0 9 * * *")
                .unwrap()
                .next_after(stamp("2026-07-01T00:00:00Z"), berlin)
                .unwrap(),
            stamp("2026-07-01T07:00:00Z")
        );
    }

    #[test]
    fn a_time_the_clock_skipped_does_not_fire() {
        // New York loses 02:00 to 03:00 on 2026-03-08.
        let new_york = time_zone("America/New_York").unwrap();
        let runs = parse("30 2 * * *")
            .unwrap()
            .preview(stamp("2026-03-07T13:00:00Z"), new_york, 2)
            .unwrap();
        // 02:30 does not exist that day, so the first run after it is the next
        // day: 02:30 EDT, which is 06:30 UTC.
        assert_eq!(runs[0], stamp("2026-03-09T06:30:00Z"));
        assert_eq!(runs[1], stamp("2026-03-10T06:30:00Z"));
    }

    #[test]
    fn a_time_the_clock_repeated_runs_once() {
        // New York repeats 01:00 to 02:00 on 2026-11-01.
        let new_york = time_zone("America/New_York").unwrap();
        let runs = parse("30 1 * * *")
            .unwrap()
            .preview(stamp("2026-10-31T12:00:00Z"), new_york, 2)
            .unwrap();
        // 01:30 local, the earlier of the two, is 05:30 UTC.
        assert_eq!(runs[0], stamp("2026-11-01T05:30:00Z"));
        // The next run is the next day, not the second 01:30.
        assert_eq!(runs[1], stamp("2026-11-02T06:30:00Z"));
    }

    #[test]
    fn midnight_across_a_spring_forward_is_still_midnight() {
        let new_york = time_zone("America/New_York").unwrap();
        let runs = parse("0 0 * * *")
            .unwrap()
            .preview(stamp("2026-03-08T12:00:00Z"), new_york, 2)
            .unwrap();
        assert_eq!(runs[0], stamp("2026-03-09T04:00:00Z"));
        assert_eq!(runs[1], stamp("2026-03-10T04:00:00Z"));
    }

    #[test]
    fn a_step_and_a_list_are_read() {
        assert_eq!(
            utc("*/15 * * * *", "2026-01-01T00:01:00Z"),
            stamp("2026-01-01T00:15:00Z")
        );
        assert_eq!(
            utc("0 6,18 * * *", "2026-01-01T07:00:00Z"),
            stamp("2026-01-01T18:00:00Z")
        );
        assert_eq!(
            utc("0 0 1 * *", "2026-01-15T00:00:00Z"),
            stamp("2026-02-01T00:00:00Z")
        );
        // Monday, in UTC. 2026-01-01 is a Thursday.
        assert_eq!(
            utc("0 0 * * 1", "2026-01-01T00:00:00Z"),
            stamp("2026-01-05T00:00:00Z")
        );
    }

    #[test]
    fn day_of_month_and_day_of_week_are_either_or() {
        // The first of the month, or any Monday.
        let runs = parse("0 0 1 * 1")
            .unwrap()
            .preview(stamp("2026-01-02T00:00:00Z"), time_zone("UTC").unwrap(), 3)
            .unwrap();
        assert_eq!(runs[0], stamp("2026-01-05T00:00:00Z"), "a Monday");
        assert_eq!(runs[1], stamp("2026-01-12T00:00:00Z"), "the next Monday");
        assert_eq!(runs[2], stamp("2026-01-19T00:00:00Z"));
    }

    #[test]
    fn sunday_is_both_zero_and_seven() {
        for text in ["0 0 * * 0", "0 0 * * 7"] {
            assert_eq!(
                utc(text, "2026-01-01T00:00:00Z"),
                stamp("2026-01-04T00:00:00Z"),
                "{text}"
            );
        }
    }

    #[test]
    fn a_clock_that_never_matches_is_refused() {
        // The 30th of February.
        let error = parse("0 0 30 2 *")
            .unwrap()
            .next_after(0, time_zone("UTC").unwrap())
            .unwrap_err();
        assert!(error.to_string().contains("never fires"), "{error}");
    }

    #[test]
    fn a_malformed_expression_names_the_field() {
        for (text, expected) in [
            ("* * * *", "five fields"),
            ("60 * * * *", "minute value 60"),
            ("* 24 * * *", "hour value 24"),
            ("* * 0 * *", "day of month value 0"),
            ("* * * 13 *", "month value 13"),
            ("* * * * 8", "day of week value 8"),
            ("*/0 * * * *", "step of zero"),
            ("1-0 * * * *", "runs backwards"),
            ("5/10 * * * *", "needs a range"),
            ("1,,2 * * * *", "empty entry"),
        ] {
            let error = parse(text).unwrap_err();
            assert!(
                error.to_string().contains(expected),
                "{text}: {error} expected to name {expected}"
            );
        }
    }

    #[test]
    fn a_zone_that_is_not_iana_is_refused() {
        let error = time_zone("Mars/Olympus").unwrap_err();
        assert!(error.to_string().contains("IANA"), "{error}");
    }
}
