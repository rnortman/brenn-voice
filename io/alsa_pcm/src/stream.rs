//! The capture path: a capture stream opened at a stream's spec, turned one
//! wait and one read at a time into input blocks and the gaps between them.
//! Nothing here names an `alsa` type.

use std::fmt;
use std::time::Duration;

use alsa::Direction;
use alsa::pcm::Format;
use audio_input::{
    CaptureAccounting, Gap, InputBlock, Lateness, LossCause, SampleFormat, StreamSpec, Waited,
};

use crate::capture::{ByteCapture, CaptureSource, Read, Wait};
use crate::{
    CardInfo, ClockPair, PcmError, PcmParams, SelectError, clock_pair, describe_supported,
    enumerate_cards, granted, open_pcm, select_one,
};

/// How long one wait for a period lasts before the turn returns.
pub const WAIT_TIMEOUT: Duration = Duration::from_millis(100);

/// Consecutive timed-out waits that end the capture: two seconds with no frame
/// from a device that owes one every period. Only a delivered period restarts
/// the count.
pub const STALL_TIMEOUTS: u32 = 20;

/// Periods in the device's buffer.
pub const BUFFER_PERIODS: u32 = 16;

/// The period demanded of a device at `rate_hz`: a 20 ms slice. `None` under
/// 50 Hz, where that is no frames.
pub fn period_frames(rate_hz: u32) -> Option<u32> {
    let period = rate_hz / 50;
    (period > 0).then_some(period)
}

/// What a capture stream was granted, read back from the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureGranted {
    pub rate_hz: u32,
    pub channels: u32,
    pub format: SampleFormat,
    pub period_frames: u32,
    pub buffer_frames: u32,
}

/// What was opened: the card it was found as, when it was found by name, the
/// device, and what the device granted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    pub card: Option<CardInfo>,
    pub device: String,
    pub granted: CaptureGranted,
}

/// What one turn of a capture stream came to.
#[derive(Debug)]
pub enum Captured<'a> {
    /// The frames one read delivered, borrowed from the capture's buffer.
    Block {
        block: InputBlock<'a>,
        lateness: Lateness,
        /// Frames waiting in the device's buffer when the read returned.
        backlog_frames: u32,
        /// The clocks, read directly after the read returned.
        read_at: ClockPair,
    },
    /// The stream failed and was recovered; the frames it lost are not counted.
    Gap {
        gap: Gap,
        /// ALSA's text for the failure.
        detail: String,
        at: ClockPair,
    },
    /// Nothing was delivered: the wait timed out, a signal woke it, or the read
    /// returned no frames.
    Idle,
}

/// Why a capture stream could not be opened, or could not continue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureError {
    /// The card list could not be read.
    Enumerate { detail: String },
    /// No single card answers to the name asked for.
    Select(SelectError),
    /// The device node would not open.
    Open { device: String, detail: String },
    /// The device refused the parameters, or granted others. `detail` names the
    /// device, what was demanded and what the device advertises.
    Params { device: String, detail: String },
    /// A wait or a read failed past recovery, or the stream would not start or
    /// stop, or a read delivered a partial frame.
    Stream { reason: String },
    /// The device delivered nothing for `timeouts` waits in a row.
    Stalled { waited_ms: u64, timeouts: u32 },
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Enumerate { detail } => write!(f, "cannot enumerate sound cards: {detail}"),
            Self::Select(e) => write!(f, "{e}"),
            Self::Open { device, detail } => write!(f, "cannot open {device}: {detail}"),
            Self::Params { detail, .. } => write!(f, "{detail}"),
            Self::Stream { reason } => write!(f, "stream stopped: {reason}"),
            Self::Stalled {
                waited_ms,
                timeouts,
            } => write!(
                f,
                "the device delivered nothing for {waited_ms} ms ({timeouts} waits in a row \
                 timed out)"
            ),
        }
    }
}

impl std::error::Error for CaptureError {}

/// A stream error from the seam, as the capture path reports it.
fn stream_error(e: PcmError) -> CaptureError {
    match e {
        PcmError::Stream { reason } => CaptureError::Stream { reason },
        other => CaptureError::Stream {
            reason: other.to_string(),
        },
    }
}

