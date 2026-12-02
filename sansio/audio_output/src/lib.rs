//! The output seam: [`FramesOut`], what interleaved 16-bit frames are written
//! through, and [`PlaybackFault`], what a write that placed nothing reports.
//! [`expand_mono_to_stereo`] puts one channel on both of a frame,
//! [`channels_fit`] says which channel counts a stream can play, and [`Play`]
//! plays frames it borrows or owns through the seam, one call per turn, its
//! caller owning the pacing.
//!
//! Nothing here waits, starts a thread, reads a clock or allocates.
//!
//! # Clocks
//!
//! Frames written through the seam are frames of the playback device's
//! clock, a clock of its own even on the capture's card: its count starts
//! when an idle stream takes its first frame. A stream is idle when never
//! written, drained to [`Drained::Idle`], or stopped, so the count starts
//! anew at the first write after each of those. An underrun is the device
//! having stopped with nothing left to play: the frames refused are offered
//! again and the write that takes them starts the count anew. Each such start
//! is a new epoch of the playback clock. An underrun is therefore not a
//! break: no counts go missing inside an epoch; one epoch ends and another
//! begins, and where the frames after it play is not known from any count
//! before it. No epoch of the playback clock has an identity: nothing mints
//! one and nothing reads one. The seam carries no index, stream key or rate.
//!
//! Nothing numbers the playback clock's frames, so that clock has no index
//! and no stream on it has a key. A play is placed in time only by the
//! capture-clock position and the host readings its caller records beside
//! it.

use std::fmt;

/// Why a write did not place its frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaybackFault {
    /// The device underran and was recovered. The frames were not taken; the
    /// caller offers them again, and the write that takes them starts a new
    /// epoch of the playback clock.
    Underrun,
    /// The stream cannot continue. Carries the device's reason.
    Fatal(String),
}

impl fmt::Display for PlaybackFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Underrun => write!(f, "the device underran"),
            Self::Fatal(why) => write!(f, "playback stopped: {why}"),
        }
    }
}

impl std::error::Error for PlaybackFault {}

/// What a drain found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drained {
    /// Frames already taken have yet to be played, or the implementation has
    /// yet to see that they have been. The playback clock's epoch goes on.
    Playing,
    /// The stream is idle again: the playback clock's epoch has ended, and
    /// the next write starts a new one.
    Idle,
}

/// Somewhere interleaved frames go: the seam between what decides what to
/// play and the device that plays it. No call waits.
///
/// The frames are of the playback device's clock, which the seam neither
/// numbers nor reads; its epochs are as the crate documentation states.
pub trait FramesOut {
    /// Offer interleaved whole frames; returns the frames taken, which may be
    /// fewer than offered and may be none. Takes what the device has room for
    /// now. Frames taken by an idle stream start a new epoch of the playback
    /// clock; the count returned is a count of frames and not an index.
    fn write_frames(&mut self, samples: &[i16]) -> Result<usize, PlaybackFault>;

    /// Called once per turn after the last write until it returns
    /// [`Drained::Idle`]. Nothing is written between the first call and `Idle`;
    /// a drain is cut short with [`stop`](Self::stop).
    fn drain(&mut self) -> Result<Drained, PlaybackFault>;

    /// Discard what has not been played and leave the stream idle, ending the
    /// playback clock's epoch.
    fn stop(&mut self) -> Result<(), PlaybackFault>;
}

/// Write each sample of `mono` to both channels of a frame of `out`; returns
/// the frames written.
///
/// Frame `i` of `out` is sample `i` of `mono`, index for index: the frames
/// are taken as consecutive frames of one clock, and nothing is resampled.
/// It reads no clock and no rate.
///
/// # Panics
/// When `out` cannot hold the frames.
pub fn expand_mono_to_stereo(mono: &[i16], out: &mut [i16]) -> usize {
    let frames = mono.len();
    assert!(
        out.len() >= frames * 2,
        "playback: {} slots cannot hold {frames} stereo frames",
        out.len()
    );
    for (frame, &sample) in out.as_chunks_mut::<2>().0.iter_mut().zip(mono) {
        *frame = [sample; 2];
    }
    frames
}

/// Whether frames of `channels` channels can be played on a stream of
/// `stream` channels: as they are when the counts are equal, or one channel
/// put on both of a two-channel stream by [`expand_mono_to_stereo`].
///
/// It compares two channel counts and reads no clock and no rate.
pub fn channels_fit(channels: u16, stream: u16) -> bool {
    channels == stream || (channels == 1 && stream == 2)
}

