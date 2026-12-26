//! Cron schedule evaluation shared by validation, the store and the scheduler.
//!
//! This is the single place that turns `(cron, timezone)` into the next UTC instant.
//!
//! New expressions must have the standard five fields (or be a nickname such as
//! `@daily`). croner's default parser also takes a seconds and a year field, which
//! validation accepted before: `* * * * * *` then fired on every scheduler tick. Such
//! stored expressions still load and run, but at most once a minute (see
//! [`next_occurrence`]).

use chrono::{DateTime, Duration, Timelike, Utc};
use chrono_tz::Tz;
use croner::parser::{CronParser, Seconds, Year};

/// Why a schedule could not be evaluated.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ScheduleError {
    #[error("invalid cron expression (standard 5-field cron)")]
    InvalidCron,
    #[error("this schedule never runs: no such date exists")]
    NeverOccurs,
    #[error("unknown timezone '{0}' (use an IANA name such as 'Europe/Amsterdam' or 'UTC')")]
    UnknownTimezone(String),
}

/// Parse an IANA timezone name. `None` or a blank value means UTC.
pub fn parse_timezone(timezone: Option<&str>) -> Result<Tz, ScheduleError> {
    match timezone.map(str::trim).filter(|tz| !tz.is_empty()) {
        None => Ok(Tz::UTC),
        Some(name) => name
            .parse::<Tz>()
            .map_err(|_| ScheduleError::UnknownTimezone(name.to_string())),
    }
}

impl ScheduleError {
    /// The schedule field the error is about: `cron` or `timezone`.
    pub fn field(&self) -> &'static str {
        match self {
            Self::InvalidCron | Self::NeverOccurs => "cron",
            Self::UnknownTimezone(_) => "timezone",
        }
    }
}

/// Validate a cron expression and timezone, and that the schedule ever fires. Returns
/// every problem (cron and timezone are checked independently), so a form can mark both
/// fields at once; use [`ScheduleError::field`] for the issue path.
pub fn validate_schedule(cron: &str, timezone: Option<&str>) -> Result<(), Vec<ScheduleError>> {
    check_schedule(cron, timezone, true)?;
    // A date that does not exist, such as 30 February, parses but never comes.
    match next_occurrence(cron, timezone, Utc::now()) {
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err(vec![ScheduleError::NeverOccurs]),
        Err(error) => Err(vec![error]),
    }
}