/// A turn's error after stopping the stream failed as well: both, in one
/// `Stream` error.
fn stop_failed_too(e: CaptureError, stop: PcmError) -> CaptureError {
    let first = match e {
        CaptureError::Stream { reason } => reason,
        other => other.to_string(),
    };
    let then = match stop {
        PcmError::Stream { reason } => reason,
        other => other.to_string(),
    };
    CaptureError::Stream {
        reason: format!("{first}; then {then}"),
    }
}

/// The loss a recovery's errno stands for.
fn loss_cause(errno: i32) -> LossCause {
    match errno {
        libc::EPIPE => LossCause::Overrun,
        libc::ESTRPIPE => LossCause::Suspend,
        _ => LossCause::TransferError,
    }
}

fn alsa_format(format: SampleFormat) -> Format {
    match format {
        SampleFormat::S16Le => Format::S16LE,
        SampleFormat::S32Le => Format::S32LE,
    }
}

/// A capture stream, turned into blocks and gaps.
///
/// One turn is one wait of at most [`WAIT_TIMEOUT`] and at most one read. The
/// caller looks at its stop flag between turns.
pub struct Capture<'s> {
    opened: Opened,
    turns: Turns<'s, ByteCapture>,
}

impl<'s> Capture<'s> {
    /// Find the one card whose name contains `needle` and open its `hw:` device
    /// at `spec`.
    pub fn open_card(needle: &str, spec: StreamSpec<'s>) -> Result<Self, CaptureError> {
        let cards = enumerate_cards().map_err(|e| CaptureError::Enumerate {
            detail: e.to_string(),
        })?;
        let card = select_one(&cards, needle).map_err(CaptureError::Select)?;
        Self::open(&card.hw_device(), Some(card.clone()), spec)
    }

    /// Open the PCM ALSA names `device` at `spec`.
    pub fn open_device(device: &str, spec: StreamSpec<'s>) -> Result<Self, CaptureError> {
        Self::open(device, None, spec)
    }

    /// Demand the spec's rate, channels and format, a period of
    /// [`period_frames`] and [`BUFFER_PERIODS`] periods, and refuse unless what
    /// the device grants is what was demanded. A name holding a NUL byte is
    /// refused as `Open` before ALSA is called.
    fn open(
        device: &str,
        card: Option<CardInfo>,
        spec: StreamSpec<'s>,
    ) -> Result<Self, CaptureError> {
        if device.contains('\0') {
            return Err(CaptureError::Open {
                device: device.to_string(),
                detail: "the name holds a NUL byte, which no ALSA name can".to_string(),
            });
        }
        let params_error = |detail: String| CaptureError::Params {
            device: device.to_string(),
            detail,
        };
        let period = period_frames(spec.rate_hz()).ok_or_else(|| {
            params_error(format!(
                "{device}: a rate of {} Hz gives a 20 ms period of no frames",
                spec.rate_hz()
            ))
        })?;
        let channels = u32::try_from(spec.channels())
            .map_err(|_| params_error(format!("{device}: {} channels", spec.channels())))?;
        let wanted = PcmParams {
            rate_hz: spec.rate_hz(),
            channels,
            format: alsa_format(spec.format()),
            period_frames: i64::from(period),
            periods: BUFFER_PERIODS,
        };
        let pcm = open_pcm(device, Direction::Capture, &wanted).map_err(|e| match e {
            PcmError::Open { source, .. } => CaptureError::Open {
                device: device.to_string(),
                detail: source.to_string(),
            },
            other => params_error(other.to_string()),
        })?;
        let g = granted(&pcm)
            .map_err(|e| params_error(format!("reading back what {device} granted failed: {e}")))?;
        let refused = |what: String| {
            params_error(format!(
                "{device} granted {what} where {wanted} was demanded\n  it advertises: {}",
                describe_supported(&pcm)
            ))
        };
        if g.rate_hz != wanted.rate_hz || g.channels != wanted.channels || g.format != wanted.format
        {
            return Err(refused(format!(
                "{} Hz {} {} ch",
                g.rate_hz, g.format, g.channels
            )));
        }
        if g.period_frames == 0 {
            return Err(refused("a period of no frames".to_string()));
        }
        let granted = CaptureGranted {
            rate_hz: g.rate_hz,
            channels: g.channels,
            format: spec.format(),
            period_frames: g.period_frames,
            buffer_frames: g.buffer_frames,
        };
        let source = ByteCapture::new(
            pcm,
            granted.period_frames,
            granted.buffer_frames,
            spec.frame_bytes(),
        );
        let turns = Turns::new(source, spec, granted.period_frames)?;
        Ok(Self {
            opened: Opened {
                card,
                device: device.to_string(),
                granted,
            },
            turns,
        })
    }

