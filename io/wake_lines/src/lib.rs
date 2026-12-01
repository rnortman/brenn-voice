//! What a wake scoring said, as event lines.
//!
//! Functions over the caller's [`Lines`], in the envelope of [`event_lines`].
//! Which writer each line goes to is the caller's: each function takes the
//! `Lines` it is given. Each takes a body of this library's own plain types,
//! or a [`WakeClaim`], under its address.
//!
//! - `wake_scoring_started`: the scoring's configuration, once.
//! - `wake_score`: one chunk of one channel, its score or `null` for a
//!   warm-up chunk.
//! - `wake_claim`: a beam fired; the claim.
//! - `wake_crossing`: the single microphone fired; logged, and never a claim.
//! - `wake_clipped`: samples of one channel saturated under the gain, in the
//!   span one call of the scoring read.
//! - `wake_reset`: a scored stream's scorers were told of a discontinuity.
//!
//! **What a comparison may use.** Of the five per-frame events
//! ([`WAKE_EVENTS`]), two runs that cut the same frames into calls
//! differently agree on `wake_score`, `wake_claim` and `wake_crossing` taken
//! one channel of one stream at a time, and on `wake_reset` taken one stream
//! at a time; they may differ in the order of lines across channels and
//! across streams, and in `wake_clipped`'s spans and counts, of which only
//! the `samples` summed per channel between two resets agree. Two runs with
//! the same cuts agree on every line in order.
//!
//! **Clocks.** Every line about frames carries the full address: the stream
//! key, the epoch (`epoch_id`, 16 hex digits) and the span, as `start_frame`
//! and `end_frame`, in frames of that stream's clock in that epoch. The
//! line's address is the envelope's; nothing is re-stamped.
//! `wake_end_frame` is an index of the same stream's clock in the same
//! epoch. `wake_scoring_started` states each stream's clock and epoch, and
//! the scorer's lag, context and heard span in frames of a scored stream's
//! clock. A threshold, a gain, a score and a level are on no clock. An `f32`
//! is printed in its shortest form that reads back to the same value.

use std::io::Write;

use brenn_stage::{Addressed, ClockId, EpochId, StreamKey, Timing};
use event_lines::{AddressLine, Lines};
use serde::Serialize;
use wake_claim::{Direction, WakeClaim};

/// The per-frame events the scoring writes: a comparison of two runs' wake
/// lines reads these, each without its `ts_ms`.
pub const WAKE_EVENTS: [&str; 5] = [
    "wake_score",
    "wake_claim",
    "wake_crossing",
    "wake_clipped",
    "wake_reset",
];

/// A word scored and its threshold, as `wake_scoring_started` states it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Word<'a> {
    pub name: &'a str,
    pub threshold: f32,
}

/// What a scored stream is, as `wake_scoring_started` states it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Role<'a> {
    /// A stream of beams, every channel scored: the angle each listens at,
    /// in radians, in channel order.
    Beams { angles_rad: &'a [f32] },
    /// A stream of microphones, one channel scored.
    Mic { channel: usize },
}

/// A scored stream, its clock and its epoch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stream<'a> {
    pub key: StreamKey,
    pub clock: ClockId,
    pub epoch: EpochId,
    pub role: Role<'a>,
}

/// The scoring's configuration, as `wake_scoring_started` states it.
///
/// `rate_hz` is the rate the scorer takes; `timing` and `heard_frames` are
/// frames of a scored stream's clock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Started<'a> {
    pub words: &'a [Word<'a>],
    pub gain_db: f64,
    pub rate_hz: u32,
    pub timing: Timing,
    pub heard_frames: u64,
    pub streams: &'a [Stream<'a>],
}

/// One chunk of one channel, as `wake_score` states it: `score` is `None`
/// for a warm-up chunk.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Score<'w> {
    pub channel: usize,
    pub word: &'w str,
    pub score: Option<f32>,
}

/// The single microphone fired, as `wake_crossing` states it. `wake_end` is
/// an index of the envelope's stream and epoch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Crossing<'w> {
    pub channel: usize,
    pub word: &'w str,
    pub score: f32,
    pub wake_end: u64,
}

/// Samples of one channel saturated, as `wake_clipped` states it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clipped {
    pub channel: usize,
    pub samples: u64,
}

/// A scored stream's scorers were reset, as `wake_reset` states it: the
/// envelope's span is the frames lost, or empty at a break.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reset;

#[derive(Serialize)]
struct WordLine<'a> {
    word: &'a str,
    threshold: f32,
}