fn check_schedule(
    cron: &str,
    timezone: Option<&str>,
    five_fields: bool,
) -> Result<(), Vec<ScheduleError>> {
    let mut errors = Vec::new();
    let parsed = if five_fields {
        CronParser::builder()
            .seconds(Seconds::Disallowed)
            .year(Year::Disallowed)
            .build()
            .parse(cron)
    } else {
        cron.parse::<croner::Cron>()
    };
    if parsed.is_err() {
        errors.push(ScheduleError::InvalidCron);
    }
    if let Err(error) = parse_timezone(timezone) {
        errors.push(error);
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// [`validate_schedule`] as validation issues at `<prefix>cron` / `<prefix>timezone`.
pub fn schedule_issues(
    cron: &str,
    timezone: Option<&str>,
    prefix: &str,
) -> Vec<crate::ValidationIssue> {
    issues(validate_schedule(cron, timezone), prefix)
}

/// [`schedule_issues`] for an expression that is already stored and is checked again
/// when it is read: it also accepts the seconds and year fields that validation took
/// before it required five, so such a row stays readable.
pub fn stored_schedule_issues(
    cron: &str,
    timezone: Option<&str>,
    prefix: &str,
) -> Vec<crate::ValidationIssue> {
    issues(check_schedule(cron, timezone, false), prefix)
}

fn issues(result: Result<(), Vec<ScheduleError>>, prefix: &str) -> Vec<crate::ValidationIssue> {
    result
        .err()
        .unwrap_or_default()
        .into_iter()
        .map(|error| {
            crate::ValidationIssue::new(format!("{prefix}{}", error.field()), error.to_string())
        })
        .collect()
}

/// Next occurrence of `cron` strictly after `after`, evaluated in `timezone` (default UTC)
/// and returned as a UTC instant. `Ok(None)` means the expression never fires again.
///
/// The search starts at the last second of `after`'s minute. A five-field expression
/// only fires on whole minutes, so that changes nothing for it; a stored expression with
/// a seconds field fires at most once a minute instead of on every tick.
pub fn next_occurrence(
    cron: &str,
    timezone: Option<&str>,
    after: DateTime<Utc>,
) -> Result<Option<DateTime<Utc>>, ScheduleError> {
    let parsed = cron
        .parse::<croner::Cron>()
        .map_err(|_| ScheduleError::InvalidCron)?;
    let tz = parse_timezone(timezone)?;
    let minute = after
        .with_second(0)
        .and_then(|at| at.with_nanosecond(0))
        .unwrap_or(after);
    let start = minute + Duration::seconds(59);
    Ok(parsed
        .find_next_occurrence(&start.with_timezone(&tz), false)
        .ok()
        .map(|next| next.with_timezone(&Utc)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn utc(y: i32, m: u32, d: u32, h: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, h, 0, 0).unwrap()
    }

    #[test]
    fn amsterdam_nine_am_follows_dst() {
        let winter = next_occurrence("0 9 * * *", Some("Europe/Amsterdam"), utc(2026, 1, 15, 0));
        assert_eq!(winter, Ok(Some(utc(2026, 1, 15, 8))));
        let summer = next_occurrence("0 9 * * *", Some("Europe/Amsterdam"), utc(2026, 7, 15, 0));
        assert_eq!(summer, Ok(Some(utc(2026, 7, 15, 7))));
    }

    #[test]
    fn default_and_utc_are_equivalent() {
        let a = next_occurrence("0 9 * * *", None, utc(2026, 7, 15, 0));
        let b = next_occurrence("0 9 * * *", Some("UTC"), utc(2026, 7, 15, 0));
        assert_eq!(a, Ok(Some(utc(2026, 7, 15, 9))));
        assert_eq!(a, b);
    }

    #[test]
    fn rejects_unknown_timezone_and_bad_cron() {
        assert_eq!(
            validate_schedule("0 9 * * *", Some("Mars/Olympus")),
            Err(vec![ScheduleError::UnknownTimezone("Mars/Olympus".into())])
        );
        assert_eq!(
            validate_schedule("not cron", None),
            Err(vec![ScheduleError::InvalidCron])
        );
        assert!(validate_schedule("0 9 * * *", Some("Europe/Amsterdam")).is_ok());
    }

    fn utc_hms(h: u32, m: u32, s: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 7, 15, h, m, s).unwrap()
    }

    #[test]
    fn validation_requires_five_fields() {
        for cron in [
            "* * * * * *",
            "0 0 9 * * *",
            "0 0 9 * * * 2027",
            "*/10 * * * * *",
        ] {
            assert_eq!(
                validate_schedule(cron, None),
                Err(vec![ScheduleError::InvalidCron]),
                "{cron}"
            );
            assert_eq!(schedule_issues(cron, None, "").len(), 1, "{cron}");
            // A stored one stays readable.
            assert!(stored_schedule_issues(cron, None, "").is_empty(), "{cron}");
        }
        for cron in [
            "0 9 * * *",
            "*/5 * * * *",
            "0 9 * * MON-FRI",
            "@daily",
            "@hourly",
        ] {
            assert_eq!(validate_schedule(cron, None), Ok(()), "{cron}");
        }
        assert_eq!(stored_schedule_issues("nope", None, "x.").len(), 1);
    }

    #[test]
    fn a_date_that_never_comes_is_refused() {
        assert_eq!(
            validate_schedule("0 0 30 2 *", None),
            Err(vec![ScheduleError::NeverOccurs])
        );
        assert_eq!(validate_schedule("0 0 29 2 *", None), Ok(()));
    }

    #[test]
    fn stored_expressions_with_seconds_fire_at_most_once_a_minute() {
        // `* * * * * *` used to fire on every scheduler tick.
        let next = next_occurrence("* * * * * *", None, utc_hms(12, 0, 10));
        assert_eq!(next, Ok(Some(utc_hms(12, 1, 0))));
        let next = next_occurrence("* * * * * *", None, utc_hms(12, 1, 0));
        assert_eq!(next, Ok(Some(utc_hms(12, 2, 0))));
        let next = next_occurrence("*/10 * * * * *", None, utc_hms(12, 0, 59));
        assert_eq!(next, Ok(Some(utc_hms(12, 1, 0))));
        // A single second keeps its offset and its day.
        let daily = next_occurrence("30 0 9 * * *", None, utc_hms(8, 0, 0));
        assert_eq!(daily, Ok(Some(utc_hms(9, 0, 30))));
        let again = next_occurrence("30 0 9 * * *", None, utc_hms(9, 0, 30));
        assert_eq!(
            again,
            Ok(Some(utc(2026, 7, 16, 9) + chrono::Duration::seconds(30)))
        );
        // The year field still applies.
        let yearly = next_occurrence("0 0 9 * * * 2027", None, utc_hms(8, 0, 0));
        assert_eq!(yearly, Ok(Some(utc(2027, 1, 1, 9))));
    }

    #[test]
    fn five_field_occurrences_are_unchanged() {
        assert_eq!(
            next_occurrence("*/5 * * * *", None, utc_hms(12, 4, 59)),
            Ok(Some(utc_hms(12, 5, 0)))
        );
        assert_eq!(
            next_occurrence("*/5 * * * *", None, utc_hms(12, 5, 0)),
            Ok(Some(utc_hms(12, 10, 0)))
        );
        assert_eq!(
            next_occurrence(
                "* * * * *",
                None,
                utc_hms(12, 0, 0) + chrono::Duration::milliseconds(999)
            ),
            Ok(Some(utc_hms(12, 1, 0)))
        );
    }

    #[test]
    fn schedule_issues_report_both_fields_under_the_prefix() {
        let issues = schedule_issues("nope", Some("Mars/Olympus"), "config.");
        let paths: Vec<&str> = issues.iter().map(|issue| issue.path.as_str()).collect();
        assert_eq!(paths, ["config.cron", "config.timezone"]);
        assert!(schedule_issues("0 9 * * *", None, "x.").is_empty());
    }
}