    /// What was opened and what it was granted.
    pub fn opened(&self) -> &Opened {
        &self.opened
    }

    /// Trigger the stream. The clocks are read directly after.
    pub fn start(&mut self) -> Result<ClockPair, CaptureError> {
        self.turns.start()
    }

    /// One wait and at most one read. A stream that fails past recovery or
    /// stalls is stopped before its error is returned; when that stop fails
    /// too, the error is a `Stream` error that carries both.
    pub fn turn(&mut self) -> Result<Captured<'_>, CaptureError> {
        self.turns.turn()
    }

    /// Stop the stream now. Frames still in the device's buffer are discarded.
    pub fn stop(&mut self) -> Result<(), CaptureError> {
        self.turns.stop()
    }

    /// Frames delivered since the stream opened: the stream index of the next
    /// block.
    pub fn position(&self) -> u64 {
        self.turns.accounting.position()
    }

    /// Gaps since the stream opened.
    pub fn gaps(&self) -> u64 {
        self.turns.accounting.gaps()
    }

    /// The stream the capture was opened at, which every block it returns
    /// carries.
    pub fn spec(&self) -> StreamSpec<'s> {
        self.turns.accounting.spec()
    }
}

/// The turn, written once over the source seam.
struct Turns<'s, S> {
    source: S,
    accounting: CaptureAccounting<'s>,
}

/// What a turn did to the stream, before the block is borrowed.
enum Advance {
    Idle,
    Gap {
        gap: Gap,
        detail: String,
        at: ClockPair,
    },
    Block {
        first_frame: u64,
        lateness: Lateness,
        backlog_frames: u32,
        read_at: ClockPair,
    },
}

impl<'s, S: CaptureSource> Turns<'s, S> {
    fn new(source: S, spec: StreamSpec<'s>, period_frames: u32) -> Result<Self, CaptureError> {
        let accounting =
            CaptureAccounting::new(spec, period_frames, STALL_TIMEOUTS).map_err(|e| {
                CaptureError::Stream {
                    reason: e.to_string(),
                }
            })?;
        Ok(Self { source, accounting })
    }

    fn start(&mut self) -> Result<ClockPair, CaptureError> {
        self.source.start().map_err(stream_error)?;
        Ok(clock_pair())
    }

    fn stop(&mut self) -> Result<(), CaptureError> {
        self.source.stop().map_err(stream_error)
    }