#[derive(Serialize)]
struct ScorerLine {
    rate_hz: u32,
    lag_frames: u64,
    context_frames: u64,
    heard_frames: u64,
}

#[derive(Serialize)]
struct ChannelLine {
    channel: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    angle_rad: Option<f32>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum RoleName {
    Beams,
    Mic,
}

#[derive(Serialize)]
struct StreamLine {
    stream_key: u32,
    clock_id: u32,
    #[serde(serialize_with = "event_lines::epoch_id")]
    epoch_id: EpochId,
    role: RoleName,
    channels: Vec<ChannelLine>,
}

#[derive(Serialize)]
struct StartedLine<'a> {
    words: Vec<WordLine<'a>>,
    gain_db: f64,
    scorer: ScorerLine,
    streams: Vec<StreamLine>,
}

#[derive(Serialize)]
struct ScoreLine<'w> {
    #[serde(flatten)]
    at: AddressLine,
    channel: usize,
    word: &'w str,
    score: Option<f32>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum DirectionLine {
    FixedBeam { angle_rad: f32 },
}

#[derive(Serialize)]
struct ClaimLine<'w> {
    #[serde(flatten)]
    at: AddressLine,
    channel: usize,
    word: &'w str,
    score: f32,
    level: f32,
    direction: DirectionLine,
    wake_end_frame: u64,
}

#[derive(Serialize)]
struct CrossingLine<'w> {
    #[serde(flatten)]
    at: AddressLine,
    channel: usize,
    word: &'w str,
    score: f32,
    wake_end_frame: u64,
}

#[derive(Serialize)]
struct ClippedLine {
    #[serde(flatten)]
    at: AddressLine,
    channel: usize,
    samples: u64,
}

/// `wake_scoring_started`: the scoring's configuration.
pub fn started<W: Write>(lines: &mut Lines<W>, s: &Started<'_>) {
    lines.emit(
        "wake_scoring_started",
        &StartedLine {
            words: s
                .words
                .iter()
                .map(|w| WordLine {
                    word: w.name,
                    threshold: w.threshold,
                })
                .collect(),
            gain_db: s.gain_db,
            scorer: ScorerLine {
                rate_hz: s.rate_hz,
                lag_frames: s.timing.lag,
                context_frames: s.timing.context,
                heard_frames: s.heard_frames,
            },
            streams: s
                .streams
                .iter()
                .map(|stream| {
                    let (role, channels) = match stream.role {
                        Role::Beams { angles_rad } => (
                            RoleName::Beams,
                            angles_rad
                                .iter()
                                .enumerate()
                                .map(|(channel, &angle)| ChannelLine {
                                    channel,
                                    angle_rad: Some(angle),
                                })
                                .collect(),
                        ),
                        Role::Mic { channel } => (
                            RoleName::Mic,
                            vec![ChannelLine {
                                channel,
                                angle_rad: None,
                            }],
                        ),
                    };
                    StreamLine {
                        stream_key: stream.key.0,
                        clock_id: stream.clock.0,
                        epoch_id: stream.epoch,
                        role,
                        channels,
                    }
                })
                .collect(),
        },
    );
}

/// `wake_score`: one chunk of one channel, under the chunk's address.
pub fn score<W: Write>(lines: &mut Lines<W>, score: &Addressed<Score<'_>>) {
    let body = &score.body;
    lines.emit(
        "wake_score",
        &ScoreLine {
            at: AddressLine::of(&score.address),
            channel: body.channel,
            word: body.word,
            score: body.score,
        },
    );
}

/// `wake_claim`: a claim, under its address, the audio that made the scorer
/// fire.
pub fn claim<W: Write>(lines: &mut Lines<W>, claim: &Addressed<WakeClaim<'_>>) {
    let body = &claim.body;
    let direction = match body.direction {
        Direction::FixedBeam { angle } => DirectionLine::FixedBeam { angle_rad: angle },
    };
    lines.emit(
        "wake_claim",
        &ClaimLine {
            at: AddressLine::of(&claim.address),
            channel: body.channel,
            word: body.word,
            score: body.score,
            level: body.level,
            direction,
            wake_end_frame: body.wake_end,
        },
    );
}

/// `wake_crossing`: the single microphone fired, under the address of the
/// audio that made it fire.
pub fn crossing<W: Write>(lines: &mut Lines<W>, crossing: &Addressed<Crossing<'_>>) {
    let body = &crossing.body;
    lines.emit(
        "wake_crossing",
        &CrossingLine {
            at: AddressLine::of(&crossing.address),
            channel: body.channel,
            word: body.word,
            score: body.score,
            wake_end_frame: body.wake_end,
        },
    );
}

