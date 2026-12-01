//! A capture stream's accounting: where each delivered block sits in the
//! stream, the gaps between them, late blocks, and a stream that has stalled.
//! It is driven by what a capture source reports and reads no clock.

use std::fmt;

use crate::block::{BlockError, Gap, InputBlock, LossCause, StreamSpec};

/// Whether a block was late, and whether it starts a run of late blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lateness {
    /// Less than a period was waiting behind the block.
    OnTime,
    /// Late, after an on-time block, a gap, or the stream's start.
    LateRunStarts,
    /// Late, after a late block.
    LateRunContinues,
}

/// What a wait that timed out means for the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Waited {
    /// Keep waiting.
    Waiting,
    /// The stream has delivered nothing for the stall count of waits in a row.
    Stalled,
}

/// One capture stream's position, gaps, late runs and timeouts.
///
/// Two streams are two values: nothing here is shared between them.
///
/// This value is where the count starts: its positions are frames of the
/// capture stream's clock from 0 at [`new`](Self::new), so one value is one
/// epoch of one clock. It names no stream key and no epoch, which the glue
/// holding it and a recording's header hold. It reads no clock;
/// `period_frames` and every backlog are counts of frames.
#[derive(Debug, Clone)]
pub struct CaptureAccounting<'s> {
    spec: StreamSpec<'s>,
    period_frames: u32,
    stall_timeouts: u32,
    /// The delivered-frame count: the stream index of the next block.
    position: u64,
    gaps: u64,
    /// Timed-out waits since the last delivery.
    timeouts: u32,
    /// The last block was late and no gap has come since.
    late: bool,
}

impl<'s> CaptureAccounting<'s> {
    /// `period_frames` is the period the source granted, against which a block
    /// is judged late; `stall_timeouts` is how many timed-out waits in a row
    /// mean the stream has stalled. Neither may be 0.
    pub fn new(
        spec: StreamSpec<'s>,
        period_frames: u32,
        stall_timeouts: u32,
    ) -> Result<Self, AccountingError> {
        if period_frames == 0 {
            return Err(AccountingError::ZeroPeriod);
        }
        if stall_timeouts == 0 {
            return Err(AccountingError::ZeroStallTimeouts);
        }
        Ok(Self {
            spec,
            period_frames,
            stall_timeouts,
            position: 0,
            gaps: 0,
            timeouts: 0,
            late: false,
        })
    }

    /// The stream this accounting counts.
    pub fn spec(&self) -> StreamSpec<'s> {
        self.spec
    }

    /// The source delivered `bytes`, with `backlog_frames` waiting behind them.
    ///
    /// No bytes is no block and changes nothing, the timeout count included.
    /// Otherwise the bytes are the block at the current position, the position
    /// advances past it, and the timeout count restarts. A block is late when a
    /// period or more was waiting behind it. Bytes that are not a whole number
    /// of frames are refused and change nothing.
    pub fn delivered<'a>(
        &mut self,
        bytes: &'a [u8],
        backlog_frames: u32,
    ) -> Result<Option<(InputBlock<'a>, Lateness)>, BlockError>
    where
        's: 'a,
    {
        if bytes.is_empty() {
            return Ok(None);
        }
        let block = InputBlock::new(self.spec, self.position, bytes)?;
        self.timeouts = 0;
        self.position = block.end_frame();
        let late = backlog_frames >= self.period_frames;
        let lateness = match (late, self.late) {
            (false, _) => Lateness::OnTime,
            (true, false) => Lateness::LateRunStarts,
            (true, true) => Lateness::LateRunContinues,
        };
        self.late = late;
        Ok(Some((block, lateness)))
    }

    /// The source failed and recovered: a gap of unknown length at the current
    /// position. The position does not advance, a late run ends, and the
    /// timeout count is left as it was.
    ///
    /// The gap is a break of the capture clock: the epoch does not change and
    /// the index carries on, but across it the index no longer measures
    /// elapsed time.
    pub fn recovered(&mut self, cause: LossCause) -> Gap {
        self.late = false;
        self.gaps += 1;
        Gap {
            at_frame: self.position,
            frames: None,
            cause,
        }
    }

    /// A wait for the source timed out. [`Waited::Stalled`] at the stall count
    /// in a row, and on every timeout after it until a delivery.
    pub fn timed_out(&mut self) -> Waited {
        self.timeouts = self.timeouts.saturating_add(1);
        if self.timeouts >= self.stall_timeouts {
            Waited::Stalled
        } else {
            Waited::Waiting
        }
    }

    /// Frames delivered so far: the stream index of the next block.
    pub fn position(&self) -> u64 {
        self.position
    }

    /// Gaps reported so far.
    pub fn gaps(&self) -> u64 {
        self.gaps
    }
}

