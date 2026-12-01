//! When something happened to a stream, on the two clocks a capture is dated
//! by.

/// A monotonic and a wall reading taken as a pair, on two clocks of the host
/// that read them, neither of them the stream's. The pair dates an event on
/// the capture clock without being on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockPair {
    /// `CLOCK_MONOTONIC`, microseconds: the monotonic time at which the wall
    /// reading was taken, in one boot of the reading host.
    pub mono_us: u64,
    /// `CLOCK_REALTIME`, microseconds since the Unix epoch. Disciplined by time
    /// sync and able to step; a step is a break of that clock and is not
    /// reported where it happens.
    pub wall_us: u64,
}

const BOOT_ID_GROUPS: [usize; 5] = [8, 4, 4, 4, 12];

/// Whether `s` is a kernel boot identity, the name of the boot whose
/// `CLOCK_MONOTONIC` a [`ClockPair::mono_us`] is on: lowercase hex digits in
/// groups of 8, 4, 4, 4 and 12, joined by `-`.
pub fn is_boot_id(s: &str) -> bool {
    let mut groups = s.split('-');
    BOOT_ID_GROUPS.iter().all(|&len| {
        groups.next().is_some_and(|g| {
            g.len() == len
                && g.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
    }) && groups.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_boot_id_is_8_4_4_4_12_lowercase_hex_digits() {
        assert!(is_boot_id("6f0c1d2e-3f40-4162-8384-95a6b7c8d9e0"));
        for bad in [
            "",
            "6F0C1D2E-3F40-4162-8384-95A6B7C8D9E0",
            "6f0c1d2e3f4041628384-95a6b7c8d9e0",
            "6f0c1d2e-3f40-4162-8384-95a6b7c8d9e",
            "6f0c1d2e-3f40-4162-8384-95a6b7c8d9e0-",
            "6f0c1d2e-3f40-4162-8384-95a6b7c8d9e0-0000",
            "6f0c1d2g-3f40-4162-8384-95a6b7c8d9e0",
            " 6f0c1d2e-3f40-4162-8384-95a6b7c8d9e0",
        ] {
            assert!(!is_boot_id(bad), "{bad:?}");
        }
    }
}
