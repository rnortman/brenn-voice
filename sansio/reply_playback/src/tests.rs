use std::collections::VecDeque;

use audio_output::{Drained, PlaybackFault};

use super::*;

/// The stream most tests play through: one channel, so a sample is a frame.
const MONO: Shape = Shape {
    rate_hz: 16_000,
    channels: 1,
};

const STEREO: Shape = Shape {
    rate_hz: 16_000,
    channels: 2,
};

/// One call the queue made to the seam, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Call {
    Write { offered: usize, took: usize },
    Underrun,
    Fatal,
    Drain(Drained),
    DrainFailed,
    Stop,
}

/// A seam that records every call and every sample it took, and can be told
/// to take short writes, underrun, die, keep draining or fail a stop.
// TODO(reuse-third-scripted-frames-out-fake): one scripted seam for this
// suite and `flex_capture`'s.
#[derive(Default)]
struct FakeOut {
    channels: usize,
    written: Vec<i16>,
    calls: Vec<Call>,
    /// Frames to take per write, in order; an exhausted script takes all.
    accept: VecDeque<usize>,
    /// Writes (counted from 1) that underrun instead.
    underrun_at: Vec<usize>,
    /// The write (counted from 1) at which the stream dies.
    fatal_at: Option<usize>,
    /// What each drain returns, in order; an exhausted script is `Idle`.
    drains: VecDeque<Result<Drained, PlaybackFault>>,
    /// Whether a stop fails, the stream dying.
    stop_fails: bool,
    writes: usize,
}

impl FakeOut {
    fn new(channels: usize) -> Self {
        Self {
            channels,
            ..Self::default()
        }
    }

    fn stops(&self) -> usize {
        self.calls.iter().filter(|c| **c == Call::Stop).count()
    }
}

impl FramesOut for FakeOut {
    fn write_frames(&mut self, samples: &[i16]) -> Result<usize, PlaybackFault> {
        self.writes += 1;
        if Some(self.writes) == self.fatal_at {
            self.calls.push(Call::Fatal);
            return Err(PlaybackFault::Fatal("the device went away".into()));
        }
        if self.underrun_at.contains(&self.writes) {
            self.calls.push(Call::Underrun);
            return Err(PlaybackFault::Underrun);
        }
        let offered = samples.len() / self.channels;
        let took = self.accept.pop_front().unwrap_or(offered).min(offered);
        self.written
            .extend_from_slice(&samples[..took * self.channels]);
        self.calls.push(Call::Write { offered, took });
        Ok(took)
    }

    fn drain(&mut self) -> Result<Drained, PlaybackFault> {
        let drained = self.drains.pop_front().unwrap_or(Ok(Drained::Idle));
        self.calls.push(match &drained {
            Ok(d) => Call::Drain(*d),
            Err(_) => Call::DrainFailed,
        });
        drained
    }

    fn stop(&mut self) -> Result<(), PlaybackFault> {
        self.calls.push(Call::Stop);
        if self.stop_fails {
            return Err(PlaybackFault::Fatal("the stop failed".into()));
        }
        Ok(())
    }
}

/// An event, owned, so a test can hold what was said.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Said {
    Started {
        play: u64,
        owner: u64,
        frames: u64,
    },
    Underrun {
        play: u64,
        owner: u64,
        frames_taken: u64,
        underruns: u64,
    },
    Ended {
        play: u64,
        owner: u64,
        how: Ending,
        frames_taken: u64,
        underruns: u64,
    },
    Evicted {
        play: u64,
        owner: u64,
        why: Eviction,
        frames: u64,
    },
    Died {
        reason: String,
        during: Option<Ran>,
    },
}

/// The play a death names, owned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ran {
    play: u64,
    owner: u64,
    frames_taken: u64,
}

impl From<Event<'_, u64>> for Said {
    fn from(event: Event<'_, u64>) -> Self {
        match event {
            Event::Started {
                play,
                owner,
                frames,
            } => Said::Started {
                play,
                owner: *owner,
                frames,
            },
            Event::Underrun {
                play,
                owner,
                frames_taken,
                underruns,
            } => Said::Underrun {
                play,
                owner: *owner,
                frames_taken,
                underruns,
            },
            Event::Ended {
                play,
                owner,
                how,
                frames_taken,
                underruns,
            } => Said::Ended {
                play,
                owner: *owner,
                how,
                frames_taken,
                underruns,
            },
            Event::Evicted {
                play,
                owner,
                why,
                frames,
            } => Said::Evicted {
                play,
                owner: *owner,
                why,
                frames,
            },
            Event::Died { reason, during } => Said::Died {
                reason: reason.to_string(),
                during: during.map(|d| Ran {
                    play: d.play,
                    owner: *d.owner,
                    frames_taken: d.frames_taken,
                }),
            },
        }
    }
}

/// A queue over a fake seam, with everything it said.
struct Bench {
    queue: ReplyPlayback<u64>,
    out: FakeOut,
    heard: Vec<Said>,
    accepted: Vec<u64>,
}

impl Bench {
    fn new(stream: Shape, most_waiting: usize) -> Self {
        Self {
            queue: ReplyPlayback::new(stream, most_waiting).expect("queue"),
            out: FakeOut::new(usize::from(stream.channels)),
            heard: Vec::new(),
            accepted: Vec::new(),
        }
    }