/// Why a play could not be made of the frames given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayError {
    /// A stream of no channels.
    NoChannels,
    /// No frames to play.
    NoFrames,
    /// The samples are not a whole number of frames.
    PartialFrame { samples: usize, channels: usize },
}

impl fmt::Display for PlayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoChannels => write!(f, "a play of no channels"),
            Self::NoFrames => write!(f, "a play of no frames"),
            Self::PartialFrame { samples, channels } => write!(
                f,
                "{samples} samples are not a whole number of {channels}-channel frames"
            ),
        }
    }
}

impl std::error::Error for PlayError {}

/// What one turn of a play did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayTurn {
    /// The device took `frames`, possibly none.
    Took { frames: usize },
    /// The device underran and was recovered; the same frames are offered on
    /// the next turn, and the write that takes them starts a new epoch of the
    /// playback clock.
    Underrun,
    /// Every frame was taken and the device is still playing them.
    Draining,
    /// The play is over.
    Ended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Writing,
    Draining,
    Ended,
}

/// One play of interleaved frames, through a [`FramesOut`]. `S` holds the
/// frames: a borrowed slice, or an owner such as `Arc<[i16]>` that keeps them
/// alive for as long as the play.
///
/// Each [`turn`](Self::turn) is one call to the seam: a write of everything
/// not yet taken while frames remain, then one drain per turn until the seam
/// says the stream is idle.
///
/// A play begins on an idle stream, and the write that starts it starts the
/// playback device's count anew: each play is a new epoch of the playback
/// clock, and each underrun inside a play ([`underruns`](Self::underruns)
/// counts them) starts one more. None of those epochs has an identity,
/// because nothing numbers or reads it. A play is placed in time only by the
/// capture-clock position and the host readings its caller records beside
/// it. It reads no clock and no rate.
#[derive(Debug)]
pub struct Play<S> {
    samples: S,
    channels: usize,
    taken: usize,
    underruns: u64,
    phase: Phase,
}

impl<S: AsRef<[i16]>> Play<S> {
    /// A play of `samples`, interleaved frames of `channels`. Refuses no
    /// channels, no frames, and a length that is not whole frames.
    pub fn new(samples: S, channels: usize) -> Result<Self, PlayError> {
        let len = samples.as_ref().len();
        if channels == 0 {
            return Err(PlayError::NoChannels);
        }
        if !len.is_multiple_of(channels) {
            return Err(PlayError::PartialFrame {
                samples: len,
                channels,
            });
        }
        if len == 0 {
            return Err(PlayError::NoFrames);
        }
        Ok(Self {
            samples,
            channels,
            taken: 0,
            underruns: 0,
            phase: Phase::Writing,
        })
    }

    /// One call to the seam. `Err` carries the device's reason; the play is
    /// then over.
    pub fn turn(&mut self, out: &mut impl FramesOut) -> Result<PlayTurn, String> {
        match self.phase {
            Phase::Ended => Ok(PlayTurn::Ended),
            Phase::Writing => {
                let offered = self.frames() - self.taken;
                match out.write_frames(&self.samples.as_ref()[self.taken * self.channels..]) {
                    Ok(n) if n > offered => {
                        self.phase = Phase::Ended;
                        Err(format!(
                            "the device took {n} frames where {offered} were offered"
                        ))
                    }
                    Ok(n) => {
                        self.taken += n;
                        if self.taken == self.frames() {
                            self.phase = Phase::Draining;
                        }
                        Ok(PlayTurn::Took { frames: n })
                    }
                    Err(fault) => self.fault(fault),
                }
            }
            Phase::Draining => match out.drain() {
                Ok(Drained::Playing) => Ok(PlayTurn::Draining),
                Ok(Drained::Idle) => {
                    self.phase = Phase::Ended;
                    Ok(PlayTurn::Ended)
                }
                Err(fault) => self.fault(fault),
            },
        }
    }

    /// An underrun is counted and the play goes on; anything else ends it.
    fn fault(&mut self, fault: PlaybackFault) -> Result<PlayTurn, String> {
        match fault {
            PlaybackFault::Underrun => {
                self.underruns += 1;
                Ok(PlayTurn::Underrun)
            }
            PlaybackFault::Fatal(why) => {
                self.phase = Phase::Ended;
                Err(why)
            }
        }
    }

    /// Stop the seam: what it has not played is discarded. The play is over.
    pub fn stop(&mut self, out: &mut impl FramesOut) -> Result<(), String> {
        self.phase = Phase::Ended;
        out.stop().map_err(|fault| match fault {
            PlaybackFault::Fatal(why) => why,
            other => other.to_string(),
        })
    }

