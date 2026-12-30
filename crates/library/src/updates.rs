//! Local update preferences. The cached version is only a display hint.
//! Actual downloads always go through the platform's signed update feed.
use serde::{Deserialize, Deserializer, Serialize};
use time::{Date, Month, OffsetDateTime};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateInterval {
    #[default]
    Never,
    Hours(u8),
    Daily,
    Weekly,
    Monthly,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateChecks {
    pub interval: UpdateInterval,
    pub checked_at: Option<i64>,
    pub available: Option<String>,
}

pub(super) fn read<'de, D: Deserializer<'de>>(input: D) -> Result<UpdateChecks, D::Error> {
    // An unknown schedule must not reset unrelated settings or opt anyone in.
    let checks: UpdateChecks = serde_json::from_value(serde_json::Value::deserialize(input)?).unwrap_or_default();
    Ok(match checks.interval {
        UpdateInterval::Hours(0 | 24..) => UpdateChecks::default(),
        _ => checks,
    })
}

impl UpdateChecks {
    pub fn due(&self, now: i64) -> bool {
        let last = self
            .checked_at
            .filter(|&t| t > 0 && t <= now)
            .and_then(|t| OffsetDateTime::from_unix_timestamp(t).ok());
        let next = match self.interval {
            UpdateInterval::Never => return false,
            UpdateInterval::Hours(h) => last.map(|t| t.unix_timestamp() + i64::from(h) * 3600),
            UpdateInterval::Daily => last.map(|t| t.unix_timestamp() + 86_400),
            UpdateInterval::Weekly => last.map(|t| t.unix_timestamp() + 7 * 86_400),
            UpdateInterval::Monthly => last.and_then(|t| {
                let month = t.month().next();
                let year = t.year() + i32::from(month == Month::January);
                let day = t.day().min(month.length(year));
                let date = Date::from_calendar_date(year, month, day).ok()?;
                Some(t.replace_date(date).unix_timestamp())
            }),
        };
        next.is_none_or(|t| now >= t)
    }

    /// Ignore stale notices after an upgrade and untrusted text in local settings.
    pub fn newer_than(&self, installed: &str) -> Option<&str> {
        fn version(s: &str) -> Option<[u32; 3]> {
            let mut numbers = s.split('.');
            let mut parsed = [0; 3];
            for part in &mut parsed {
                let digits = numbers.next()?;
                *part = digits.parse().ok()?;
                if part.to_string() != digits {
                    return None;
                }
            }
            numbers.next().is_none().then_some(parsed)
        }
        let available = self.available.as_deref()?;
        (self.interval != UpdateInterval::Never && version(available)? > version(installed)?).then_some(available)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    #[test]
    fn only_enabled_schedules_check_immediately_and_obey_the_deadline() {
        let now = datetime!(2026-03-10 08:42 UTC).unix_timestamp();
        assert!(!UpdateChecks::default().due(now));
        for (interval, hours) in [
            (UpdateInterval::Hours(1), 1),
            (UpdateInterval::Hours(23), 23),
            (UpdateInterval::Daily, 24),
            (UpdateInterval::Weekly, 168),
        ] {
            let mut checks = UpdateChecks {
                interval,
                ..UpdateChecks::default()
            };
            assert!(checks.due(now));
            checks.checked_at = Some(now);
            assert!(!checks.due(now + hours * 3600 - 1));
            assert!(checks.due(now + hours * 3600));
            assert!(checks.due(now - 3600));
        }
    }

    #[test]
    fn monthly_checks_clamp_to_the_end_of_the_next_month() {
        for (last, next) in [
            (datetime!(2027-01-31 13:06 UTC), datetime!(2027-02-28 13:06 UTC)),
            (datetime!(2028-01-31 13:06 UTC), datetime!(2028-02-29 13:06 UTC)),
            (datetime!(2028-12-31 13:06 UTC), datetime!(2029-01-31 13:06 UTC)),
        ] {
            let checks = UpdateChecks {
                interval: UpdateInterval::Monthly,
                checked_at: Some(last.unix_timestamp()),
                available: None,
            };
            assert!(!checks.due(next.unix_timestamp() - 1));
            assert!(checks.due(next.unix_timestamp()));
        }
    }

    #[test]
    fn hide_obsolete_or_invalid_cached_notices() {
        let mut checks = UpdateChecks {
            interval: UpdateInterval::Daily,
            available: Some("0.10.0".into()),
            checked_at: None,
        };
        assert_eq!(checks.newer_than("0.9.9"), Some("0.10.0"));
        for installed in ["0.10.0", "1.0.0"] {
            assert!(checks.newer_than(installed).is_none());
        }
        checks.available = Some("1.0.0/download".into());
        assert!(checks.newer_than("0.1.0").is_none());
    }
}