    fn mono() -> Self {
        Self::new(MONO, PORTED_WAITING)
    }

    fn enqueue(&mut self, owner: u64, clip: Clip, interruptible: bool) -> Result<u64, Rejected> {
        let accepted = self.queue.enqueue(owner, clip, interruptible);
        if let Ok(play) = accepted {
            self.accepted.push(play);
        }
        accepted
    }

    /// Queue `frames` frames of `owner`, interruptible, on the mono stream.
    fn queue(&mut self, owner: u64, frames: usize) -> u64 {
        self.enqueue(owner, mono_clip(owner, frames), true)
            .expect("accepted")
    }

    /// Queue the first of `clips`, `(owner, frames)`, and turn once so it is
    /// running; then queue the rest behind it.
    fn playing_over(&mut self, clips: &[(u64, usize)]) {
        let (&(owner, frames), rest) = clips.split_first().expect("a clip");
        self.queue(owner, frames);
        self.turn();
        for &(owner, frames) in rest {
            self.queue(owner, frames);
        }
    }

    fn turn(&mut self) {
        let heard = &mut self.heard;
        self.queue
            .turn(&mut self.out, &mut |e: Event<'_, u64>| heard.push(e.into()));
    }

    fn turns(&mut self, n: usize) {
        for _ in 0..n {
            self.turn();
        }
    }

    /// Turn until nothing is running or waiting, at most `limit` turns.
    fn run_out(&mut self, limit: usize) {
        for _ in 0..limit {
            self.turn();
            if self.queue.playing().is_none() && self.queue.waiting.is_empty() {
                return;
            }
        }
        panic!("the queue did not run out in {limit} turns");
    }

    fn cut(&mut self, owner: u64) -> Result<(), CutRefused> {
        let heard = &mut self.heard;
        self.queue
            .cut(&owner, &mut self.out, &mut |e: Event<'_, u64>| {
                heard.push(e.into())
            })
    }

