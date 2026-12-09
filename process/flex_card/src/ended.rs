//! How a session or a capture ended: every failure it ended on.

/// Exit status after a clean stop: no failure.
pub const STOPPED: u8 = 0;

/// Exit status after any failure.
pub const FAILED: u8 = 1;

/// How a session ended: every failure it ended on, in the order found.
/// Empty after a clean stop.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Ended {
    pub failures: Vec<Failure>,
}

impl Ended {
    /// An ending on `failure` alone.
    pub fn on(failure: Failure) -> Ended {
        Ended {
            failures: vec![failure],
        }
    }

    /// [`STOPPED`] with no failure, [`FAILED`] otherwise.
    pub fn status(&self) -> u8 {
        if self.failures.is_empty() {
            STOPPED
        } else {
            FAILED
        }
    }
}

/// One failure a session ended on. Each has its line on stdout already.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// `capture_failed`.
    Capture {
        reason: capture_lines::FailReason,
        detail: String,
    },
    /// `routing_refused`.
    Routing {
        reason: route_lines::RefuseReason,
        detail: String,
    },
    /// `playback_failed` before the capture: the mixer, or the device's open.
    Playback {
        reason: playback_lines::FailReason,
        detail: String,
    },
    /// `front_end_failed`: the consumer failed or its thread would not start
    /// (`stalled` false), or it was given up as not keeping up, or its thread
    /// did not end within the stop bound (`stalled` true).
    FrontEnd { stalled: bool, detail: String },
    /// What runs beside the capture halted it; the line and the reason are
    /// the halting party's. `after` is the halt's.
    Halted { after: String },
    /// `routing_restore_failed`.
    RoutingNotRestored { detail: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_status_is_failed_for_any_failure_and_stopped_for_none() {
        assert_eq!(Ended::default().status(), STOPPED);
        assert_eq!(
            Ended::on(Failure::Halted {
                after: "x".to_owned()
            })
            .status(),
            FAILED
        );
    }
}
