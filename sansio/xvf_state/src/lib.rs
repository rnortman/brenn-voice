//! The XVF3800's state read under a bound, over any control transport, and the
//! frame log header's record of it.
//!
//! - [`read_bounded`]: the state read behind a stop flag and
//!   [`STATE_READ_BUDGET`], as the header's [`DeviceState`].
//! - [`decode`]: a register's payload as the record's `value`.
//!
//! The read is bounded: no transfer begins once [`STATE_READ_BUDGET`] has
//! passed since the reading taken directly before the first, and none begins
//! once the stop flag is set. A transfer in flight is not cut; the transport's
//! own timeout bounds it.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use audio_input::ClockPair;
use frame_log::{
    CutShortWhy, DeviceState, RegisterEntry, RegisterReading, RegisterRefusal, UnavailableWhy,
};
use xvf3800_ctrl::state::{KIND, Kind, Reading, Refusal, Register, read_state};
use xvf3800_ctrl::{ControlRead, decode_f32, decode_i32};

#[cfg(test)]
mod tests;

/// How long transfers of the state read may keep beginning, on the clock
/// [`read_bounded`] is given, from the reading taken directly before the first.
/// A transfer in flight when it passes is not cut, so a read ends within this
/// budget, one transfer's timeout and one retry delay of that reading.
pub const STATE_READ_BUDGET: Duration = Duration::from_secs(2);

/// Why the gated reader made no transfer, or why a transfer it forwarded is
/// not the device's failure.
#[derive(Debug)]
enum Cut<E> {
    /// The budget had passed.
    Deadline,
    /// The stop flag was set; `interrupted` holds the error of a transfer the
    /// stop's signal interrupted in flight.
    Stopped { interrupted: Option<E> },
}

/// The gated reader's error: the reader's own, or a cut.
#[derive(Debug)]
enum Gated<E> {
    Reader(E),
    Cut(Cut<E>),
}

/// The last transfer forwarded for the register in progress: its attempt
/// number and the status it answered.
#[derive(Debug, Clone, Copy)]
struct Forwarded {
    register: (u8, u8),
    attempt: u32,
    status: u8,
}

/// The opened reader behind the stop flag and the budget: each transfer is
/// asked of both before it is forwarded.
struct Gate<'a, R, C, I> {
    reader: R,
    stop: &'a AtomicBool,
    clock: &'a C,
    interrupted: &'a I,
    begun_mono_us: u64,
    budget_us: u64,
    last: Option<Forwarded>,
}

impl<R, C, I> ControlRead for Gate<'_, R, C, I>
where
    R: ControlRead,
    C: Fn() -> ClockPair,
    I: Fn(&R::Error) -> bool,
{
    type Error = Gated<R::Error>;

    fn control_read_once(
        &mut self,
        resid: u8,
        cmd: u8,
        payload: &mut [u8],
        attempt: u32,
    ) -> Result<u8, Self::Error> {
        if self.last.is_some_and(|f| f.register != (resid, cmd)) {
            self.last = None;
        }
        if self.stop.load(Ordering::SeqCst) {
            return Err(Gated::Cut(Cut::Stopped { interrupted: None }));
        }
        let elapsed = (self.clock)().mono_us.saturating_sub(self.begun_mono_us);
        if elapsed >= self.budget_us {
            return Err(Gated::Cut(Cut::Deadline));
        }
        match self.reader.control_read_once(resid, cmd, payload, attempt) {
            Ok(status) => {
                self.last = Some(Forwarded {
                    register: (resid, cmd),
                    attempt,
                    status,
                });
                Ok(status)
            }
            Err(e) if (self.interrupted)(&e) && self.stop.load(Ordering::SeqCst) => {
                Err(Gated::Cut(Cut::Stopped {
                    interrupted: Some(e),
                }))
            }
            Err(e) => Err(Gated::Reader(e)),
        }
    }

    fn delay_ms(&mut self, ms: u32) {
        self.reader.delay_ms(ms);
    }

    fn refused(err: &Self::Error) -> bool {
        match err {
            Gated::Reader(e) => R::refused(e),
            Gated::Cut(_) => false,
        }
    }
}

/// The record's `detail` for a read cut at `register`.
fn cut_detail<E: fmt::Display>(
    cut: &Cut<E>,
    register: &Register,
    last: Option<Forwarded>,
) -> String {
    let budget = STATE_READ_BUDGET.as_secs_f64();
    let reason = match cut {
        Cut::Deadline => format!("the state read's {budget} s had passed"),
        Cut::Stopped { interrupted: None } => "the recorder was told to stop".to_owned(),
        Cut::Stopped {
            interrupted: Some(e),
        } => format!("the recorder was told to stop, and the signal interrupted a transfer: {e}"),
    };
    let transfers = match last {
        Some(f) if f.register == (register.resid, register.cmd) => format!(
            "after {} transfer{} answering status {}",
            f.attempt,
            if f.attempt == 1 { "" } else { "s" },
            f.status
        ),
        _ => "with no transfer answered for it".to_owned(),
    };
    format!(
        "{reason}; cut at {} (resid {}, cmd {}) {transfers}",
        register.name, register.resid, register.cmd
    )
}