/// `wake_clipped`: samples of one channel saturated in the span its address
/// names, the span one call of the scoring read.
pub fn clipped<W: Write>(lines: &mut Lines<W>, clipped: &Addressed<Clipped>) {
    lines.emit(
        "wake_clipped",
        &ClippedLine {
            at: AddressLine::of(&clipped.address),
            channel: clipped.body.channel,
            samples: clipped.body.samples,
        },
    );
}

/// `wake_reset`: a scored stream's scorers were reset, under the address of
/// the discontinuity they were told of.
pub fn reset<W: Write>(lines: &mut Lines<W>, reset: &Addressed<Reset>) {
    lines.emit("wake_reset", &AddressLine::of(&reset.address));
}

#[cfg(test)]
mod tests {
    use super::*;
    use brenn_stage::{Address, Span};
    use serde_json::{Value, json};

    const EPOCH: EpochId = EpochId(0x00ab_cdef_0123_4567);

    fn at<B>(start: u64, end: u64, body: B) -> Addressed<B> {
        Addressed {
            address: Address {
                stream: StreamKey(9),
                epoch: EPOCH,
                span: Span::new(start, end).unwrap(),
            },
            body,
        }
    }

    /// The one line `write` wrote, parsed, less the envelope's stamp.
    fn one(write: impl FnOnce(&mut Lines<Vec<u8>>)) -> Value {
        let mut lines = Lines::new("test", Vec::new());
        write(&mut lines);
        let out = String::from_utf8(lines.into_inner()).unwrap();
        let mut all: Vec<Value> = out
            .lines()
            .map(|l| serde_json::from_str(l).expect("each line is JSON"))
            .collect();
        assert_eq!(all.len(), 1, "{all:?}");
        let mut line = all.remove(0);
        assert!(
            line.as_object_mut()
                .unwrap()
                .remove("ts_ms")
                .unwrap()
                .is_u64()
        );
        line
    }

    #[test]
    fn started_states_the_words_the_gain_the_scorer_and_the_streams() {
        let angles = [0.5f32, 1.5];
        let words = [Word {
            name: "hey_jarvis",
            threshold: 0.5,
        }];
        let streams = [
            Stream {
                key: StreamKey(9),
                clock: ClockId(3),
                epoch: EPOCH,
                role: Role::Beams {
                    angles_rad: &angles,
                },
            },
            Stream {
                key: StreamKey(1),
                clock: ClockId(3),
                epoch: EPOCH,
                role: Role::Mic { channel: 2 },
            },
        ];
        let s = Started {
            words: &words,
            gain_db: 20.0,
            rate_hz: 16_000,
            timing: Timing {
                lag: 1_279,
                context: 32_000,
            },
            heard_frames: 31_840,
            streams: &streams,
        };
        assert_eq!(
            one(|l| started(l, &s)),
            json!({
                "event": "wake_scoring_started",
                "words": [{ "word": "hey_jarvis", "threshold": 0.5 }],
                "gain_db": 20.0,
                "scorer": {
                    "rate_hz": 16_000,
                    "lag_frames": 1_279,
                    "context_frames": 32_000,
                    "heard_frames": 31_840,
                },
                "streams": [
                    {
                        "stream_key": 9,
                        "clock_id": 3,
                        "epoch_id": "00abcdef01234567",
                        "role": "beams",
                        "channels": [
                            { "channel": 0, "angle_rad": 0.5 },
                            { "channel": 1, "angle_rad": 1.5 },
                        ],
                    },
                    {
                        "stream_key": 1,
                        "clock_id": 3,
                        "epoch_id": "00abcdef01234567",
                        "role": "mic",
                        "channels": [{ "channel": 2 }],
                    },
                ],
            })
        );
    }

    #[test]
    fn a_score_carries_its_address_and_a_warmup_is_null() {
        for (score, printed) in [(Some(0.25f32), json!(0.25)), (None, json!(null))] {
            let body = Score {
                channel: 3,
                word: "hey_jarvis",
                score,
            };
            assert_eq!(
                one(|l| super::score(l, &at(1_280, 2_560, body))),
                json!({
                    "event": "wake_score",
                    "stream_key": 9,
                    "epoch_id": "00abcdef01234567",
                    "start_frame": 1_280,
                    "end_frame": 2_560,
                    "channel": 3,
                    "word": "hey_jarvis",
                    "score": printed,
                })
            );
        }
    }

