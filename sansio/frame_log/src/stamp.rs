//! The record stamp: microseconds since the UNIX epoch on the machine that
//! wrote the record.

use serde::{Deserialize, Serialize};

/// Wall-clock microseconds since the UNIX epoch on the writing machine: the
/// type of a record's stamp. Serializes as a bare integer.
///
/// `CLOCK_REALTIME` of the writing host: disciplined by time sync and able to
/// step, and a step is a break of that clock. It is on no stream's clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct HostMicros(pub u64);

impl HostMicros {
    /// Microseconds elapsed from `earlier` to `self`, or `None` if `earlier`
    /// is later — e.g. an NTP step moved the clock backward between stamps.
    /// It cannot tell a step of the wall clock from elapsed time: a backward
    /// step shorter than the time between the stamps, and any forward step,
    /// give a wrong `Some`. Finding a step needs a second clock, as
    /// [`crate::WallStep`] uses `mono_us`.
    pub fn checked_delta(self, earlier: HostMicros) -> Option<u64> {
        self.0.checked_sub(earlier.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delta_positive() {
        assert_eq!(
            HostMicros(2_000_000).checked_delta(HostMicros(1_999_000)),
            Some(1_000)
        );
    }

    #[test]
    fn delta_negative_is_none() {
        // NTP step backward between two stamps.
        assert_eq!(HostMicros(10).checked_delta(HostMicros(11)), None);
    }

    #[test]
    fn ordering() {
        assert!(HostMicros(1) < HostMicros(2));
    }

    #[test]
    fn serializes_as_a_bare_integer() {
        assert_eq!(serde_json::to_string(&HostMicros(42)).unwrap(), "42");
    }
}
