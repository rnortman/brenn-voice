//! Figures over an interval from what the front end says.
//!
//! - [`DepthMeter`] sums the canceller's [`Observation`]s per microphone, the
//!   adapting blocks apart from the held ones, and emits one [`IntervalDepth`]
//!   per microphone per interval.
//! - [`SpendMeter`] sums the time the front end spent on its blocks and emits
//!   one [`IntervalSpend`] per interval.
//!
//! Each is a value its caller owns, reads no clock and allocates nothing after
//! construction. Neither holds a decision: they sum and divide.

use std::fmt;

use brenn_acoustics::kalman_echo::Observation;
use brenn_stage::{Address, Addressed, MessageSink, Span};

/// Why a meter refused its configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FiguresError {
    /// An interval of no frames.
    ZeroInterval,
    /// A depth meter for no microphone.
    NoMics,
}

impl fmt::Display for FiguresError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroInterval => f.write_str("an interval is at least one frame"),
            Self::NoMics => f.write_str("a depth meter is for at least one microphone"),
        }
    }
}

impl std::error::Error for FiguresError {}

/// One microphone's cancellation over an interval.
///
/// The powers are means over the interval's blocks of the canceller's
/// per-block mean squares, the blocks it adapted on apart from those it held
/// on. The interval itself is the span of the [`Addressed`] that carries it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IntervalDepth {
    /// The microphone.
    pub mic: usize,
    /// Blocks on which the canceller adapted.
    pub adapting_blocks: u64,
    /// The mean of those blocks' microphone power.
    pub adapting_mic_power: f64,
    /// The mean of those blocks' output power.
    pub adapting_output_power: f64,
    /// Blocks on which the canceller held.
    pub held_blocks: u64,
    /// The mean of those blocks' microphone power.
    pub held_mic_power: f64,
    /// The mean of those blocks' output power.
    pub held_output_power: f64,
}

impl IntervalDepth {
    /// `10 log10(mic / output)` over the adapting blocks; `None` where there
    /// is none, or where either power is zero.
    pub fn adapting_depth_db(&self) -> Option<f64> {
        depth_db(
            self.adapting_blocks,
            self.adapting_mic_power,
            self.adapting_output_power,
        )
    }

    /// `10 log10(mic / output)` over the held blocks; `None` where there is
    /// none, or where either power is zero.
    pub fn held_depth_db(&self) -> Option<f64> {
        depth_db(
            self.held_blocks,
            self.held_mic_power,
            self.held_output_power,
        )
    }
}

fn depth_db(blocks: u64, mic: f64, output: f64) -> Option<f64> {
    (blocks > 0 && mic > 0.0 && output > 0.0).then(|| 10.0 * (mic / output).log10())
}

/// One microphone's running sums.
#[derive(Clone, Copy, Debug, Default)]
struct Sums {
    adapting_blocks: u64,
    adapting_mic: f64,
    adapting_output: f64,
    held_blocks: u64,
    held_mic: f64,
    held_output: f64,
}

impl Sums {
    fn mean(sum: f64, blocks: u64) -> f64 {
        if blocks == 0 {
            0.0
        } else {
            sum / blocks as f64
        }
    }

    fn depth(&self, mic: usize) -> IntervalDepth {
        IntervalDepth {
            mic,
            adapting_blocks: self.adapting_blocks,
            adapting_mic_power: Self::mean(self.adapting_mic, self.adapting_blocks),
            adapting_output_power: Self::mean(self.adapting_output, self.adapting_blocks),
            held_blocks: self.held_blocks,
            held_mic_power: Self::mean(self.held_mic, self.held_blocks),
            held_output_power: Self::mean(self.held_output, self.held_blocks),
        }
    }
}