    fn stop(&mut self) {
        let heard = &mut self.heard;
        self.queue
            .stop(&mut self.out, &mut |e: Event<'_, u64>| heard.push(e.into()));
    }

    /// Every accepted play has exactly one ending (`Ended`, `Evicted`, or a
    /// `Died` naming it), and every `Ended` follows its play's `Started`.
    fn assert_one_ending_each(&self) {
        for &play in &self.accepted {
            let endings: Vec<&Said> = self
                .heard
                .iter()
                .filter(|s| match s {
                    Said::Ended { play: p, .. } | Said::Evicted { play: p, .. } => *p == play,
                    Said::Died {
                        during: Some(d), ..
                    } => d.play == play,
                    _ => false,
                })
                .collect();
            assert_eq!(endings.len(), 1, "play {play}: {:?}", self.heard);
            if let Said::Ended { .. } = endings[0] {
                let started = self
                    .heard
                    .iter()
                    .position(|s| matches!(s, Said::Started { play: p, .. } if *p == play));
                let ended = self
                    .heard
                    .iter()
                    .position(|s| matches!(s, Said::Ended { play: p, .. } if *p == play));
                assert!(started.is_some() && started < ended, "{:?}", self.heard);
            }
        }
    }

    /// The `Evicted`s, as `(owner, frames)`.
    fn evicted(&self) -> Vec<(u64, u64)> {
        self.heard
            .iter()
            .filter_map(|s| match s {
                Said::Evicted { owner, frames, .. } => Some((*owner, *frames)),
                _ => None,
            })
            .collect()
    }

    /// The owner of every started play, in order.
    fn started_owners(&self) -> Vec<u64> {
        self.heard
            .iter()
            .filter_map(|s| match s {
                Said::Started { owner, .. } => Some(*owner),
                _ => None,
            })
            .collect()
    }
}

/// `frames` mono frames for `owner` (below 100), each sample
/// `owner * 100 + i % 100`, so the seam's record shows whose frames were
/// written and in what order.
fn mono_clip(owner: u64, frames: usize) -> Clip {
    let samples: Arc<[i16]> = (0..frames)
        .map(|i| (owner as i16) * 100 + (i % 100) as i16)
        .collect();
    Clip::for_stream(samples, MONO, MONO, Gain::UNITY).expect("clip")
}

fn arc(v: &[i16]) -> Arc<[i16]> {
    Arc::from(v)
}

/// `samples` as a mono clip for the mono stream at `db`.
fn gained(samples: &Arc<[i16]>, db: f32) -> Clip {
    Clip::for_stream(
        Arc::clone(samples),
        MONO,
        MONO,
        Gain::from_db(db).expect("finite"),
    )
    .expect("clip")
}

// The gain.

#[test]
fn zero_db_is_pointer_identity() {
    let pcm = arc(&[1, -2, 3, i16::MAX, i16::MIN]);
    let clip = gained(&pcm, 0.0);
    assert!(Arc::ptr_eq(&pcm, &clip.samples));
    assert_eq!(clip.clipped_samples(), 0);
}

#[test]
fn minus_six_db_halves_full_scale_within_rounding() {
    let pcm = arc(&[i16::MAX, i16::MIN, 1000, -1000, 0]);
    let clip = gained(&pcm, -6.0206);
    assert_eq!(clip.clipped_samples(), 0);
    for (a, b) in pcm.iter().zip(clip.samples.iter()) {
        let want = f64::from(*a) / 2.0;
        assert!(
            (f64::from(*b) - want).abs() <= 1.0,
            "{a} -> {b}, want ~{want}"
        );
    }
}

#[test]
fn plus_six_db_on_half_scale_ramp_clips_expected_count() {
    // A ramp over [-16384, 16383] extended by 100 samples each side; +6.0206 dB
    // doubles, so exactly the 100 below and the 100 above saturate.
    let ramp: Vec<i16> = (-16_484..=16_483).map(|v| v as i16).collect();
    let pcm: Arc<[i16]> = Arc::from(ramp);
    let clip = gained(&pcm, 6.0206);
    assert_eq!(clip.clipped_samples(), 200);
    assert_eq!(clip.samples[0], i16::MIN);
    assert_eq!(clip.samples[clip.samples.len() - 1], i16::MAX);
}

#[test]
fn saturation_never_wraps() {
    let pcm = arc(&[i16::MAX, i16::MIN, 20_000, -20_000, 1, -1]);
    let clip = gained(&pcm, 24.0);
    assert_eq!(
        &clip.samples[..4],
        &[i16::MAX, i16::MIN, i16::MAX, i16::MIN]
    );
    // ±1 × 15.85 stays in range.
    assert_eq!(&clip.samples[4..], &[16, -16]);
    assert_eq!(clip.clipped_samples(), 4);
}

#[test]
fn huge_gain_saturates_rather_than_overflowing() {
    let pcm = arc(&[1, -1, 0]);
    let clip = gained(&pcm, 400.0);
    assert_eq!(&clip.samples[..], &[i16::MAX, i16::MIN, 0]);
    assert_eq!(clip.clipped_samples(), 2);
}

#[test]
fn large_cut_rounds_toward_zero_not_negative_one() {
    let pcm = arc(&[3, -3]);
    let clip = gained(&pcm, -60.0);
    assert_eq!(&clip.samples[..], &[0, 0]);
}

#[test]
fn the_writer_plays_the_scaled_samples() {
    let pcm = arc(&[1000, -1000, 400, -400]);
    let mut bench = Bench::mono();
    bench.enqueue(1, gained(&pcm, -6.0206), true).unwrap();
    bench.enqueue(2, gained(&pcm, -12.0412), true).unwrap();
    bench.run_out(10);
    assert_eq!(
        bench.out.written,
        [500, -500, 200, -200, 250, -250, 100, -100],
        "each clip reached the seam at its own gain"
    );

    let synthesised = arc(&[2000, -2000, 800, -800]);
    let mut bench = Bench::mono();
    bench
        .enqueue(3, gained(&synthesised, -6.0206), true)
        .unwrap();
    bench.run_out(10);
    assert_eq!(
        bench.out.written,
        [1000, -1000, 400, -400],
        "a synthesised reply is scaled like a clip"
    );
}

#[test]
fn apply_gain_returns_the_same_buffer_only_at_zero_db() {
    let pcm = arc(&[1000, -1000]);
    let unity = gained(&pcm, 0.0);
    assert!(Arc::ptr_eq(&pcm, &unity.samples));

    let cut = gained(&pcm, -6.0206);
    assert!(!Arc::ptr_eq(&pcm, &cut.samples));
    assert_eq!(&cut.samples[..], &[500, -500]);
}

#[test]
fn gain_from_db_refuses_each_figure_that_is_not_finite() {
    for db in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(Gain::from_db(db), None, "{db}");
    }
    assert_eq!(Gain::from_db(-6.0).map(|g| g.db()), Some(-6.0));
    assert_eq!(Gain::UNITY.db(), 0.0);
}

// A clip.

#[test]
fn one_channel_for_a_two_channel_stream_is_on_both() {
    let clip = Clip::for_stream(arc(&[1, -2, 3]), MONO, STEREO, Gain::UNITY).unwrap();
    assert_eq!(&clip.samples[..], &[1, 1, -2, -2, 3, 3]);
    assert_eq!(clip.frames(), 3);
    assert_eq!(clip.shape, STEREO);
}

#[test]
fn a_gain_on_one_channel_spread_to_two_counts_each_saturated_sample_once() {
    let gain = Gain::from_db(6.0206).unwrap();
    let clip = Clip::for_stream(arc(&[20_000, 100]), MONO, STEREO, gain).unwrap();
    assert_eq!(&clip.samples[..], &[i16::MAX, i16::MAX, 200, 200]);
    assert_eq!(clip.clipped_samples(), 1);
    assert_eq!(clip.gain(), gain);
}

#[test]
fn a_clip_with_the_streams_channels_at_unity_keeps_its_buffer() {
    let pcm = arc(&[1, 2, 3, 4]);
    let clip = Clip::for_stream(Arc::clone(&pcm), STEREO, STEREO, Gain::UNITY).unwrap();
    assert!(Arc::ptr_eq(&pcm, &clip.samples));
    assert_eq!(clip.frames(), 2);
}