    fn turn(&mut self) -> Result<Captured<'_>, CaptureError> {
        let advance = match self.advance() {
            Ok(advance) => advance,
            Err(e) => {
                return Err(match self.source.stop() {
                    Ok(()) => e,
                    Err(stop) => stop_failed_too(e, stop),
                });
            }
        };
        Ok(match advance {
            Advance::Idle => Captured::Idle,
            Advance::Gap { gap, detail, at } => Captured::Gap { gap, detail, at },
            Advance::Block {
                first_frame,
                lateness,
                backlog_frames,
                read_at,
            } => Captured::Block {
                block: InputBlock::new(self.accounting.spec(), first_frame, self.source.period())
                    .expect("the accounting took these bytes as a block of whole frames"),
                lateness,
                backlog_frames,
                read_at,
            },
        })
    }

    /// One wait and at most one read, counted. The block, if any, is left in
    /// the source.
    fn advance(&mut self) -> Result<Advance, CaptureError> {
        let recovery = match self.source.wait(WAIT_TIMEOUT).map_err(stream_error)? {
            Wait::Interrupted => return Ok(Advance::Idle),
            Wait::TimedOut => {
                return match self.accounting.timed_out() {
                    Waited::Waiting => Ok(Advance::Idle),
                    Waited::Stalled => Err(CaptureError::Stalled {
                        waited_ms: WAIT_TIMEOUT.as_millis() as u64 * u64::from(STALL_TIMEOUTS),
                        timeouts: STALL_TIMEOUTS,
                    }),
                };
            }
            Wait::Recovered(r) => r,
            Wait::Ready => match self.source.read().map_err(stream_error)? {
                Read::Recovered(r) => r,
                Read::Period { backlog_frames } => {
                    let read_at = clock_pair();
                    let delivered = self
                        .accounting
                        .delivered(self.source.period(), backlog_frames)
                        .map_err(|e| CaptureError::Stream {
                            reason: e.to_string(),
                        })?;
                    return Ok(match delivered {
                        None => Advance::Idle,
                        Some((block, lateness)) => Advance::Block {
                            first_frame: block.first_frame(),
                            lateness,
                            backlog_frames,
                            read_at,
                        },
                    });
                }
            },
        };
        let at = clock_pair();
        Ok(Advance::Gap {
            gap: self.accounting.recovered(loss_cause(recovery.errno)),
            detail: recovery.detail,
            at,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use alsa::pcm::State;
    use audio_input::ChannelRole;

    use super::*;
    use crate::capture::Recovery;

    const RATE: u32 = 1000;
    const PERIOD: u32 = 20;

    enum Step {
        /// A read that delivers `frames` with `backlog` frames waiting behind it.
        Period {
            frames: usize,
            backlog: u32,
        },
        /// A read that fails and is recovered with `errno`.
        ReadRecovered(i32),
        /// A wait that fails and is recovered with `errno`.
        WaitRecovered(i32),
        TimedOut,
        /// A read that fails past recovery.
        Die,
        /// First in the script: the trigger fails.
        StartFails,
    }

    fn periods(n: usize) -> impl Iterator<Item = Step> {
        (0..n).map(|_| Step::Period {
            frames: PERIOD as usize,
            backlog: 0,
        })
    }

    /// Delivers the steps in order. Every delivered byte is its index in the
    /// delivered stream modulo 251, so a block's bytes say which frames they are.
    struct Script {
        steps: VecDeque<Step>,
        ready: Option<Step>,
        frame_bytes: usize,
        delivered_bytes: usize,
        buf: Vec<u8>,
        started: bool,
        stopped: bool,
        stop_fails: bool,
    }

    fn script(steps: Vec<Step>, frame_bytes: usize) -> Script {
        Script {
            steps: steps.into(),
            ready: None,
            frame_bytes,
            delivered_bytes: 0,
            buf: Vec::new(),
            started: false,
            stopped: false,
            stop_fails: false,
        }
    }

    fn recovery(errno: i32) -> Recovery {
        Recovery {
            errno,
            detail: format!("scripted failure, errno {errno}"),
        }
    }

    impl CaptureSource for Script {
        fn start(&mut self) -> Result<(), PcmError> {
            if matches!(self.steps.front(), Some(Step::StartFails)) {
                self.steps.pop_front();
                return Err(PcmError::Stream {
                    reason: "scripted: the stream would not start".to_owned(),
                });
            }
            self.started = true;
            Ok(())
        }

        fn wait(&mut self, _timeout: Duration) -> Result<Wait, PcmError> {
            assert!(self.started, "waited on a stream that was never started");
            match self.steps.pop_front().expect("waited past the script") {
                Step::TimedOut => Ok(Wait::TimedOut),
                Step::WaitRecovered(errno) => Ok(Wait::Recovered(recovery(errno))),
                Step::StartFails => unreachable!("only first in the script"),
                step => {
                    self.ready = Some(step);
                    Ok(Wait::Ready)
                }
            }
        }

        fn read(&mut self) -> Result<Read, PcmError> {
            self.buf.clear();
            match self.ready.take().expect("read without a Ready wait") {
                Step::Period { frames, backlog } => {
                    let n = frames * self.frame_bytes;
                    self.buf = (self.delivered_bytes..self.delivered_bytes + n)
                        .map(|i| (i % 251) as u8)
                        .collect();
                    self.delivered_bytes += n;
                    Ok(Read::Period {
                        backlog_frames: backlog,
                    })
                }
                Step::ReadRecovered(errno) => Ok(Read::Recovered(recovery(errno))),
                Step::Die => Err(PcmError::Stream {
                    reason: "scripted: recovery failed".to_owned(),
                }),
                _ => unreachable!("only reads are made ready"),
            }
        }

        fn period(&self) -> &[u8] {
            &self.buf
        }

        fn stop(&mut self) -> Result<(), PcmError> {
            if self.stop_fails {
                return Err(PcmError::Stream {
                    reason: "scripted: the stream would not stop".to_owned(),
                });
            }
            self.stopped = true;
            Ok(())
        }
    }

    /// A turn's outcome, owned.
    #[derive(Debug, PartialEq)]
    enum Seen {
        Block {
            first_frame: u64,
            bytes: Vec<u8>,
            lateness: Lateness,
            backlog_frames: u32,
        },
        Gap {
            gap: Gap,
            detail: String,
        },
        Idle,
    }

    struct Ran {
        seen: Vec<Seen>,
        error: Option<CaptureError>,
        turns: Turns<'static, Script>,
    }

    impl Ran {
        fn blocks(&self) -> Vec<(u64, usize)> {
            self.seen
                .iter()
                .filter_map(|s| match s {
                    Seen::Block {
                        first_frame, bytes, ..
                    } => Some((*first_frame, bytes.len() / self.frame_bytes())),
                    _ => None,
                })
                .collect()
        }

        fn gaps(&self) -> Vec<(LossCause, u64, Option<u64>)> {
            self.seen
                .iter()
                .filter_map(|s| match s {
                    Seen::Gap { gap, .. } => Some((gap.cause, gap.at_frame, gap.frames)),
                    _ => None,
                })
                .collect()
        }

        fn frame_bytes(&self) -> usize {
            self.turns.source.frame_bytes
        }

        fn error_text(&self) -> String {
            self.error.as_ref().expect("the stream ended").to_string()
        }

        /// Every block's bytes are the delivered frames its index names.
        fn assert_blocks_are_the_delivered_frames(&self) {
            for s in &self.seen {
                if let Seen::Block {
                    first_frame, bytes, ..
                } = s
                {
                    let start = *first_frame as usize * self.frame_bytes();
                    let want: Vec<u8> = (start..start + bytes.len())
                        .map(|i| (i % 251) as u8)
                        .collect();
                    assert_eq!(bytes, &want, "block at {first_frame}");
                }
            }
        }
    }

    const FLEX_ROLES: &[ChannelRole] = &[
        ChannelRole::Beam { index: 0 },
        ChannelRole::Beam { index: 1 },
        ChannelRole::Microphone { index: 0 },
        ChannelRole::Microphone { index: 1 },
        ChannelRole::Microphone { index: 2 },
        ChannelRole::Microphone { index: 3 },
    ];
    const TWO_MICS: &[ChannelRole] = &[
        ChannelRole::Microphone { index: 0 },
        ChannelRole::Microphone { index: 1 },
    ];

    /// Start, then turn until the script is spent or a turn fails, then stop a
    /// stream that did not fail.
    fn run_with(
        roles: &'static [ChannelRole],
        format: SampleFormat,
        period: u32,
        steps: Vec<Step>,
    ) -> Ran {
        let spec = StreamSpec::new(RATE, format, roles).expect("spec");
        let mut turns = Turns::new(script(steps, spec.frame_bytes()), spec, period).expect("turns");
        let mut seen = Vec::new();
        if let Err(e) = turns.start() {
            return Ran {
                seen,
                error: Some(e),
                turns,
            };
        }
        let mut error = None;
        while !turns.source.steps.is_empty() {
            match turns.turn() {
                Ok(Captured::Block {
                    block,
                    lateness,
                    backlog_frames,
                    ..
                }) => {
                    assert_eq!(block.spec().roles(), roles);
                    seen.push(Seen::Block {
                        first_frame: block.first_frame(),
                        bytes: block.bytes().to_vec(),
                        lateness,
                        backlog_frames,
                    });
                }
                Ok(Captured::Gap { gap, detail, .. }) => seen.push(Seen::Gap { gap, detail }),
                Ok(Captured::Idle) => seen.push(Seen::Idle),
                Err(e) => {
                    error = Some(e);
                    break;
                }
            }
        }
        if error.is_none() {
            turns.stop().expect("stop");
        }
        Ran { seen, error, turns }
    }

    fn run_steps(steps: Vec<Step>) -> Ran {
        run_with(TWO_MICS, SampleFormat::S16Le, PERIOD, steps)
    }

    fn every_frame_and_a_clean_stop(roles: &'static [ChannelRole], format: SampleFormat) {
        let ran = run_with(roles, format, PERIOD, periods(50).collect());
        assert!(ran.error.is_none(), "{:?}", ran.error);
        assert!(ran.turns.source.stopped, "the stream is stopped");
        let want: Vec<(u64, usize)> = (0..50).map(|i| (i * 20, PERIOD as usize)).collect();
        assert_eq!(ran.blocks(), want);
        assert!(ran.gaps().is_empty());
        assert_eq!(ran.turns.accounting.position(), u64::from(50 * PERIOD));
        ran.assert_blocks_are_the_delivered_frames();
    }

    #[test]
    fn six_channel_s16_records_every_frame_and_stops_cleanly() {
        every_frame_and_a_clean_stop(FLEX_ROLES, SampleFormat::S16Le);
    }

    #[test]
    fn two_channel_s32_records_every_frame_and_stops_cleanly() {
        every_frame_and_a_clean_stop(TWO_MICS, SampleFormat::S32Le);
    }

    #[test]
    fn each_errno_maps_to_its_cause() {
        let steps = periods(1)
            .chain([Step::ReadRecovered(libc::ESTRPIPE)])
            .chain(periods(1))
            .chain([Step::ReadRecovered(libc::EIO)])
            .chain(periods(1))
            .collect();
        assert_eq!(
            run_steps(steps).gaps(),
            [
                (LossCause::Suspend, 20, None),
                (LossCause::TransferError, 40, None)
            ]
        );
    }

    #[test]
    fn a_recovery_from_wait_is_a_gap_like_one_from_read() {
        let via = |step: Step| {
            let ran = run_steps(periods(3).chain([step]).chain(periods(2)).collect());
            for s in &ran.seen {
                if let Seen::Gap { detail, .. } = s {
                    assert!(detail.contains("errno"), "{detail}");
                }
            }
            (ran.gaps(), ran.turns.accounting.position())
        };
        let from_wait = via(Step::WaitRecovered(libc::EPIPE));
        assert_eq!(from_wait.0, [(LossCause::Overrun, 60, None)]);
        assert_eq!(from_wait, via(Step::ReadRecovered(libc::EPIPE)));
    }

    #[test]
    fn twenty_timeouts_in_a_row_end_the_stream() {
        let steps = periods(3)
            .chain((0..STALL_TIMEOUTS).map(|_| Step::TimedOut))
            .chain(periods(3))
            .collect();
        let ran = run_steps(steps);
        assert_eq!(
            ran.error,
            Some(CaptureError::Stalled {
                waited_ms: 2000,
                timeouts: STALL_TIMEOUTS
            })
        );
        assert!(
            ran.error_text().contains("delivered nothing"),
            "{}",
            ran.error_text()
        );
        assert_eq!(ran.turns.accounting.position(), 60);
        assert!(ran.turns.source.stopped, "a stalled stream is stopped");
    }

    #[test]
    fn a_stream_that_dies_ends_the_record_with_stream_died() {
        let ran = run_steps(periods(4).chain([Step::Die]).chain(periods(4)).collect());
        assert!(
            matches!(ran.error, Some(CaptureError::Stream { .. })),
            "{:?}",
            ran.error
        );
        assert!(
            ran.error_text().contains("recovery failed"),
            "{}",
            ran.error_text()
        );
        assert_eq!(ran.turns.accounting.position(), 80);
        assert!(ran.turns.source.stopped);
    }

    #[test]
    fn a_late_block_carries_its_backlog_and_each_late_run_is_announced_once() {
        let late = |backlog| Step::Period {
            frames: PERIOD as usize,
            backlog,
        };
        let steps = periods(2)
            .chain([late(PERIOD), late(3 * PERIOD), late(PERIOD)])
            .chain(periods(2))
            .chain([late(2 * PERIOD), late(PERIOD - 1)])
            .collect();
        let ran = run_steps(steps);
        let backlogs: Vec<u32> = ran
            .seen
            .iter()
            .filter_map(|s| match s {
                Seen::Block { backlog_frames, .. } => Some(*backlog_frames),
                _ => None,
            })
            .collect();
        assert_eq!(backlogs, [0, 0, 20, 60, 20, 0, 0, 40, 19]);
        let runs: Vec<u64> = ran
            .seen
            .iter()
            .filter_map(|s| match s {
                Seen::Block {
                    first_frame,
                    lateness: Lateness::LateRunStarts,
                    ..
                } => Some(*first_frame),
                _ => None,
            })
            .collect();
        assert_eq!(runs, [40, 140]);
        assert!(ran.gaps().is_empty());
    }

    #[test]
    fn a_stream_that_will_not_start_is_refused_before_any_record() {
        let ran = run_steps([Step::StartFails].into_iter().chain(periods(3)).collect());
        assert!(
            matches!(ran.error, Some(CaptureError::Stream { .. })),
            "{:?}",
            ran.error
        );
        assert!(
            ran.error_text().contains("would not start"),
            "{}",
            ran.error_text()
        );
        assert!(ran.seen.is_empty(), "nothing is yielded");
        assert!(!ran.turns.source.started);
    }

    #[test]
    fn a_read_that_delivers_nothing_is_idle_and_restarts_no_count() {
        let empty = || Step::Period {
            frames: 0,
            backlog: 0,
        };
        let steps = periods(2)
            .chain((0..STALL_TIMEOUTS).flat_map(|_| [empty(), Step::TimedOut]))
            .chain(periods(2))
            .collect();
        let ran = run_steps(steps);
        assert!(matches!(ran.error, Some(CaptureError::Stalled { .. })));
        assert_eq!(ran.blocks(), [(0, 20), (20, 20)]);
        assert_eq!(ran.turns.accounting.position(), 40);
    }

    #[test]
    fn lateness_is_judged_against_the_period_the_turns_were_given() {
        let late = |backlog| Step::Period {
            frames: 25,
            backlog,
        };
        let ran = run_with(
            TWO_MICS,
            SampleFormat::S16Le,
            25,
            vec![late(0), late(20), late(25)],
        );
        let lateness: Vec<Lateness> = ran
            .seen
            .iter()
            .filter_map(|s| match s {
                Seen::Block { lateness, .. } => Some(*lateness),
                _ => None,
            })
            .collect();
        assert_eq!(
            lateness,
            [Lateness::OnTime, Lateness::OnTime, Lateness::LateRunStarts]
        );
    }

    #[test]
    fn a_partial_frame_ends_the_stream() {
        // A frame of two S32 channels is eight bytes; the script delivers one
        // "frame" of four.
        let spec = StreamSpec::new(RATE, SampleFormat::S32Le, TWO_MICS).expect("spec");
        let one = Step::Period {
            frames: 1,
            backlog: 0,
        };
        let mut turns = Turns::new(script(vec![one], 4), spec, PERIOD).expect("turns");
        turns.start().expect("start");
        let err = turns.turn().expect_err("a partial frame");
        assert!(matches!(err, CaptureError::Stream { .. }), "{err:?}");
        assert_eq!(turns.accounting.position(), 0);
        assert!(turns.source.stopped, "a stream that fails is stopped");
    }

    #[test]
    fn a_stop_that_fails_after_a_failed_turn_is_in_the_error() {
        let spec = StreamSpec::new(RATE, SampleFormat::S16Le, TWO_MICS).expect("spec");
        let failing = |steps: Vec<Step>| {
            let mut source = script(steps, spec.frame_bytes());
            source.stop_fails = true;
            let mut turns = Turns::new(source, spec, PERIOD).expect("turns");
            turns.start().expect("start");
            loop {
                if let Err(e) = turns.turn() {
                    return e;
                }
            }
        };
        let died = failing(periods(1).chain([Step::Die]).collect());
        let stalled = failing((0..STALL_TIMEOUTS).map(|_| Step::TimedOut).collect());
        for (err, first) in [(died, "recovery failed"), (stalled, "delivered nothing")] {
            assert!(matches!(err, CaptureError::Stream { .. }), "{err:?}");
            let text = err.to_string();
            assert!(text.contains(first), "{text}");
            assert!(text.contains("would not stop"), "{text}");
        }
    }

    #[test]
    fn the_period_is_twenty_milliseconds() {
        assert_eq!(period_frames(16_000), Some(320));
        assert_eq!(period_frames(48_000), Some(960));
        assert_eq!(period_frames(50), Some(1));
    }

    #[test]
    fn no_period_where_the_rate_gives_none() {
        assert_eq!(period_frames(49), None);
    }

    #[test]
    fn errors_render_what_failed() {
        let stalled = CaptureError::Stalled {
            waited_ms: 2000,
            timeouts: 20,
        };
        assert_eq!(
            stalled.to_string(),
            "the device delivered nothing for 2000 ms (20 waits in a row timed out)"
        );
        let open = CaptureError::Open {
            device: "hw:2,0".into(),
            detail: "busy".into(),
        };
        assert_eq!(open.to_string(), "cannot open hw:2,0: busy");
    }

    // ── On the `null` device ─────────────────────────────────────────────────

    fn null(roles: &'static [ChannelRole], format: SampleFormat) -> Capture<'static> {
        let spec = StreamSpec::new(16_000, format, roles).expect("spec");
        Capture::open_device("null", spec)
            .expect("the ALSA configuration in force must define the `null` PCM")
    }

    fn the_null_device_grants_what_was_demanded(
        roles: &'static [ChannelRole],
        format: SampleFormat,
    ) {
        let capture = null(roles, format);
        assert_eq!(
            capture.opened(),
            &Opened {
                card: None,
                device: "null".to_string(),
                granted: CaptureGranted {
                    rate_hz: 16_000,
                    channels: roles.len() as u32,
                    format,
                    period_frames: 320,
                    buffer_frames: 320 * BUFFER_PERIODS,
                },
            }
        );
    }

    #[test]
    fn the_null_device_grants_six_channels_of_s16_le() {
        the_null_device_grants_what_was_demanded(FLEX_ROLES, SampleFormat::S16Le);
    }

    #[test]
    fn the_null_device_grants_two_channels_of_s32_le() {
        the_null_device_grants_what_was_demanded(TWO_MICS, SampleFormat::S32Le);
    }

    #[test]
    fn blocks_from_the_null_device_are_contiguous_from_frame_0() {
        let mut capture = null(FLEX_ROLES, SampleFormat::S16Le);
        capture.start().expect("start");
        let mut next = 0;
        let mut blocks = 0;
        while blocks < 10 {
            match capture.turn().expect("turn") {
                Captured::Block { block, .. } => {
                    assert_eq!(block.first_frame(), next);
                    assert_eq!(block.spec().roles(), FLEX_ROLES);
                    assert_eq!(block.bytes().len(), block.frames() * 12);
                    next = block.end_frame();
                    blocks += 1;
                }
                Captured::Idle => {}
                Captured::Gap { gap, detail, .. } => panic!("a gap on null: {gap:?} {detail}"),
            }
        }
        assert_eq!(capture.position(), next);
        assert_eq!(capture.gaps(), 0);
        capture.stop().expect("stop");
        assert_eq!(capture.turns.source.state(), State::Setup);
    }

    #[test]
    fn a_device_name_holding_a_nul_byte_is_refused_as_open() {
        let spec = StreamSpec::new(16_000, SampleFormat::S16Le, TWO_MICS).expect("spec");
        match Capture::open_device("nu\0ll", spec) {
            Err(CaptureError::Open { device, detail }) => {
                assert_eq!(device, "nu\0ll");
                assert!(detail.contains("NUL"), "{detail}");
            }
            Err(other) => panic!("expected Open, got {other:?}"),
            Ok(_) => panic!("a name holding a NUL byte was opened"),
        }
    }

    #[test]
    fn a_rate_under_50_hz_is_refused_as_parameters() {
        let spec = StreamSpec::new(49, SampleFormat::S16Le, TWO_MICS).expect("spec");
        match Capture::open_device("null", spec) {
            Err(CaptureError::Params { device, detail }) => {
                assert_eq!(device, "null");
                assert!(detail.contains("49 Hz"), "{detail}");
            }
            Err(other) => panic!("expected Params, got {other:?}"),
            Ok(_) => panic!("49 Hz was opened"),
        }
    }
}