/// Why an accounting was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountingError {
    ZeroPeriod,
    ZeroStallTimeouts,
}

impl fmt::Display for AccountingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroPeriod => f.write_str("a period is at least one frame"),
            Self::ZeroStallTimeouts => f.write_str("a stream stalls after at least one timeout"),
        }
    }
}

impl std::error::Error for AccountingError {}

/// A script of what a source reports drives an accounting as a capture loop
/// would, and every block, gap and lateness it returns is recorded.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::{ChannelRole, SampleFormat};

    const RATE: u32 = 1000;
    const PERIOD: u32 = 20;
    const STALL_TIMEOUTS: u32 = 20;

    const SIX: [ChannelRole; 6] = [
        ChannelRole::Beam { index: 0 },
        ChannelRole::Beam { index: 1 },
        ChannelRole::Microphone { index: 0 },
        ChannelRole::Microphone { index: 1 },
        ChannelRole::Microphone { index: 2 },
        ChannelRole::Microphone { index: 3 },
    ];
    const TWO: [ChannelRole; 2] = [
        ChannelRole::Microphone { index: 0 },
        ChannelRole::Microphone { index: 1 },
    ];

    enum Step {
        /// A read that delivers `frames` with `backlog` frames waiting behind it.
        Period {
            frames: usize,
            backlog: u32,
        },
        /// A wait or read that fails and is recovered.
        Recovered(LossCause),
        TimedOut,
    }

    fn periods(n: usize) -> impl Iterator<Item = Step> {
        (0..n).map(|_| Step::Period {
            frames: PERIOD as usize,
            backlog: 0,
        })
    }

    fn late(backlog: u32) -> Step {
        Step::Period {
            frames: PERIOD as usize,
            backlog,
        }
    }

    #[derive(Debug, PartialEq)]
    struct Delivered {
        first_frame: u64,
        frames: usize,
        lateness: Lateness,
        bytes: Vec<u8>,
    }

    #[derive(Debug, PartialEq)]
    enum Out {
        Block(Delivered),
        Gap(Gap),
    }

    struct Ran {
        out: Vec<Out>,
        /// The position at which the stream stalled, if it did.
        stalled_at: Option<u64>,
        position: u64,
        gaps: u64,
        frame_bytes: usize,
    }

    impl Ran {
        fn blocks(&self) -> Vec<&Delivered> {
            self.out
                .iter()
                .filter_map(|o| match o {
                    Out::Block(b) => Some(b),
                    Out::Gap(_) => None,
                })
                .collect()
        }

        fn gaps(&self) -> Vec<(LossCause, u64, Option<u64>)> {
            self.out
                .iter()
                .filter_map(|o| match o {
                    Out::Gap(g) => Some((g.cause, g.at_frame, g.frames)),
                    Out::Block(_) => None,
                })
                .collect()
        }

        /// Where each late run starts.
        fn late_runs(&self) -> Vec<u64> {
            self.blocks()
                .iter()
                .filter(|b| b.lateness == Lateness::LateRunStarts)
                .map(|b| b.first_frame)
                .collect()
        }

        /// Every block's bytes are the delivered bytes its frames name: each
        /// delivered byte is its index in the delivered stream modulo 251, and
        /// an unmeasured gap does not move the index.
        fn assert_blocks_are_the_delivered_frames(&self) {
            for b in self.blocks() {
                assert_eq!(
                    b.bytes,
                    expected_bytes(b.first_frame, b.frames as u64, self.frame_bytes),
                    "the block at {}",
                    b.first_frame
                );
            }
        }
    }

    fn expected_bytes(first_frame: u64, frames: u64, frame_bytes: usize) -> Vec<u8> {
        let start = first_frame as usize * frame_bytes;
        (start..start + frames as usize * frame_bytes)
            .map(|i| (i % 251) as u8)
            .collect()
    }

    /// Drives one accounting through `steps` as a capture loop does, until the
    /// steps end or the stream stalls.
    fn run_script(
        roles: &[ChannelRole],
        format: SampleFormat,
        period_frames: u32,
        steps: Vec<Step>,
    ) -> Ran {
        let spec = StreamSpec::new(RATE, format, roles).unwrap();
        let frame_bytes = spec.frame_bytes();
        let mut acc = CaptureAccounting::new(spec, period_frames, STALL_TIMEOUTS).unwrap();
        let mut delivered_bytes = 0usize;
        let mut out = Vec::new();
        let mut stalled_at = None;
        for step in steps {
            match step {
                Step::Period { frames, backlog } => {
                    let n = frames * frame_bytes;
                    let buf: Vec<u8> = (delivered_bytes..delivered_bytes + n)
                        .map(|i| (i % 251) as u8)
                        .collect();
                    delivered_bytes += n;
                    if let Some((block, lateness)) = acc.delivered(&buf, backlog).unwrap() {
                        out.push(Out::Block(Delivered {
                            first_frame: block.first_frame(),
                            frames: block.frames(),
                            lateness,
                            bytes: block.bytes().to_vec(),
                        }));
                    }
                }
                Step::Recovered(cause) => out.push(Out::Gap(acc.recovered(cause))),
                Step::TimedOut => {
                    if acc.timed_out() == Waited::Stalled {
                        stalled_at = Some(acc.position());
                        break;
                    }
                }
            }
        }
        Ran {
            out,
            stalled_at,
            position: acc.position(),
            gaps: acc.gaps(),
            frame_bytes,
        }
    }

    fn run_steps(steps: Vec<Step>) -> Ran {
        run_script(&SIX, SampleFormat::S16Le, PERIOD, steps)
    }

    fn every_frame_and_a_clean_stop(roles: &[ChannelRole], format: SampleFormat) {
        let ran = run_script(roles, format, PERIOD, periods(50).collect());
        assert_eq!(ran.stalled_at, None);
        assert_eq!(ran.position, u64::from(50 * PERIOD));
        assert_eq!(ran.gaps, 0);
        assert!(ran.gaps().is_empty());
        let firsts: Vec<u64> = ran.blocks().iter().map(|b| b.first_frame).collect();
        let expected: Vec<u64> = (0..50).map(|i| i * u64::from(PERIOD)).collect();
        assert_eq!(firsts, expected, "contiguous from frame 0");
        ran.assert_blocks_are_the_delivered_frames();
    }

    #[test]
    fn six_channel_s16_records_every_frame_and_stops_cleanly() {
        every_frame_and_a_clean_stop(&SIX, SampleFormat::S16Le);
    }

    #[test]
    fn two_channel_s32_records_every_frame_and_stops_cleanly() {
        every_frame_and_a_clean_stop(&TWO, SampleFormat::S32Le);
    }

    #[test]
    fn an_overrun_is_an_unmeasured_gap_at_its_position() {
        let steps = periods(5)
            .chain([Step::Recovered(LossCause::Overrun)])
            .chain(periods(5))
            .collect();
        let ran = run_steps(steps);
        assert_eq!(ran.gaps(), [(LossCause::Overrun, 100, None)]);
        // The index does not advance over audio nothing counted.
        let after = ran
            .out
            .iter()
            .skip_while(|o| !matches!(o, Out::Gap(_)))
            .find_map(|o| match o {
                Out::Block(b) => Some(b.first_frame),
                Out::Gap(_) => None,
            });
        assert_eq!(after, Some(100));
        assert_eq!(ran.position, 200);
        assert_eq!(ran.gaps, 1);
        ran.assert_blocks_are_the_delivered_frames();
    }

    #[test]
    fn a_short_read_is_a_short_block_and_no_gap() {
        let steps = periods(2)
            .chain([Step::Period {
                frames: 7,
                backlog: 0,
            }])
            .chain(periods(2))
            .collect();
        let ran = run_steps(steps);
        assert!(ran.gaps().is_empty());
        let short: Vec<(u64, usize)> = ran
            .blocks()
            .iter()
            .filter(|b| b.frames != PERIOD as usize)
            .map(|b| (b.first_frame, b.frames))
            .collect();
        assert_eq!(short, [(40, 7)]);
        assert_eq!(ran.position, 87);
        ran.assert_blocks_are_the_delivered_frames();
    }

    #[test]
    fn twenty_timeouts_in_a_row_end_the_stream() {
        let steps = periods(3)
            .chain((0..STALL_TIMEOUTS).map(|_| Step::TimedOut))
            .chain(periods(3))
            .collect();
        let ran = run_steps(steps);
        assert_eq!(ran.stalled_at, Some(60));
        assert_eq!(ran.position, 60);
    }

    #[test]
    fn a_stalled_stream_stays_stalled_until_a_delivery() {
        let spec = StreamSpec::new(RATE, SampleFormat::S16Le, &SIX).unwrap();
        let mut acc = CaptureAccounting::new(spec, PERIOD, 3).unwrap();
        assert_eq!(acc.timed_out(), Waited::Waiting);
        assert_eq!(acc.timed_out(), Waited::Waiting);
        assert_eq!(acc.timed_out(), Waited::Stalled);
        assert_eq!(acc.timed_out(), Waited::Stalled);
        acc.delivered(&[0; 12], 0).unwrap().unwrap();
        assert_eq!(acc.timed_out(), Waited::Waiting);
    }

    #[test]
    fn a_delivered_period_restarts_the_timeout_count() {
        let steps = (0..STALL_TIMEOUTS - 1)
            .map(|_| Step::TimedOut)
            .chain(periods(1))
            .chain((0..STALL_TIMEOUTS - 1).map(|_| Step::TimedOut))
            .chain(periods(1))
            .collect();
        let ran = run_steps(steps);
        assert_eq!(ran.stalled_at, None);
        assert_eq!(ran.position, 40);
    }

    #[test]
    fn a_recovery_does_not_restart_the_timeout_count() {
        let steps = (0..STALL_TIMEOUTS - 1)
            .map(|_| Step::TimedOut)
            .chain([Step::Recovered(LossCause::Overrun), Step::TimedOut])
            .chain(periods(1))
            .collect();
        let ran = run_steps(steps);
        assert_eq!(ran.stalled_at, Some(0));
    }

    #[test]
    fn a_late_block_carries_its_backlog_and_each_late_run_is_announced_once() {
        let steps = periods(2)
            .chain([late(PERIOD), late(3 * PERIOD), late(PERIOD)])
            .chain(periods(2))
            .chain([late(2 * PERIOD), late(PERIOD - 1)])
            .collect();
        let ran = run_steps(steps);
        assert_eq!(ran.late_runs(), [40, 140]);
        let lateness: Vec<Lateness> = ran.blocks().iter().map(|b| b.lateness).collect();
        use Lateness::*;
        assert_eq!(
            lateness,
            [
                OnTime,
                OnTime,
                LateRunStarts,
                LateRunContinues,
                LateRunContinues,
                OnTime,
                OnTime,
                LateRunStarts,
                OnTime
            ]
        );
        assert!(ran.gaps().is_empty());
    }

    #[test]
    fn a_read_that_delivers_nothing_is_no_block_and_no_period() {
        let empty = || Step::Period {
            frames: 0,
            backlog: 0,
        };
        // Twenty timeouts with an empty read between each: the empty reads do
        // not restart the count.
        let steps = periods(2)
            .chain((0..STALL_TIMEOUTS).flat_map(|_| [empty(), Step::TimedOut]))
            .chain(periods(2))
            .collect();
        let ran = run_steps(steps);
        assert_eq!(ran.stalled_at, Some(40));
        assert_eq!(ran.blocks().len(), 2);
        assert!(ran.blocks().iter().all(|b| b.frames == PERIOD as usize));
        assert_eq!(ran.position, 40);
    }

    #[test]
    fn a_gap_between_late_blocks_starts_a_new_late_run() {
        let steps = periods(1)
            .chain([
                late(PERIOD),
                Step::Recovered(LossCause::Overrun),
                late(PERIOD),
            ])
            .chain(periods(1))
            .collect();
        let ran = run_steps(steps);
        assert_eq!(ran.late_runs(), [20, 40]);
    }

    #[test]
    fn a_block_is_late_against_the_granted_period_not_the_one_asked_for() {
        // 1 kHz asks for a 20-frame period; the device granted 25. A backlog of
        // 20 is not a period behind, one of 25 is.
        let read = |backlog| Step::Period {
            frames: 25,
            backlog,
        };
        let steps = vec![read(0), read(20), read(25), read(0)];
        let ran = run_script(&SIX, SampleFormat::S16Le, 25, steps);
        assert_eq!(ran.late_runs(), [50]);
        assert!(ran.blocks().iter().all(|b| b.frames == 25));
    }

    #[test]
    fn several_recoveries_in_a_row_are_gaps_at_one_frame() {
        let steps = periods(1)
            .chain([
                Step::Recovered(LossCause::Suspend),
                Step::Recovered(LossCause::TransferError),
            ])
            .chain(periods(1))
            .collect();
        let ran = run_steps(steps);
        assert_eq!(
            ran.gaps(),
            [
                (LossCause::Suspend, 20, None),
                (LossCause::TransferError, 20, None)
            ]
        );
        assert_eq!(ran.gaps, 2);
        assert_eq!(ran.position, 40);
    }

    #[test]
    fn a_partial_frame_is_refused_and_counts_nothing() {
        let spec = StreamSpec::new(RATE, SampleFormat::S16Le, &SIX).unwrap();
        let mut acc = CaptureAccounting::new(spec, PERIOD, 2).unwrap();
        acc.delivered(&[0; 24], 0).unwrap().unwrap();
        assert_eq!(acc.timed_out(), Waited::Waiting);
        assert_eq!(
            acc.delivered(&[0; 13], 0),
            Err(BlockError::PartialFrame {
                bytes: 13,
                frame_bytes: 12
            })
        );
        assert_eq!(acc.position(), 2);
        assert_eq!(
            acc.timed_out(),
            Waited::Stalled,
            "the count was not restarted"
        );
    }

    #[test]
    fn an_accounting_refuses_a_zero_period_or_stall_count() {
        let spec = StreamSpec::new(RATE, SampleFormat::S16Le, &SIX).unwrap();
        assert_eq!(
            CaptureAccounting::new(spec, 0, 20).unwrap_err(),
            AccountingError::ZeroPeriod
        );
        assert_eq!(
            CaptureAccounting::new(spec, 20, 0).unwrap_err(),
            AccountingError::ZeroStallTimeouts
        );
    }
}