#[test]
fn a_clip_is_refused_at_another_rate_with_other_channels_no_frames_or_a_partial_frame() {
    let at_24k = Shape {
        rate_hz: 24_000,
        channels: 1,
    };
    let rate = Clip::for_stream(arc(&[1]), at_24k, MONO, Gain::UNITY).unwrap_err();
    assert_eq!(
        rate,
        ClipError::Rate {
            clip_hz: 24_000,
            stream_hz: 16_000
        }
    );
    assert_eq!(
        rate.to_string(),
        "the frames are at 24000 Hz; the stream is at 16000 Hz"
    );

    let three = Shape {
        rate_hz: 16_000,
        channels: 3,
    };
    assert_eq!(
        Clip::for_stream(arc(&[1, 2, 3]), three, STEREO, Gain::UNITY).unwrap_err(),
        ClipError::Channels { clip: 3, stream: 2 }
    );
    assert_eq!(
        Clip::for_stream(arc(&[1, 2]), STEREO, MONO, Gain::UNITY).unwrap_err(),
        ClipError::Channels { clip: 2, stream: 1 },
        "two channels are not mixed down to one"
    );
    assert_eq!(
        Clip::for_stream(arc(&[]), MONO, STEREO, Gain::UNITY).unwrap_err(),
        ClipError::NoFrames
    );
    assert_eq!(
        Clip::for_stream(arc(&[1, 2, 3]), STEREO, STEREO, Gain::UNITY).unwrap_err(),
        ClipError::PartialFrame {
            samples: 3,
            channels: 2
        }
    );
}

#[test]
fn started_and_finished_events_per_job() {
    let mut bench = Bench::mono();
    bench.queue(1, 320);
    bench.run_out(10);
    assert_eq!(
        bench.heard,
        [
            Said::Started {
                play: 1,
                owner: 1,
                frames: 320
            },
            Said::Ended {
                play: 1,
                owner: 1,
                how: Ending::Played,
                frames_taken: 320,
                underruns: 0
            },
        ]
    );
    bench.assert_one_ending_each();
}

#[test]
fn queue_full_rejects_the_newest_job() {
    let mut bench = Bench::new(MONO, 1);
    bench.queue(1, 10);
    assert_eq!(
        bench.enqueue(2, mono_clip(2, 10), true),
        Err(Rejected::QueueFull),
        "a queue of one rejects the second play"
    );
    // A play running does not count against the bound; what waits does.
    bench.turn();
    bench.queue(3, 10);
    assert_eq!(
        bench.enqueue(4, mono_clip(4, 10), true),
        Err(Rejected::QueueFull)
    );
    bench.run_out(10);
    assert_eq!(
        bench.started_owners(),
        [1, 3],
        "what was held was untouched"
    );
    bench.assert_one_ending_each();
}

#[test]
fn the_turn_that_ends_a_play_runs_the_next_and_frees_its_slot() {
    let mut bench = Bench::mono();
    bench.playing_over(&[(1, 10), (2, 10), (3, 10)]);
    bench.turn();
    assert!(matches!(
        bench.heard.last(),
        Some(Said::Ended {
            play: 1,
            how: Ending::Played,
            ..
        })
    ));
    let playing = bench.queue.playing().expect("the next play is running");
    assert_eq!((playing.play, playing.frames_taken), (2, 0));
    assert_eq!(bench.enqueue(4, mono_clip(4, 10), true), Ok(4));
    assert_eq!(
        bench.enqueue(5, mono_clip(5, 10), true),
        Err(Rejected::QueueFull)
    );
    bench.run_out(20);
    assert_eq!(bench.started_owners(), [1, 2, 3, 4]);
    bench.assert_one_ending_each();
}

#[test]
fn a_cut_runs_the_next_play_of_another_owner_and_frees_its_slot() {
    let mut bench = Bench::mono();
    bench.playing_over(&[(1, 10), (2, 10), (3, 10)]);
    assert_eq!(bench.cut(1), Ok(()));
    let playing = bench.queue.playing().expect("the next play is running");
    assert_eq!((*playing.owner, playing.frames_taken), (2, 0));
    assert_eq!(bench.enqueue(4, mono_clip(4, 10), true), Ok(4));
    assert_eq!(
        bench.enqueue(5, mono_clip(5, 10), true),
        Err(Rejected::QueueFull)
    );
    bench.run_out(20);
    assert_eq!(bench.started_owners(), [1, 2, 3, 4]);
    bench.assert_one_ending_each();
}

#[test]
fn try_play_after_writer_death_is_writer_dead() {
    let mut bench = Bench::mono();
    bench.out.fatal_at = Some(1);
    bench.queue(1, 10);
    bench.turn();
    assert_eq!(
        bench.enqueue(2, mono_clip(2, 10), true),
        Err(Rejected::Dead)
    );
    let calls = bench.out.calls.len();
    bench.turn();
    bench.stop();
    assert_eq!(bench.out.calls.len(), calls, "a dead queue calls nothing");
    bench.assert_one_ending_each();
}

#[test]
fn write_error_aborts_the_backlog() {
    let mut bench = Bench::mono();
    bench.out.fatal_at = Some(1);
    bench.queue(1, 10);
    bench.turn();
    assert_eq!(
        bench.heard,
        [Said::Died {
            reason: "the device went away".into(),
            during: Some(Ran {
                play: 1,
                owner: 1,
                frames_taken: 0
            })
        }]
    );
    bench.assert_one_ending_each();
}