/// The canceller's depth per microphone over intervals of its observations.
///
/// **Clocks.** The interval is counted in frames of the observations'
/// stream's clock, in one epoch: an interval opens at the first observation's
/// span start, and the first observation whose span starts `interval_frames`
/// or more after that closes it and opens the next. The observations of one
/// open interval are of one stream in one epoch, both read from each
/// observation's address, and their starts do not go back; another stream or
/// another epoch panics. A new epoch takes a finished meter: after
/// [`DepthMeter::finish`] no interval is open, and the next observation opens
/// one in whatever stream and epoch it states. A discontinuity needs no call:
/// the interval holds fewer blocks, and a jump in indices past the interval's
/// length closes it. The meter reads no clock.
#[derive(Clone, Debug)]
pub struct DepthMeter {
    interval_frames: u64,
    sums: Box<[Sums]>,
    /// The stream, epoch and interval's span so far, once an observation came.
    open: Option<Address>,
}

impl DepthMeter {
    /// A meter for microphones `0..mics` over intervals of `interval_frames`
    /// frames. Refuses no microphone and an interval of no frames.
    pub fn new(mics: usize, interval_frames: u64) -> Result<DepthMeter, FiguresError> {
        if mics == 0 {
            return Err(FiguresError::NoMics);
        }
        if interval_frames == 0 {
            return Err(FiguresError::ZeroInterval);
        }
        Ok(DepthMeter {
            interval_frames,
            sums: vec![Sums::default(); mics].into_boxed_slice(),
            open: None,
        })
    }

    /// Take one observation. When it starts `interval_frames` or more after
    /// the open interval's start, that interval is emitted first, one
    /// [`IntervalDepth`] per microphone in index order, under the
    /// observations' stream and epoch and the span from the interval's first
    /// block's start to its last block's end.
    ///
    /// # Panics
    ///
    /// On a microphone not below the meter's count, an observation of
    /// another stream or another epoch than the open interval's, or one that
    /// starts before the open interval does: each is a caller's defect.
    pub fn observe(
        &mut self,
        observation: &Addressed<Observation>,
        sink: &mut impl MessageSink<Addressed<IntervalDepth>>,
    ) {
        let mic = observation.body.mic;
        assert!(
            mic < self.sums.len(),
            "microphone {mic} observed by a meter of {} microphones",
            self.sums.len()
        );
        let at = observation.address;
        let span = at.span;
        if let Some(open) = self.open {
            assert_eq!(open.stream, at.stream, "an observation of another stream");
            assert!(
                open.epoch == at.epoch,
                "an observation of epoch {:#018x} in an interval open in epoch {:#018x}",
                at.epoch.0,
                open.epoch.0
            );
            assert!(
                span.start() >= open.span.start(),
                "an observation at {span} before the open interval {}",
                open.span
            );
            if span.start() - open.span.start() >= self.interval_frames {
                self.close(sink);
            }
        }
        let open = match self.open {
            Some(open) => {
                let end = open.span.end().max(span.end());
                Address {
                    span: Span::new(open.span.start(), end).expect("end not before start"),
                    ..open
                }
            }
            None => at,
        };
        self.open = Some(open);
        let sums = &mut self.sums[mic];
        let body = &observation.body;
        if body.held {
            sums.held_blocks += 1;
            sums.held_mic += f64::from(body.mic_power);
            sums.held_output += f64::from(body.output_power);
        } else {
            sums.adapting_blocks += 1;
            sums.adapting_mic += f64::from(body.mic_power);
            sums.adapting_output += f64::from(body.output_power);
        }
    }

    /// Emit the open interval, if one is open, and open none: the next
    /// observation may be of any stream and epoch.
    pub fn finish(&mut self, sink: &mut impl MessageSink<Addressed<IntervalDepth>>) {
        self.close(sink);
    }

    fn close(&mut self, sink: &mut impl MessageSink<Addressed<IntervalDepth>>) {
        let Some(address) = self.open.take() else {
            return;
        };
        for (mic, sums) in self.sums.iter_mut().enumerate() {
            sink.emit(Addressed {
                address,
                body: sums.depth(mic),
            });
            *sums = Sums::default();
        }
    }
}