    #[test]
    fn a_claim_states_its_span_level_direction_and_wake_end() {
        let body = WakeClaim {
            word: "hey_jarvis",
            channel: 1,
            score: 0.875,
            level: 0.0625,
            direction: Direction::FixedBeam { angle: 1.5 },
            wake_end: 40_000,
        };
        assert_eq!(
            one(|l| claim(l, &at(14_400, 46_240, body))),
            json!({
                "event": "wake_claim",
                "stream_key": 9,
                "epoch_id": "00abcdef01234567",
                "start_frame": 14_400,
                "end_frame": 46_240,
                "channel": 1,
                "word": "hey_jarvis",
                "score": 0.875,
                "level": 0.0625,
                "direction": { "kind": "fixed_beam", "angle_rad": 1.5 },
                "wake_end_frame": 40_000,
            })
        );
    }

    #[test]
    fn a_crossing_states_its_span_and_wake_end() {
        let body = Crossing {
            channel: 0,
            word: "hey_jarvis",
            score: 0.75,
            wake_end: 46_080,
        };
        assert_eq!(
            one(|l| crossing(l, &at(14_400, 46_240, body))),
            json!({
                "event": "wake_crossing",
                "stream_key": 9,
                "epoch_id": "00abcdef01234567",
                "start_frame": 14_400,
                "end_frame": 46_240,
                "channel": 0,
                "word": "hey_jarvis",
                "score": 0.75,
                "wake_end_frame": 46_080,
            })
        );
    }

    #[test]
    fn clipped_and_reset_carry_their_spans() {
        assert_eq!(
            one(|l| clipped(
                l,
                &at(
                    320,
                    640,
                    Clipped {
                        channel: 2,
                        samples: 17
                    }
                )
            )),
            json!({
                "event": "wake_clipped",
                "stream_key": 9,
                "epoch_id": "00abcdef01234567",
                "start_frame": 320,
                "end_frame": 640,
                "channel": 2,
                "samples": 17,
            })
        );
        for (start, end) in [(6_400, 6_720), (6_400, 6_400)] {
            assert_eq!(
                one(|l| reset(l, &at(start, end, Reset))),
                json!({
                    "event": "wake_reset",
                    "stream_key": 9,
                    "epoch_id": "00abcdef01234567",
                    "start_frame": start,
                    "end_frame": end,
                })
            );
        }
    }

    #[test]
    fn the_wake_events_are_the_per_frame_lines_written() {
        let mut lines = Lines::new("test", Vec::new());
        score(
            &mut lines,
            &at(
                0,
                1_280,
                Score {
                    channel: 0,
                    word: "w",
                    score: None,
                },
            ),
        );
        claim(
            &mut lines,
            &at(
                0,
                1_280,
                WakeClaim {
                    word: "w",
                    channel: 0,
                    score: 0.9,
                    level: 0.1,
                    direction: Direction::FixedBeam { angle: 0.0 },
                    wake_end: 1_000,
                },
            ),
        );
        crossing(
            &mut lines,
            &at(
                0,
                1_280,
                Crossing {
                    channel: 0,
                    word: "w",
                    score: 0.9,
                    wake_end: 1_000,
                },
            ),
        );
        clipped(
            &mut lines,
            &at(
                0,
                1_280,
                Clipped {
                    channel: 0,
                    samples: 1,
                },
            ),
        );
        reset(&mut lines, &at(1_280, 1_280, Reset));
        let out = String::from_utf8(lines.into_inner()).unwrap();
        let events: Vec<String> = out
            .lines()
            .map(|l| {
                let v: Value = serde_json::from_str(l).unwrap();
                v["event"].as_str().unwrap().to_owned()
            })
            .collect();
        assert_eq!(events, WAKE_EVENTS);
    }

    #[test]
    fn an_f32_printed_reads_back_to_the_same_bits() {
        for value in [
            0.1f32,
            1.0 / 3.0,
            f32::MIN_POSITIVE,
            f32::MAX,
            1.1754942e-38,
            0.99999,
            3.4028e-12,
        ] {
            let body = WakeClaim {
                word: "w",
                channel: 0,
                score: value,
                level: value,
                direction: Direction::FixedBeam { angle: value },
                wake_end: 0,
            };
            let line = one(|l| claim(l, &at(0, 1_280, body)));
            for text in [
                line["score"].to_string(),
                line["level"].to_string(),
                line["direction"]["angle_rad"].to_string(),
            ] {
                let back: f32 = text.parse().unwrap();
                assert_eq!(back.to_bits(), value.to_bits(), "{value} printed {text}");
            }
        }
    }
}