#[test]
fn abort_drains_the_whole_backlog_with_per_job_events() {
    let mut bench = Bench::new(MONO, 3);
    bench.out.fatal_at = Some(1);
    bench.queue(10, 5);
    bench.queue(11, 5);
    bench.queue(12, 7);
    bench.turn();
    assert_eq!(
        bench.heard,
        [
            Said::Died {
                reason: "the device went away".into(),
                during: Some(Ran {
                    play: 1,
                    owner: 10,
                    frames_taken: 0
                })
            },
            Said::Evicted {
                play: 2,
                owner: 11,
                why: Eviction::Died,
                frames: 5
            },
            Said::Evicted {
                play: 3,
                owner: 12,
                why: Eviction::Died,
                frames: 7
            },
        ],
        "every play held is accounted for, each with its own owner"
    );
    bench.assert_one_ending_each();
}

#[test]
fn cancellation_aborts_with_cancelled() {
    let mut bench = Bench::mono();
    bench.out.accept = [100, 100].into();
    bench.queue(1, 1000);
    bench.turns(2);
    bench.stop();
    assert_eq!(
        bench.heard.last(),
        Some(&Said::Ended {
            play: 1,
            owner: 1,
            how: Ending::Stopped,
            frames_taken: 200,
            underruns: 0
        })
    );
    assert_eq!(bench.out.stops(), 1);
    assert!(bench.queue.playing().is_none());
    bench.assert_one_ending_each();
}

#[test]
fn flush_cuts_the_playing_job_and_keeps_the_writer_alive() {
    let mut bench = Bench::mono();
    bench.out.accept = [50, 50].into();
    bench.queue(42, 1000);
    bench.turns(2);
    assert_eq!(bench.cut(42), Ok(()));
    assert_eq!(
        bench.heard.last(),
        Some(&Said::Ended {
            play: 1,
            owner: 42,
            how: Ending::Cut,
            frames_taken: 100,
            underruns: 0
        }),
        "only the playing play is cut, with what the device took of it"
    );
    assert_eq!(bench.out.stops(), 1);
    assert!(
        !bench.heard.iter().any(|s| matches!(
            s,
            Said::Ended {
                how: Ending::Played,
                ..
            }
        )),
        "the clip never completed"
    );

    let written_before = bench.out.written.len();
    bench.queue(43, 10);
    bench.run_out(10);
    assert_eq!(
        bench.heard.last(),
        Some(&Said::Ended {
            play: 2,
            owner: 43,
            how: Ending::Played,
            frames_taken: 10,
            underruns: 0
        }),
        "the queue still plays after a cut"
    );
    assert!(
        bench.out.written[written_before..]
            .iter()
            .all(|s| (4300..4310).contains(s)),
        "only the next owner's frames follow the cut"
    );
    bench.assert_one_ending_each();
}

#[test]
fn flush_evicts_same_turn_queue_and_keeps_other_turns() {
    let mut bench = Bench::new(MONO, 4);
    bench.out.accept = [50].into();
    bench.queue(42, 1000);
    bench.queue(42, 10);
    bench.queue(99, 10);
    bench.turn();
    bench.cut(42).expect("cut");
    bench.run_out(10);

    let cut: Vec<&Said> = bench
        .heard
        .iter()
        .filter(|s| {
            matches!(
                s,
                Said::Ended {
                    how: Ending::Cut,
                    ..
                } | Said::Evicted {
                    why: Eviction::Cut,
                    ..
                }
            )
        })
        .collect();
    assert_eq!(cut.len(), 2, "both of 42's plays are cut");
    assert!(matches!(cut[0], Said::Ended { owner: 42, .. }));
    assert_eq!(
        cut[1],
        &Said::Evicted {
            play: 2,
            owner: 42,
            why: Eviction::Cut,
            frames: 10
        },
        "the waiting play was never started"
    );
    let played: Vec<u64> = bench
        .heard
        .iter()
        .filter_map(|s| match s {
            Said::Ended {
                owner,
                how: Ending::Played,
                ..
            } => Some(*owner),
            _ => None,
        })
        .collect();
    assert_eq!(played, [99], "99's play ran to its end");
    bench.assert_one_ending_each();
}

#[test]
fn a_cut_between_two_plays_of_one_owner_evicts_the_second() {
    let mut bench = Bench::mono();
    bench.out.accept = [10, 0].into();
    bench.playing_over(&[(42, 10), (42, 10)]);
    bench.turn();
    assert_eq!(
        bench.queue.playing().map(|p| (p.play, p.frames_taken)),
        Some((2, 0)),
        "the first ended and the device has taken nothing of the second"
    );
    assert_eq!(bench.cut(42), Ok(()));
    assert_eq!(
        bench.heard.last(),
        Some(&Said::Evicted {
            play: 2,
            owner: 42,
            why: Eviction::Cut,
            frames: 10
        })
    );
    assert_eq!(bench.out.stops(), 1);
    bench.run_out(20);
    assert_eq!(bench.started_owners(), [42]);
    assert_eq!(bench.out.written.len(), 10, "only the first played");
    bench.assert_one_ending_each();
}