/// The time the front end spent over an interval.
///
/// `frames` and `max_spent_frames` are counts of frames of the stream's
/// clock; `spent_us` and `max_spent_us` are microseconds of the host's
/// monotonic clock, as the caller read them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntervalSpend {
    /// The calls in the interval.
    pub blocks: u64,
    /// The frames they covered.
    pub frames: u64,
    /// The time they took in all.
    pub spent_us: u64,
    /// The slowest call's time.
    pub max_spent_us: u64,
    /// The slowest call's frames.
    pub max_spent_frames: u64,
}

/// Time spent per block over intervals of frames.
///
/// **Clocks.** Frames are of the stream's clock and are counts, not indices:
/// the meter knows no index, epoch or discontinuity, and an interval closes
/// when the frames added reach its length. `spent_us` is the host's monotonic
/// clock, read by the caller either side of each call; the meter reads no
/// clock.
#[derive(Clone, Copy, Debug)]
pub struct SpendMeter {
    interval_frames: u64,
    open: IntervalSpend,
}

impl SpendMeter {
    /// A meter over intervals of `interval_frames` frames. Refuses an interval
    /// of no frames.
    pub fn new(interval_frames: u64) -> Result<SpendMeter, FiguresError> {
        if interval_frames == 0 {
            return Err(FiguresError::ZeroInterval);
        }
        Ok(SpendMeter {
            interval_frames,
            open: EMPTY,
        })
    }

    /// One call that covered `frames` frames in `spent_us` microseconds. The
    /// interval it closes, when the frames added reach the interval's length.
    pub fn add(&mut self, frames: u64, spent_us: u64) -> Option<IntervalSpend> {
        let open = &mut self.open;
        open.blocks += 1;
        open.frames = open.frames.saturating_add(frames);
        open.spent_us = open.spent_us.saturating_add(spent_us);
        if open.blocks == 1 || spent_us > open.max_spent_us {
            open.max_spent_us = spent_us;
            open.max_spent_frames = frames;
        }
        (open.frames >= self.interval_frames).then(|| std::mem::replace(open, EMPTY))
    }

    /// The open interval, if any call was added since the last closed.
    pub fn finish(&mut self) -> Option<IntervalSpend> {
        (self.open.blocks > 0).then(|| std::mem::replace(&mut self.open, EMPTY))
    }
}

const EMPTY: IntervalSpend = IntervalSpend {
    blocks: 0,
    frames: 0,
    spent_us: 0,
    max_spent_us: 0,
    max_spent_frames: 0,
};

#[cfg(test)]
mod tests {
    use super::*;
    use brenn_stage::{EpochId, StreamKey};

    const KEY: StreamKey = StreamKey(7);
    const EPOCH: EpochId = EpochId(0x0123_4567_89ab_cdef);

    fn obs(
        start: u64,
        mic: usize,
        held: bool,
        mic_power: f32,
        output_power: f32,
    ) -> Addressed<Observation> {
        Addressed {
            address: Address {
                stream: KEY,
                epoch: EPOCH,
                span: Span::new(start, start + 256).unwrap(),
            },
            body: Observation {
                mic,
                held,
                mic_power,
                output_power,
            },
        }
    }

    fn observe_all(
        meter: &mut DepthMeter,
        all: &[Addressed<Observation>],
    ) -> Vec<Addressed<IntervalDepth>> {
        let mut out = Vec::new();
        for o in all {
            meter.observe(o, &mut |m| out.push(m));
        }
        out
    }

    #[test]
    fn new_refuses_no_mics_and_no_frames() {
        assert_eq!(DepthMeter::new(0, 10).unwrap_err(), FiguresError::NoMics);
        assert_eq!(
            DepthMeter::new(1, 0).unwrap_err(),
            FiguresError::ZeroInterval
        );
        assert_eq!(SpendMeter::new(0).unwrap_err(), FiguresError::ZeroInterval);
    }