/// Read the chip's state through `reader`, taking `clock` directly before the
/// first transfer and after the last. No transfer begins once `stop` is set or
/// [`STATE_READ_BUDGET`] has passed; a read cut either way is `cut_short` with
/// the registers it completed. A failed transfer ends the read as
/// `unavailable`/`transfer`, except one `interrupted` says the system
/// interrupted while `stop` is set, which is a stop.
///
/// The state is `read`, `cut_short` or `unavailable`/`transfer`, and nothing
/// else.
///
/// The budget is measured on the monotonic reading of `clock`, the host's
/// `CLOCK_MONOTONIC` outside tests, and the readings the state records are
/// that clock's monotonic and wall readings. A step of the wall reading does
/// not move the budget.
pub fn read_bounded<R, C, I>(reader: R, clock: C, stop: &AtomicBool, interrupted: I) -> DeviceState
where
    R: ControlRead,
    R::Error: fmt::Display,
    C: Fn() -> ClockPair,
    I: Fn(&R::Error) -> bool,
{
    let begun = clock();
    let mut gate = Gate {
        reader,
        stop,
        clock: &clock,
        interrupted: &interrupted,
        begun_mono_us: begun.mono_us,
        budget_us: u64::try_from(STATE_READ_BUDGET.as_micros()).expect("the budget fits u64"),
        last: None,
    };
    let read = read_state(&mut gate);
    let ended = clock();
    match read {
        Ok(chip) => DeviceState::Read {
            kind: KIND.to_owned(),
            begun_mono_us: begun.mono_us,
            ended_mono_us: ended.mono_us,
            wall_us: begun.wall_us,
            registers: registers(chip.entries()),
        },
        Err(failure) => {
            let r = failure.register;
            match failure.error {
                Gated::Reader(error) => DeviceState::Unavailable {
                    why: UnavailableWhy::Transfer,
                    detail: format!(
                        "reading {} (resid {}, cmd {}) failed: {error}",
                        r.name, r.resid, r.cmd
                    ),
                    kind: Some(KIND.to_owned()),
                    begun_mono_us: Some(begun.mono_us),
                    wall_us: Some(begun.wall_us),
                },
                Gated::Cut(cut) => DeviceState::CutShort {
                    why: match cut {
                        Cut::Deadline => CutShortWhy::Deadline,
                        Cut::Stopped { .. } => CutShortWhy::Stopped,
                    },
                    at: r.name.to_owned(),
                    detail: cut_detail(&cut, r, gate.last),
                    kind: KIND.to_owned(),
                    begun_mono_us: begun.mono_us,
                    ended_mono_us: ended.mono_us,
                    wall_us: begun.wall_us,
                    registers: registers(failure.completed.entries()),
                },
            }
        }
    }
}

/// The record's registers: each payload as lowercase hex beside its decoded
/// value, or the chip's refusal.
fn registers<'a>(
    entries: impl Iterator<Item = (&'static Register, &'a Reading)>,
) -> BTreeMap<String, RegisterEntry> {
    entries
        .map(|(register, reading)| {
            let reading = match reading {
                Reading::Payload { buf, len } => {
                    let payload = &buf[..*len];
                    RegisterReading::Read {
                        bytes: payload.iter().map(|b| format!("{b:02x}")).collect(),
                        value: decode(register.kind, payload),
                    }
                }
                Reading::Refused(Refusal::Status { status, attempts }) => {
                    RegisterReading::Refused {
                        refused: RegisterRefusal::Status {
                            status: *status,
                            attempts: *attempts,
                        },
                    }
                }
                Reading::Refused(Refusal::Declined) => RegisterReading::Refused {
                    refused: RegisterRefusal::Declined,
                },
            };
            (
                register.name.to_owned(),
                RegisterEntry {
                    resid: register.resid,
                    cmd: register.cmd,
                    reading,
                },
            )
        })
        .collect()
}

/// `payload` decoded by `kind`, as the record's `value` holds it. A scalar of the
/// wrong length is a defect in the register table, whose test holds every scalar
/// to four bytes.
pub fn decode(kind: Kind, payload: &[u8]) -> serde_json::Value {
    let four = || -> &[u8; 4] { payload.try_into().expect("a scalar register is four bytes") };
    match kind {
        Kind::U8s => serde_json::Value::from(payload.to_vec()),
        Kind::Ascii => {
            let end = payload
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(payload.len());
            serde_json::Value::from(String::from_utf8_lossy(&payload[..end]).into_owned())
        }
        Kind::I32 => serde_json::Value::from(decode_i32(four())),
        Kind::F32 => {
            let x = decode_f32(four());
            // The shortest decimal that reads back as this `f32`, so 1.9 is
            // written 1.9 and not as the nearest `f64` to the `f32`.
            format!("{x}")
                .parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map_or(serde_json::Value::Null, serde_json::Value::Number)
        }
    }
}