#[test]
fn a_barge_evicts_a_running_play_the_device_has_taken_nothing_of() {
    let mut bench = Bench::mono();
    bench.out.accept = [0].into();
    bench.queue(42, 5);
    bench.queue(43, 3);
    bench.turn();
    assert_eq!(
        bench.queue.playing().map(|p| (*p.owner, p.frames_taken)),
        Some((42, 0))
    );
    assert_eq!(bench.cut(42), Ok(()));
    assert_eq!(
        bench.heard,
        [Said::Evicted {
            play: 1,
            owner: 42,
            why: Eviction::Cut,
            frames: 5
        }],
        "no Started was said, so the play is evicted and not ended"
    );
    assert_eq!(bench.out.stops(), 1);
    bench.run_out(10);
    assert_eq!(bench.started_owners(), [43]);
    assert_eq!(bench.out.written, [4300, 4301, 4302]);
    bench.assert_one_ending_each();
}

#[test]
fn a_cut_while_another_owners_play_runs_evicts_the_named_owners_waiting_plays() {
    let mut bench = Bench::new(MONO, 3);
    bench.out.accept = [1].into();
    bench.playing_over(&[(43, 3), (42, 3), (44, 2), (42, 2)]);
    let heard = bench.heard.len();
    assert_eq!(bench.cut(42), Ok(()));
    assert_eq!(
        &bench.heard[heard..],
        &[
            Said::Evicted {
                play: 2,
                owner: 42,
                why: Eviction::Cut,
                frames: 3
            },
            Said::Evicted {
                play: 4,
                owner: 42,
                why: Eviction::Cut,
                frames: 2
            },
        ]
    );
    assert_eq!(bench.out.stops(), 0, "the running play is not 42's");
    bench.run_out(20);
    assert_eq!(bench.started_owners(), [43, 44]);
    assert_eq!(bench.out.written, [4300, 4301, 4302, 4400, 4401]);
    bench.assert_one_ending_each();
}

#[test]
fn a_refused_cut_of_an_uninterruptible_play_keeps_the_owners_waiting_plays() {
    let mut bench = Bench::mono();
    bench.enqueue(7, mono_clip(7, 3), false).expect("accepted");
    bench.queue(7, 2);
    bench.turn();
    assert_eq!(bench.cut(7), Err(CutRefused::NotInterruptible));
    assert_eq!(bench.out.stops(), 0);
    bench.run_out(10);
    assert_eq!(bench.started_owners(), [7, 7]);
    assert_eq!(bench.evicted(), []);
    bench.assert_one_ending_each();
}

#[test]
fn flush_rejections_are_side_effect_free() {
    let mut bench = Bench::mono();
    assert_eq!(bench.cut(1), Err(CutRefused::NothingHeld));
    assert!(bench.queue.playing().is_none());

    // Running with no frame taken yet is still the owner's to refuse.
    bench.out.accept = [0, 50].into();
    bench
        .enqueue(7, mono_clip(7, 1000), false)
        .expect("accepted");
    bench.turn();
    assert_eq!(bench.cut(7), Err(CutRefused::NotInterruptible));

    bench.turn();
    let before = bench
        .queue
        .playing()
        .map(|p| (p.play, *p.owner, p.frames_taken));
    assert_eq!(before, Some((1, 7, 50)));
    assert_eq!(bench.cut(7), Err(CutRefused::NotInterruptible));
    assert_eq!(
        bench.cut(8),
        Err(CutRefused::NothingHeld),
        "an owner with nothing held never cuts the playing play"
    );
    let after = bench
        .queue
        .playing()
        .map(|p| (p.play, *p.owner, p.frames_taken));
    assert_eq!(after, before, "every refusal left the playback untouched");
    assert_eq!(bench.out.stops(), 0);
    assert_eq!(
        bench.heard,
        [Said::Started {
            play: 1,
            owner: 7,
            frames: 1000
        }]
    );

    // A dead stream refuses everything.
    let mut dead = Bench::mono();
    dead.out.fatal_at = Some(1);
    dead.queue(1, 10);
    dead.turn();
    assert_eq!(dead.cut(1), Err(CutRefused::Dead));
}

#[test]
fn a_barge_evicts_the_banked_clips_of_the_reply_it_cuts() {
    let mut bench = Bench::mono();
    bench.out.accept = [1].into();
    bench.playing_over(&[(42, 3), (42, 3), (43, 3)]);
    bench.cut(42).expect("42 is playing");
    let written_before = bench.out.written.len();
    bench.run_out(10);
    assert_eq!(
        bench.evicted(),
        [(42, 3)],
        "the second clip goes with the reply it belongs to, with its own length"
    );
    assert_eq!(
        &bench.out.written[written_before..],
        &[4300, 4301, 4302],
        "nothing of 42 is written after the cut, and 43 is written once"
    );
    bench.assert_one_ending_each();
}

#[test]
fn a_barge_evicts_the_clip_the_writer_had_taken_but_not_written() {
    let mut bench = Bench::mono();
    bench.out.accept = [1].into();
    bench.playing_over(&[(42, 3), (43, 3), (42, 2)]);
    bench.cut(42).expect("42 is playing");
    let written_before = bench.out.written.len();
    bench.run_out(10);
    assert_eq!(bench.evicted(), [(42, 2)]);
    assert_eq!(
        &bench.out.written[written_before..],
        &[4300, 4301, 4302],
        "43 is written after the cut and 42's later clip never is"
    );
    bench.assert_one_ending_each();
}