    #[test]
    fn an_interval_closes_at_its_length_with_one_depth_per_mic() {
        let mut meter = DepthMeter::new(2, 512).unwrap();
        let mut all = Vec::new();
        for start in [0, 256, 512] {
            all.push(obs(start, 0, false, 1.0, 0.01));
            all.push(obs(start, 1, false, 4.0, 0.4));
        }
        let out = observe_all(&mut meter, &all);
        assert_eq!(out.len(), 2, "{out:?}");
        for (mic, m) in out.iter().enumerate() {
            assert_eq!(m.address.stream, KEY);
            assert_eq!(m.address.epoch, EPOCH);
            assert_eq!(m.address.span, Span::new(0, 512).unwrap());
            assert_eq!(m.body.mic, mic);
            assert_eq!(m.body.adapting_blocks, 2);
            assert_eq!(m.body.held_blocks, 0);
        }
        assert!((out[0].body.adapting_depth_db().unwrap() - 20.0).abs() < 1e-6);
        assert!((out[1].body.adapting_depth_db().unwrap() - 10.0).abs() < 1e-6);
        assert_eq!(out[0].body.held_depth_db(), None);

        // The observations at 512 opened the next interval; finish emits it.
        let mut rest = Vec::new();
        meter.finish(&mut |m| rest.push(m));
        assert_eq!(rest.len(), 2);
        assert_eq!(rest[0].address.span, Span::new(512, 768).unwrap());
        assert_eq!(rest[0].body.adapting_blocks, 1);
        let mut none = Vec::new();
        meter.finish(&mut |m| none.push(m));
        assert!(none.is_empty());
    }

    #[test]
    fn held_and_adapting_blocks_are_summed_apart() {
        let mut meter = DepthMeter::new(1, 10_000).unwrap();
        let out = observe_all(
            &mut meter,
            &[
                obs(0, 0, false, 2.0, 0.02),
                obs(256, 0, true, 1.0, 1.0),
                obs(512, 0, false, 4.0, 0.04),
                obs(768, 0, true, 3.0, 1.0),
            ],
        );
        assert!(out.is_empty());
        let mut done = Vec::new();
        meter.finish(&mut |m| done.push(m));
        let d = done[0].body;
        assert_eq!(d.adapting_blocks, 2);
        assert_eq!(d.adapting_mic_power, 3.0);
        assert!((d.adapting_output_power - 0.03).abs() < 1e-9);
        assert_eq!(d.held_blocks, 2);
        assert_eq!(d.held_mic_power, 2.0);
        assert_eq!(d.held_output_power, 1.0);
        assert!((d.adapting_depth_db().unwrap() - 20.0).abs() < 1e-6);
        assert!((d.held_depth_db().unwrap() - 10.0 * 2f64.log10()).abs() < 1e-9);
        assert_eq!(done[0].address.span, Span::new(0, 1024).unwrap());
    }

    #[test]
    fn no_depth_without_a_block_or_with_a_zero_power() {
        let mut meter = DepthMeter::new(2, 10_000).unwrap();
        observe_all(&mut meter, &[obs(0, 0, false, 1.0, 0.0)]);
        let mut done = Vec::new();
        meter.finish(&mut |m| done.push(m));
        assert_eq!(done[0].body.adapting_depth_db(), None, "output power zero");
        assert_eq!(done[1].body.adapting_blocks, 0);
        assert_eq!(done[1].body.adapting_depth_db(), None, "no block");
        assert_eq!(done[1].body.held_depth_db(), None);
        let zero_mic = IntervalDepth {
            mic: 0,
            adapting_blocks: 1,
            adapting_mic_power: 0.0,
            adapting_output_power: 1.0,
            held_blocks: 0,
            held_mic_power: 0.0,
            held_output_power: 0.0,
        };
        assert_eq!(zero_mic.adapting_depth_db(), None, "microphone power zero");
    }

