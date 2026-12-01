//! The capture clocks: `CLOCK_MONOTONIC` alone, and a monotonic reading paired with
//! the wall clock; and the boot identity that tells one boot's monotonic readings
//! from another's.

use std::io;
use std::path::Path;

/// Read one clock in microseconds.
fn clock_us(id: libc::clockid_t, name: &str) -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a live, correctly typed timespec for the duration of the call.
    let rc = unsafe { libc::clock_gettime(id, &mut ts) };
    if rc != 0 {
        // Both clocks are always available; a failure here is a kernel that has
        // stopped keeping time, and audio dated from a frozen clock is worse than
        // none.
        panic!("clock_gettime({name}) failed");
    }
    let secs = u64::try_from(ts.tv_sec)
        .unwrap_or_else(|_| panic!("clock_gettime({name}) read before 1970"));
    secs * 1_000_000 + (ts.tv_nsec as u64) / 1_000
}

/// The platform's monotonic clock, in microseconds, in the boot [`boot_id`]
/// names: it starts anew at each boot of this host.
///
/// `CLOCK_MONOTONIC` rather than the wall clock: a board with no battery-backed
/// clock believes it is 1970 until NTP lands, and audio timestamps that jump when
/// that happens cannot be put back in order.
pub fn monotonic_us() -> u64 {
    clock_us(libc::CLOCK_MONOTONIC, "CLOCK_MONOTONIC")
}

/// The wall clock, `CLOCK_REALTIME`, in microseconds since the Unix epoch.
/// Disciplined by time sync and able to step; a step is a break of that clock,
/// and nothing here reports one.
pub fn realtime_us() -> u64 {
    clock_us(libc::CLOCK_REALTIME, "CLOCK_REALTIME")
}

pub use audio_input::ClockPair;

/// The kernel's identity of the current boot, `<proc_root>/sys/kernel/random/boot_id`
/// trimmed: the boot whose `CLOCK_MONOTONIC` [`monotonic_us`] and [`clock_pair`]
/// read, since that clock starts anew at each boot. `proc_root` is [`crate::PROC`]
/// outside tests.
///
/// Refused with [`io::ErrorKind::InvalidData`] unless it is 36 characters of
/// lowercase hex digits in groups of 8, 4, 4, 4 and 12 joined by `-`.
pub fn boot_id(proc_root: &Path) -> io::Result<String> {
    let path = proc_root.join("sys/kernel/random/boot_id");
    let text = std::fs::read_to_string(&path)?;
    let id = text.trim();
    if !audio_input::is_boot_id(id) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} holds {id:?}, not a boot identity", path.display()),
        ));
    }
    Ok(id.to_owned())
}

/// Bracket width at which a pair is taken without retrying.
const PAIR_BRACKET_US: u64 = 50;

/// Further attempts after the first when a bracket is wider than
/// [`PAIR_BRACKET_US`].
const PAIR_RETRIES: usize = 4;

/// Read the two clocks as a pair: monotonic, wall, monotonic again.
///
/// A preemption between the reads widens the bracket, so the read is retried up to
/// four times until the two monotonic readings are within 50 µs, and the tightest
/// bracket seen is kept. The monotonic value is the bracket's midpoint, so the wall
/// reading was taken within half the bracket of it.
///
/// The monotonic reading is in the boot [`boot_id`] names; the wall reading
/// may step, and a step is reported neither here nor by the caller.
// TODO(wall-clock-step-not-reported-at-capture): report a step of the wall
// clock where the pair is read.
pub fn clock_pair() -> ClockPair {
    bracketed(monotonic_us, realtime_us)
}