#[test]
fn an_evicted_clip_reports_the_length_nobody_heard() {
    let mut bench = Bench::new(MONO, 3);
    bench.out.accept = [1].into();
    bench.playing_over(&[(42, 3), (43, 3), (44, 3), (42, 2)]);
    bench.cut(42).expect("42 is playing");
    bench.run_out(20);
    assert_eq!(
        bench.evicted(),
        [(42, 2)],
        "the waiting second clip of the cut reply is the only one thrown away, \
         and its length is its own"
    );
    assert_eq!(bench.started_owners(), [42, 43, 44]);
    bench.assert_one_ending_each();
}

#[test]
fn flush_after_the_last_write_cuts_the_audible_tail() {
    let mut bench = Bench::mono();
    bench.out.drains = [Ok(Drained::Playing), Ok(Drained::Playing)].into();
    bench.queue(42, 25);
    bench.turns(2);
    assert_eq!(bench.out.calls.last(), Some(&Call::Drain(Drained::Playing)));
    assert_eq!(bench.cut(42), Ok(()), "the tail is still playing");
    assert_eq!(
        bench.heard.last(),
        Some(&Said::Ended {
            play: 1,
            owner: 42,
            how: Ending::Cut,
            frames_taken: 25,
            underruns: 0
        })
    );
    assert_eq!(bench.out.calls.last(), Some(&Call::Stop));
    assert!(
        !bench.heard.iter().any(|s| matches!(
            s,
            Said::Ended {
                how: Ending::Played,
                ..
            }
        )),
        "a cut tail is never played to its end"
    );
    bench.assert_one_ending_each();
}

#[test]
fn flush_after_the_audible_end_is_a_no_op() {
    let mut bench = Bench::mono();
    bench.queue(42, 1);
    bench.run_out(10);
    assert_eq!(
        bench.cut(42),
        Err(CutRefused::NothingHeld),
        "nothing of the owner is held once its play has ended"
    );
    bench.queue(43, 5);
    bench.run_out(10);
    assert_eq!(bench.out.stops(), 0, "a cut for an ended play cuts nothing");
    assert_eq!(
        bench.heard.last(),
        Some(&Said::Ended {
            play: 2,
            owner: 43,
            how: Ending::Played,
            frames_taken: 5,
            underruns: 0
        })
    );
    bench.assert_one_ending_each();
}

#[test]
fn a_clip_queued_while_another_plays_begins_after_it_ends_on_an_idle_stream() {
    let mut bench = Bench::mono();
    bench.out.accept = [4].into();
    bench.out.drains = [Ok(Drained::Playing)].into();
    bench.queue(1, 10);
    bench.turn();
    bench.queue(2, 3);
    bench.run_out(10);
    assert_eq!(
        bench.out.calls,
        [
            Call::Write {
                offered: 10,
                took: 4
            },
            Call::Write {
                offered: 6,
                took: 6
            },
            Call::Drain(Drained::Playing),
            Call::Drain(Drained::Idle),
            Call::Write {
                offered: 3,
                took: 3
            },
            Call::Drain(Drained::Idle),
        ],
        "the second play's first write comes after the first drained to idle"
    );
    assert_eq!(bench.started_owners(), [1, 2]);
    bench.assert_one_ending_each();
}

#[test]
fn two_waiting_plays_begin_in_the_order_queued() {
    let mut bench = Bench::mono();
    assert_eq!(bench.queue(5, 2), 1);
    bench.turn();
    assert_eq!(bench.queue(3, 2), 2);
    assert_eq!(bench.queue(4, 2), 3, "plays are numbered in order accepted");
    bench.run_out(20);
    assert_eq!(bench.started_owners(), [5, 3, 4]);
    assert_eq!(
        bench.out.written,
        [500, 501, 300, 301, 400, 401],
        "no silence is added between plays"
    );
    bench.assert_one_ending_each();
}

#[test]
fn a_stop_ends_the_running_play_evicts_the_waiting_and_the_queue_plays_again() {
    let mut bench = Bench::mono();
    bench.out.accept = [10].into();
    bench.playing_over(&[(1, 100), (2, 20), (3, 30)]);
    bench.stop();
    assert_eq!(
        bench.heard[1..],
        [
            Said::Ended {
                play: 1,
                owner: 1,
                how: Ending::Stopped,
                frames_taken: 10,
                underruns: 0
            },
            Said::Evicted {
                play: 2,
                owner: 2,
                why: Eviction::Stopped,
                frames: 20
            },
            Said::Evicted {
                play: 3,
                owner: 3,
                why: Eviction::Stopped,
                frames: 30
            },
        ]
    );
    assert_eq!(bench.out.stops(), 1);
    bench.queue(4, 5);
    bench.run_out(10);
    assert_eq!(
        bench.heard.last(),
        Some(&Said::Ended {
            play: 4,
            owner: 4,
            how: Ending::Played,
            frames_taken: 5,
            underruns: 0
        })
    );
    bench.assert_one_ending_each();
}

#[test]
fn a_stop_before_the_device_took_a_frame_evicts() {
    let mut bench = Bench::mono();
    bench.out.accept = [0].into();
    bench.queue(1, 10);
    bench.turn();
    assert!(bench.queue.playing().is_some());
    bench.stop();
    assert_eq!(
        bench.heard,
        [Said::Evicted {
            play: 1,
            owner: 1,
            why: Eviction::Stopped,
            frames: 10
        }],
        "it never started, so it did not end"
    );
    assert_eq!(
        bench.out.stops(),
        1,
        "the seam is stopped: a play was running"
    );
    bench.assert_one_ending_each();
}