    #[test]
    fn a_jump_in_indices_closes_the_interval() {
        let mut meter = DepthMeter::new(1, 1_000).unwrap();
        let out = observe_all(
            &mut meter,
            &[
                obs(0, 0, false, 1.0, 0.1),
                obs(256, 0, false, 1.0, 0.1),
                obs(50_000, 0, false, 1.0, 0.1),
            ],
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].address.span, Span::new(0, 512).unwrap());
        assert_eq!(out[0].body.adapting_blocks, 2);
    }

    #[test]
    #[should_panic(expected = "microphone 2")]
    fn a_mic_past_the_count_panics() {
        let mut meter = DepthMeter::new(2, 10).unwrap();
        observe_all(&mut meter, &[obs(0, 2, false, 1.0, 1.0)]);
    }

    #[test]
    #[should_panic(expected = "before the open interval")]
    fn an_observation_going_back_panics() {
        let mut meter = DepthMeter::new(1, 10_000).unwrap();
        observe_all(
            &mut meter,
            &[obs(512, 0, false, 1.0, 1.0), obs(0, 0, false, 1.0, 1.0)],
        );
    }

    #[test]
    #[should_panic(expected = "another stream")]
    fn an_observation_of_another_stream_panics() {
        let mut meter = DepthMeter::new(1, 10_000).unwrap();
        let mut other = obs(256, 0, false, 1.0, 1.0);
        other.address.stream = StreamKey(KEY.0 + 1);
        observe_all(&mut meter, &[obs(0, 0, false, 1.0, 1.0), other]);
    }

    /// An observation `start` frames in, in epoch `epoch`.
    fn in_epoch(start: u64, epoch: EpochId) -> Addressed<Observation> {
        let mut o = obs(start, 0, false, 1.0, 0.1);
        o.address.epoch = epoch;
        o
    }

    #[test]
    #[should_panic(
        expected = "an observation of epoch 0x0000000000000002 in an interval open in epoch 0x0123456789abcdef"
    )]
    fn an_observation_of_another_epoch_panics_naming_both() {
        let mut meter = DepthMeter::new(1, 10_000).unwrap();
        // Indices of the new epoch above the open interval's would otherwise
        // be summed into it.
        observe_all(
            &mut meter,
            &[obs(0, 0, false, 1.0, 1.0), in_epoch(512, EpochId(2))],
        );
    }

    #[test]
    #[should_panic(expected = "an observation of epoch")]
    fn an_observation_of_another_epoch_below_the_interval_panics_as_another_epoch() {
        let mut meter = DepthMeter::new(1, 10_000).unwrap();
        observe_all(
            &mut meter,
            &[obs(4096, 0, false, 1.0, 1.0), in_epoch(0, EpochId(2))],
        );
    }

    #[test]
    fn after_finish_an_observation_of_another_epoch_opens_an_interval() {
        let mut meter = DepthMeter::new(1, 10_000).unwrap();
        observe_all(&mut meter, &[obs(4096, 0, false, 1.0, 0.1)]);
        let mut first = Vec::new();
        meter.finish(&mut |m| first.push(m));
        assert_eq!(first[0].address.epoch, EPOCH);

        let later = EpochId(2);
        let out = observe_all(&mut meter, &[in_epoch(0, later), in_epoch(256, later)]);
        assert!(out.is_empty());
        let mut second = Vec::new();
        meter.finish(&mut |m| second.push(m));
        assert_eq!(second.len(), 1);
        assert_eq!(
            second[0].address,
            Address {
                stream: KEY,
                epoch: later,
                span: Span::new(0, 512).unwrap(),
            }
        );
        assert_eq!(second[0].body.adapting_blocks, 2);
    }

    #[test]
    fn the_spend_meter_totals_and_keeps_the_slowest() {
        let mut meter = SpendMeter::new(1_000).unwrap();
        assert_eq!(meter.add(320, 900), None);
        assert_eq!(meter.add(320, 2_500), None);
        assert_eq!(meter.add(100, 400), None);
        assert_eq!(
            meter.add(320, 1_000),
            Some(IntervalSpend {
                blocks: 4,
                frames: 1_060,
                spent_us: 4_800,
                max_spent_us: 2_500,
                max_spent_frames: 320,
            })
        );
        assert_eq!(meter.finish(), None);
        assert_eq!(meter.add(5, 0), None);
        assert_eq!(
            meter.finish(),
            Some(IntervalSpend {
                blocks: 1,
                frames: 5,
                spent_us: 0,
                max_spent_us: 0,
                max_spent_frames: 5,
            })
        );
        assert_eq!(meter.finish(), None);
    }
}