fn bracketed(mut mono: impl FnMut() -> u64, mut wall: impl FnMut() -> u64) -> ClockPair {
    let mut best: Option<(u64, ClockPair)> = None;
    for _ in 0..=PAIR_RETRIES {
        let before = mono();
        let wall_us = wall();
        let after = mono();
        let width = after - before;
        let pair = ClockPair {
            mono_us: before + width / 2,
            wall_us,
        };
        if best.is_none_or(|(w, _)| width < w) {
            best = Some((width, pair));
        }
        if width <= PAIR_BRACKET_US {
            break;
        }
    }
    best.expect("at least one attempt is made").1
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_monotonic_clock_advances_and_never_goes_backwards() {
        let first = monotonic_us();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let second = monotonic_us();
        assert!(second > first, "{first} then {second}");
        // Sane magnitude: microseconds, not nanoseconds or seconds. Two milliseconds
        // of sleep must not read as two thousand seconds.
        assert!((second - first) < 1_000_000, "{}", second - first);
    }

    #[test]
    fn a_pair_lies_within_the_bracket_around_it_and_the_wall_is_after_2020() {
        let before = monotonic_us();
        let pair = clock_pair();
        let after = monotonic_us();
        assert!(
            before <= pair.mono_us && pair.mono_us <= after,
            "{before} <= {} <= {after}",
            pair.mono_us
        );
        // 2020-01-01T00:00:00Z.
        assert!(pair.wall_us > 1_577_836_800_000_000, "{}", pair.wall_us);
    }

    /// A monotonic clock that returns the scripted readings in order.
    fn scripted(readings: &'static [u64]) -> impl FnMut() -> u64 {
        let mut readings = readings.iter().copied();
        move || readings.next().expect("a scripted reading")
    }

    #[test]
    fn a_tight_first_bracket_is_taken_at_once() {
        let mut walls = 0;
        let pair = bracketed(scripted(&[1_000, 1_040]), || {
            walls += 1;
            7
        });
        assert_eq!(walls, 1);
        assert_eq!(
            pair,
            ClockPair {
                mono_us: 1_020,
                wall_us: 7
            }
        );
    }

    #[test]
    fn wide_brackets_are_retried_four_times_and_the_tightest_is_kept() {
        // Five attempts, none within 50 µs; the third is the tightest.
        let mono = scripted(&[
            0, 500, 1_000, 1_300, 2_000, 2_090, 3_000, 3_200, 4_000, 4_400,
        ]);
        let mut wall = 100;
        let pair = bracketed(mono, || {
            wall += 1;
            wall
        });
        assert_eq!(wall, 105, "one first attempt and four retries");
        assert_eq!(
            pair,
            ClockPair {
                mono_us: 2_045,
                wall_us: 103
            }
        );
    }

    /// A procfs root holding `contents` as the boot identity.
    fn proc_with(contents: &str) -> tempfile::TempDir {
        let root = tempfile::tempdir().expect("tempdir");
        let dir = root.path().join("sys/kernel/random");
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join("boot_id"), contents).expect("write");
        root
    }

    #[test]
    fn a_boot_id_is_read_trimmed() {
        let root = proc_with("6f0c1d2e-3f40-4162-8384-95a6b7c8d9e0\n");
        assert_eq!(
            boot_id(root.path()).unwrap(),
            "6f0c1d2e-3f40-4162-8384-95a6b7c8d9e0"
        );
    }

    #[test]
    fn a_missing_or_malformed_boot_id_is_refused() {
        let empty = tempfile::tempdir().expect("tempdir");
        assert_eq!(
            boot_id(empty.path()).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        for bad in [
            "",
            "6F0C1D2E-3F40-4162-8384-95A6B7C8D9E0",
            "6f0c1d2e3f40416283849 5a6b7c8d9e0x",
            "6f0c1d2e-3f40-4162-8384-95a6b7c8d9e",
            "6f0c1d2e-3f40-4162-8384-95a6b7c8d9e0-0",
        ] {
            let root = proc_with(bad);
            let err = boot_id(root.path()).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{bad:?}");
            assert!(err.to_string().contains("not a boot identity"), "{err}");
        }
    }

    #[test]
    fn this_host_s_boot_id_is_well_formed() {
        let id = boot_id(Path::new(crate::PROC)).unwrap();
        assert_eq!(id.len(), 36, "{id}");
    }

    #[test]
    fn retrying_stops_at_the_first_bracket_within_50_us() {
        let mono = scripted(&[0, 500, 1_000, 1_050]);
        let pair = bracketed(mono, || 9);
        assert_eq!(pair.mono_us, 1_025);
    }
}