#[test]
fn a_stop_with_nothing_running_does_not_touch_the_seam() {
    let mut bench = Bench::mono();
    bench.queue(1, 10);
    bench.stop();
    assert_eq!(bench.out.calls, []);
    assert_eq!(bench.evicted(), [(1, 10)]);
    bench.assert_one_ending_each();
}

#[test]
fn an_underrun_is_said_and_the_play_goes_on() {
    let mut bench = Bench::mono();
    bench.out.accept = [4].into();
    bench.out.underrun_at = vec![2];
    bench.queue(1, 10);
    bench.run_out(10);
    assert_eq!(
        bench.heard,
        [
            Said::Started {
                play: 1,
                owner: 1,
                frames: 10
            },
            Said::Underrun {
                play: 1,
                owner: 1,
                frames_taken: 4,
                underruns: 1
            },
            Said::Ended {
                play: 1,
                owner: 1,
                how: Ending::Played,
                frames_taken: 10,
                underruns: 1
            },
        ]
    );
    assert_eq!(bench.out.written, (100..110).collect::<Vec<i16>>());
    bench.assert_one_ending_each();
}

#[test]
fn a_drain_that_dies_names_the_running_play_and_evicts_the_waiting() {
    let mut bench = Bench::mono();
    bench.out.drains = [Err(PlaybackFault::Fatal("gone".into()))].into();
    bench.queue(1, 4);
    bench.queue(2, 6);
    bench.turns(2);
    assert_eq!(
        bench.heard[1..],
        [
            Said::Died {
                reason: "gone".into(),
                during: Some(Ran {
                    play: 1,
                    owner: 1,
                    frames_taken: 4
                })
            },
            Said::Evicted {
                play: 2,
                owner: 2,
                why: Eviction::Died,
                frames: 6
            },
        ]
    );
    bench.assert_one_ending_each();
}

#[test]
fn a_stop_or_a_cut_the_device_fails_is_the_stream_dying() {
    for cut in [false, true] {
        let mut bench = Bench::mono();
        bench.out.accept = [3].into();
        bench.out.stop_fails = true;
        bench.queue(1, 10);
        bench.queue(2, 5);
        bench.turn();
        if cut {
            assert_eq!(bench.cut(1), Ok(()));
        } else {
            bench.stop();
        }
        assert_eq!(
            bench.heard[1..],
            [
                Said::Died {
                    reason: "the stop failed".into(),
                    during: Some(Ran {
                        play: 1,
                        owner: 1,
                        frames_taken: 3
                    })
                },
                Said::Evicted {
                    play: 2,
                    owner: 2,
                    why: Eviction::Died,
                    frames: 5
                },
            ],
            "cut: {cut}"
        );
        assert_eq!(bench.enqueue(3, mono_clip(3, 1), true), Err(Rejected::Dead));
        bench.assert_one_ending_each();
    }
}

#[test]
fn a_clip_made_for_another_shape_is_refused() {
    let mut bench = Bench::mono();
    let stereo = Clip::for_stream(arc(&[1, 2]), STEREO, STEREO, Gain::UNITY).unwrap();
    assert_eq!(bench.enqueue(1, stereo, true), Err(Rejected::Shape));
    bench.turn();
    assert_eq!(bench.out.calls, [], "nothing was accepted");
}

#[test]
fn a_two_channel_queue_plays_a_mono_clip_on_both_channels() {
    let mut bench = Bench::new(STEREO, PORTED_WAITING);
    let clip = Clip::for_stream(arc(&[7, 8]), MONO, STEREO, Gain::UNITY).unwrap();
    bench.enqueue(1, clip, true).unwrap();
    bench.run_out(10);
    assert_eq!(bench.out.written, [7, 7, 8, 8]);
    assert_eq!(
        bench.heard[0],
        Said::Started {
            play: 1,
            owner: 1,
            frames: 2
        }
    );
    bench.assert_one_ending_each();
}

#[test]
fn new_refuses_a_bound_of_zero_a_rate_of_zero_and_no_channels() {
    assert!(ReplyPlayback::<u64>::new(MONO, 0).is_none());
    assert!(
        ReplyPlayback::<u64>::new(
            Shape {
                rate_hz: 0,
                channels: 1
            },
            1
        )
        .is_none()
    );
    assert!(
        ReplyPlayback::<u64>::new(
            Shape {
                rate_hz: 16_000,
                channels: 0
            },
            1
        )
        .is_none()
    );
    assert!(ReplyPlayback::<u64>::new(MONO, PORTED_WAITING).is_some());
}

#[test]
fn playing_reads_the_running_play() {
    let mut bench = Bench::mono();
    bench.out.accept = [3].into();
    bench.enqueue(9, mono_clip(9, 8), false).unwrap();
    assert!(bench.queue.playing().is_none(), "queued is not running");
    bench.turn();
    assert_eq!(
        bench.queue.playing(),
        Some(Playing {
            play: 1,
            owner: &9,
            interruptible: false,
            frames: 8,
            frames_taken: 3
        })
    );
}
