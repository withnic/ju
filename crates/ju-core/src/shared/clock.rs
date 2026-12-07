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