    /// Frames in the play.
    pub fn frames(&self) -> usize {
        self.samples.as_ref().len() / self.channels
    }

    /// Frames the device has taken of this play: a count and not an index,
    /// since nothing numbers the playback clock's frames, and it may run over
    /// several epochs of that clock.
    pub fn frames_taken(&self) -> usize {
        self.taken
    }

    /// Underruns recovered from during the play: each began one more epoch
    /// of the playback clock.
    pub fn underruns(&self) -> u64 {
        self.underruns
    }

    /// Whether the play is over: played, stopped or dead.
    pub fn ended(&self) -> bool {
        self.phase == Phase::Ended
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    const CHANNELS: usize = 2;

    /// A device that records what it was given and can be told to misbehave.
    #[derive(Default)]
    struct FakeOut {
        written: Vec<i16>,
        /// Frames to accept per call, consumed in order; an exhausted script
        /// accepts everything offered.
        accept: VecDeque<usize>,
        /// Write calls after which an underrun is reported instead of a write.
        underrun_at: Vec<usize>,
        /// Write call at which the stream dies for good.
        fatal_at: Option<usize>,
        calls: usize,
        /// What each drain call returns, in order; an exhausted script is `Idle`.
        drains: VecDeque<Result<Drained, PlaybackFault>>,
        drain_calls: usize,
        stops: usize,
        /// Between a drain's first call and `Idle` or a stop.
        draining: bool,
        /// Writes made while draining: a caller that broke the contract.
        written_while_draining: usize,
    }

    impl FakeOut {
        /// The left channel of everything written.
        fn left(&self) -> Vec<i16> {
            self.written.iter().step_by(CHANNELS).copied().collect()
        }
    }

    impl FramesOut for FakeOut {
        fn write_frames(&mut self, samples: &[i16]) -> Result<usize, PlaybackFault> {
            if self.draining {
                self.written_while_draining += 1;
            }
            self.calls += 1;
            if Some(self.calls) == self.fatal_at {
                return Err(PlaybackFault::Fatal("the device went away".into()));
            }
            if self.underrun_at.contains(&self.calls) {
                return Err(PlaybackFault::Underrun);
            }
            let offered = samples.len() / CHANNELS;
            let accepted = self.accept.pop_front().unwrap_or(offered).min(offered);
            self.written
                .extend_from_slice(&samples[..accepted * CHANNELS]);
            Ok(accepted)
        }

        fn drain(&mut self) -> Result<Drained, PlaybackFault> {
            self.drain_calls += 1;
            let drained = self.drains.pop_front().unwrap_or(Ok(Drained::Idle));
            self.draining = drained != Ok(Drained::Idle);
            drained
        }

        fn stop(&mut self) -> Result<(), PlaybackFault> {
            self.stops += 1;
            self.draining = false;
            Ok(())
        }
    }

    /// `frames` stereo frames, each sample its own frame's index on both
    /// channels, so a reordering or a lost run is visible.
    fn frames(count: usize) -> Vec<i16> {
        let mono: Vec<i16> = (0..count as i16).collect();
        let mut out = vec![0; count * CHANNELS];
        expand_mono_to_stereo(&mono, &mut out);
        out
    }

    /// Turn until the play ends or fails; every turn's result.
    fn run<S: AsRef<[i16]>>(
        play: &mut Play<S>,
        out: &mut FakeOut,
    ) -> Vec<Result<PlayTurn, String>> {
        let mut turns = Vec::new();
        loop {
            let turn = play.turn(out);
            let done = !matches!(
                turn,
                Ok(PlayTurn::Took { .. } | PlayTurn::Underrun | PlayTurn::Draining)
            );
            turns.push(turn);
            if done {
                return turns;
            }
        }
    }

    #[test]
    fn every_sample_reaches_both_channels() {
        let mut out = [0i16; 6];
        let frames = expand_mono_to_stereo(&[100, 101, 102], &mut out);
        assert_eq!(frames, 3);
        assert_eq!(out, [100, 100, 101, 101, 102, 102]);
    }

    #[test]
    fn an_empty_run_expands_to_nothing_and_leaves_the_buffer_alone() {
        let mut out = [7i16; 2];
        assert_eq!(expand_mono_to_stereo(&[], &mut out), 0);
        assert_eq!(out, [7, 7]);
    }

    #[test]
    #[should_panic(expected = "cannot hold 3 stereo frames")]
    fn an_out_too_small_is_a_panic() {
        let mut out = [0i16; 5];
        expand_mono_to_stereo(&[1, 2, 3], &mut out);
    }

    #[test]
    fn a_stream_plays_its_own_channel_count_and_one_channel_on_two() {
        for (channels, stream) in [(1, 1), (2, 2), (6, 6), (1, 2)] {
            assert!(channels_fit(channels, stream), "{channels} on {stream}");
        }
        for (channels, stream) in [(2, 1), (1, 6), (3, 2), (0, 2), (2, 6)] {
            assert!(!channels_fit(channels, stream), "{channels} on {stream}");
        }
    }

    #[test]
    fn a_play_is_refused_with_no_channels_no_frames_or_a_partial_frame() {
        assert_eq!(Play::new(&[1, 2], 0).unwrap_err(), PlayError::NoChannels);
        assert_eq!(Play::new(&[], 2).unwrap_err(), PlayError::NoFrames);
        let partial = Play::new(&[1, 2, 3], 2).unwrap_err();
        assert_eq!(
            partial,
            PlayError::PartialFrame {
                samples: 3,
                channels: 2
            }
        );
        assert_eq!(
            partial.to_string(),
            "3 samples are not a whole number of 2-channel frames"
        );
    }

    #[test]
    fn a_short_write_is_resumed_where_it_stopped() {
        let samples = frames(100);
        let mut play = Play::new(&samples, CHANNELS).expect("play");
        let mut out = FakeOut {
            accept: [30, 0, 45, 1].into(),
            ..FakeOut::default()
        };
        let turns = run(&mut play, &mut out);
        assert_eq!(
            turns,
            [
                Ok(PlayTurn::Took { frames: 30 }),
                Ok(PlayTurn::Took { frames: 0 }),
                Ok(PlayTurn::Took { frames: 45 }),
                Ok(PlayTurn::Took { frames: 1 }),
                Ok(PlayTurn::Took { frames: 24 }),
                Ok(PlayTurn::Ended),
            ]
        );
        assert_eq!(out.written, samples, "everything written, in order, once");
        assert_eq!(play.frames_taken(), 100);
        assert_eq!(play.frames(), 100);
    }

    #[test]
    fn a_recovered_underrun_is_counted_and_the_same_frames_are_offered_again() {
        let samples = frames(50);
        let mut play = Play::new(&samples, CHANNELS).expect("play");
        let mut out = FakeOut {
            accept: [20].into(),
            underrun_at: vec![2],
            ..FakeOut::default()
        };
        let turns = run(&mut play, &mut out);
        assert_eq!(
            turns,
            [
                Ok(PlayTurn::Took { frames: 20 }),
                Ok(PlayTurn::Underrun),
                Ok(PlayTurn::Took { frames: 30 }),
                Ok(PlayTurn::Ended),
            ]
        );
        assert_eq!(play.underruns(), 1);
        assert_eq!(out.left(), (0..50).collect::<Vec<i16>>());
    }

    #[test]
    fn a_dead_stream_ends_the_play_with_the_devices_reason() {
        let samples = frames(50);
        let mut play = Play::new(&samples, CHANNELS).expect("play");
        let mut out = FakeOut {
            accept: [10, 15].into(),
            fatal_at: Some(3),
            ..FakeOut::default()
        };
        let turns = run(&mut play, &mut out);
        assert_eq!(turns.last(), Some(&Err("the device went away".to_string())));
        assert_eq!(play.frames_taken(), 25);
        assert!(play.ended());
        assert_eq!(play.turn(&mut out), Ok(PlayTurn::Ended));
        assert_eq!(out.calls, 3, "nothing is written after the stream died");
    }

    #[test]
    fn a_drain_that_fails_ends_the_play_with_the_devices_reason() {
        let samples = frames(5);
        let mut play = Play::new(&samples, CHANNELS).expect("play");
        let mut out = FakeOut {
            drains: [
                Ok(Drained::Playing),
                Err(PlaybackFault::Fatal("gone".into())),
            ]
            .into(),
            ..FakeOut::default()
        };
        let turns = run(&mut play, &mut out);
        assert_eq!(
            turns,
            [
                Ok(PlayTurn::Took { frames: 5 }),
                Ok(PlayTurn::Draining),
                Err("gone".to_string()),
            ]
        );
        assert!(play.ended());
    }

    #[test]
    fn a_stop_mid_play_stops_the_seam_and_nothing_is_written_after() {
        let samples = frames(100);
        let mut play = Play::new(&samples, CHANNELS).expect("play");
        let mut out = FakeOut {
            accept: [40].into(),
            ..FakeOut::default()
        };
        assert_eq!(play.turn(&mut out), Ok(PlayTurn::Took { frames: 40 }));
        play.stop(&mut out).expect("stop");
        assert_eq!(out.stops, 1);
        assert!(play.ended());
        assert_eq!(play.turn(&mut out), Ok(PlayTurn::Ended));
        assert_eq!(out.calls, 1);
        assert_eq!(out.drain_calls, 0);
        assert_eq!(play.frames_taken(), 40);
    }

    #[test]
    fn the_drain_is_turned_until_idle_then_the_play_stays_ended() {
        let samples = frames(10);
        let mut play = Play::new(&samples, CHANNELS).expect("play");
        let mut out = FakeOut {
            drains: [
                Ok(Drained::Playing),
                Ok(Drained::Playing),
                Ok(Drained::Idle),
            ]
            .into(),
            ..FakeOut::default()
        };
        let turns = run(&mut play, &mut out);
        assert_eq!(
            turns,
            [
                Ok(PlayTurn::Took { frames: 10 }),
                Ok(PlayTurn::Draining),
                Ok(PlayTurn::Draining),
                Ok(PlayTurn::Ended),
            ]
        );
        assert_eq!(out.drain_calls, 3);
        for _ in 0..3 {
            assert_eq!(play.turn(&mut out), Ok(PlayTurn::Ended));
        }
        assert_eq!(out.drain_calls, 3, "an ended play calls the seam no more");
        assert_eq!(
            out.written_while_draining, 0,
            "nothing written once draining"
        );
    }

    #[test]
    fn a_second_play_on_a_drained_seam_writes_nothing_while_draining() {
        let samples = frames(10);
        let mut out = FakeOut {
            drains: [Ok(Drained::Playing), Ok(Drained::Idle)].into(),
            ..FakeOut::default()
        };
        for _ in 0..2 {
            let mut play = Play::new(&samples, CHANNELS).expect("play");
            assert_eq!(run(&mut play, &mut out).last(), Some(&Ok(PlayTurn::Ended)));
        }
        assert_eq!(out.calls, 2, "the idle seam took the second play's write");
        assert_eq!(out.written_while_draining, 0);
    }

    #[test]
    fn a_play_that_owns_its_frames_plays_as_one_over_a_slice_does() {
        let samples = frames(100);
        let script = || FakeOut {
            accept: [30, 0, 45].into(),
            underrun_at: vec![4],
            drains: [Ok(Drained::Playing), Ok(Drained::Idle)].into(),
            ..FakeOut::default()
        };
        let mut borrowed_out = script();
        let mut borrowed = Play::new(samples.as_slice(), CHANNELS).expect("play");
        let borrowed_turns = run(&mut borrowed, &mut borrowed_out);

        let owned_samples: std::sync::Arc<[i16]> = samples.clone().into();
        let mut owned_out = script();
        let mut owned = Play::new(owned_samples, CHANNELS).expect("play");
        let owned_turns = run(&mut owned, &mut owned_out);

        assert_eq!(owned_turns, borrowed_turns);
        assert_eq!(owned_turns.last(), Some(&Ok(PlayTurn::Ended)));
        assert_eq!(owned_out.written, samples, "every frame, in order, once");
        assert_eq!(owned.frames(), 100);
        assert_eq!(owned.frames_taken(), 100);
        assert_eq!(owned.underruns(), 1);
    }

    #[test]
    fn a_device_that_takes_more_than_was_offered_ends_the_play() {
        struct Greedy;
        impl FramesOut for Greedy {
            fn write_frames(&mut self, samples: &[i16]) -> Result<usize, PlaybackFault> {
                Ok(samples.len())
            }
            fn drain(&mut self) -> Result<Drained, PlaybackFault> {
                Ok(Drained::Idle)
            }
            fn stop(&mut self) -> Result<(), PlaybackFault> {
                Ok(())
            }
        }
        let samples = frames(4);
        let mut play = Play::new(&samples, CHANNELS).expect("play");
        let err = play.turn(&mut Greedy).unwrap_err();
        assert_eq!(err, "the device took 8 frames where 4 were offered");
        assert!(play.ended());
    }

    #[test]
    fn faults_render_what_happened() {
        assert_eq!(PlaybackFault::Underrun.to_string(), "the device underran");
        assert_eq!(
            PlaybackFault::Fatal("gone".into()).to_string(),
            "playback stopped: gone"
        );
    }
}
