/// Abstraction over wall-clock time for deterministic core logic and testing.
pub trait Clock: Send + Sync {
    /// Returns the current timestamp in ISO-8601 / RFC-3339 format.
    fn now_iso(&self) -> String;

    /// Returns the current monotonic or epoch timestamp in milliseconds.
    fn now_ms(&self) -> u64;
}

/// Deterministic clock returning fixed timestamps for unit and integration tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixedClock {
    iso: String,
    ms: u64,
}

impl FixedClock {
    /// Creates a new `FixedClock` returning the given ISO string and millisecond timestamp.
    pub fn new(iso: impl Into<String>, ms: u64) -> Self {
        Self {
            iso: iso.into(),
            ms,
        }
    }
}

impl Clock for FixedClock {
    fn now_iso(&self) -> String {
        self.iso.clone()
    }

    fn now_ms(&self) -> u64 {
        self.ms
    }
}

const MS_PER_SECOND: u64 = 1_000;
const SECONDS_PER_DAY: u64 = 86_400;
const SECONDS_PER_HOUR: u64 = 3_600;
const SECONDS_PER_MINUTE: u64 = 60;

/// Converts days since 1970-01-01 to a proleptic Gregorian `(year, month, day)`.
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    // Howard Hinnant's days_from_civil inverse, shifted so the era starts on 0000-03-01.
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

/// Formats `now_ms` as UTC `YYYYMMDD-HHMMSS` (milliseconds truncated).
pub fn utc_compact_timestamp(now_ms: u64) -> String {
    let secs = now_ms / MS_PER_SECOND;
    let (year, month, day) = civil_from_days(secs / SECONDS_PER_DAY);
    let sec_of_day = secs % SECONDS_PER_DAY;
    let hour = sec_of_day / SECONDS_PER_HOUR;
    let minute = sec_of_day % SECONDS_PER_HOUR / SECONDS_PER_MINUTE;
    let second = sec_of_day % SECONDS_PER_MINUTE;
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_clock_returns_configured_values() {
        let clock = FixedClock::new("2026-12-07T12:00:00Z", 1_796_644_800_000);
        assert_eq!(clock.now_iso(), "2026-12-07T12:00:00Z");
        assert_eq!(clock.now_ms(), 1_796_644_800_000);
    }
}
