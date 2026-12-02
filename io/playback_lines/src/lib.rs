//! The plays of a queue through a playback stream, as event lines.
//!
//! Functions over the caller's [`Lines`], in the envelope of [`event_lines`],
//! so that these lines and a capture's go out through one writer, in order.
//! Every line carries the clocks of its event as `mono_us` and `wall_us`, and
//! every line about a play its `at_frame`: the capture's position, in frames
//! delivered, when the event was seen, so a reader places a play against a
//! recording by frame as well as by clock.
//!
//! A play's source ([`Source`]) is written as `source`: `file`, with `path`
//! the file and `file_channels` its channel count, or `speech`, with `text`
//! what was said.
//!
//! - `playback_started`: the device took the play's first frames. `play` is
//!   the queue's number for the play, counted from 1; the source; `device`
//!   the PCM, `granted` what the device granted (`rate_hz`, `format`,
//!   `channels`, `period_frames`, `buffer_frames`), and `frames` the frames to
//!   be played.
//! - `playback_underrun`: the device underran and was recovered; the frames it
//!   had not taken are offered again. `frames_taken` is the play's position,
//!   `underruns` the play's underruns, this one included.
//! - `playback_ended`: the play is over. `reason` is `played` (the device
//!   played every frame and the stream is idle), `cut` (a cut for its owner
//!   ended it) or `stopped` (everything held was stopped); `frames` the frames
//!   the device took, `underruns` the play's.
//! - `playback_evicted`: a play accepted and never started was dropped.
//!   `play`, the source, `reason` (`stopped`, `cut` or `stream_died`) and
//!   `frames`, the play's length.
//! - `playback_rejected`: the queue did not accept a play. The source and
//!   `reason` (`queue_full`, `stream_dead` or `shape`); no `play`, since a
//!   rejected play was never numbered.
//! - `playback_failed`: no play, or no more plays. `reason` is `file`,
//!   `synthesis`, `open`, `params` or `stream_died`; `detail` the error's
//!   text; and, once a play has started, that play's `play`, `frames` and
//!   `at_frame`.
//! - `speech_synthesised`: a text was made into frames for the stream:
//!   `text`, the service's `url`, `model` and `voice`, the frames' nominal
//!   `rate_hz`, their `channels` and `frames`, and `elapsed_us`, how long the
//!   request took.
//!
//! **Clocks.** Every `at_frame` is a frame index of the capture clock: the
//! capture's position when the event was seen, not an index of the playback
//! clock. `frames` and `frames_taken` count the frames the playback device
//! took of the play, from the play's own zero: a count and not an index of
//! the playback clock, running over every epoch of that clock the play went
//! through (one at its start and one more after each underrun). The two
//! clocks are related only by these pairs of readings, to within one capture
//! turn. An evicted or a rejected play was never on the playback clock; its
//! `frames` is its length. A `speech_synthesised` line is about frames on no
//! clock: `rate_hz` is their nominal rate, and `elapsed_us` is the difference
//! of two of this host's monotonic readings taken around the request.

use std::fmt;
use std::io::Write;

use alsa_pcm::{ClockPair, Opened, PlaybackOpenError};
use event_lines::Lines;
use pcm_lines::GrantedLine;
use serde::Serialize;

/// What a play plays, as its lines name it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum Source {
    /// A file: its path as given, and its channel count.
    File { path: String, file_channels: u16 },
    /// Speech made from `text`.
    Speech { text: String },
}

/// Why playback failed, as `playback_failed`'s `reason` states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailReason {
    /// The file could not be read, or is not frames for the stream.
    File,
    /// The text could not be made into frames for the stream: the service
    /// failed, or what it said is not frames for the stream.
    Synthesis,
    /// The card list could not be read, no single card answered, or the
    /// playback PCM would not open; a busy device says so in `detail`.
    Open,
    /// The device refused the parameters; `detail` carries what it advertises.
    Params,
    /// The stream failed past recovery.
    StreamDied,
}

impl FailReason {
    /// The reason a playback stream that would not open failed.
    pub fn of(error: &PlaybackOpenError) -> Self {
        match error {
            PlaybackOpenError::Enumerate { .. }
            | PlaybackOpenError::Select(_)
            | PlaybackOpenError::Open { .. } => Self::Open,
            PlaybackOpenError::Params { .. } => Self::Params,
        }
    }
}

/// How a play ended, as `playback_ended`'s `reason` states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EndReason {
    /// Every frame was played and the stream is idle.
    Played,
    /// A cut for the play's owner ended it.
    Cut,
    /// Everything held was stopped.
    Stopped,
}

/// Why a play that never started was dropped, as `playback_evicted`'s
/// `reason` states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EvictReason {
    /// Everything held was stopped.
    Stopped,
    /// A cut for the play's owner.
    Cut,
    /// The stream died.
    StreamDied,
}

/// Why the queue did not accept a play, as `playback_rejected`'s `reason`
/// states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RejectReason {
    /// The most plays allowed already wait beyond the one running.
    QueueFull,
    /// The stream has died.
    StreamDead,
    /// The frames were made for another stream's shape.
    Shape,
}

/// Where an event was seen: the capture's position and the clocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct At {
    /// Frames the capture had delivered: a frame index of the capture clock,
    /// not of the playback clock.
    pub frame: u64,
    /// This host's monotonic and wall readings.
    pub clocks: ClockPair,
}

/// The play a failure ended, as `playback_failed` states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InPlay {
    /// The queue's number for the play, counted from 1.
    pub play: u64,
    /// The frames the device took: a count, not an index of the playback
    /// clock.
    pub frames: u64,
    /// The capture's position when the failure was seen, a frame index of the
    /// capture clock.
    pub at_frame: u64,
}

#[derive(Serialize)]
struct PlaybackStarted<'a> {
    play: u64,
    #[serde(flatten)]
    source: &'a Source,
    device: &'a str,
    granted: GrantedLine,
    frames: u64,
    at_frame: u64,
    mono_us: u64,
    wall_us: u64,
}

#[derive(Serialize)]
struct PlaybackUnderrun {
    play: u64,
    frames_taken: u64,
    underruns: u64,
    at_frame: u64,
    mono_us: u64,
    wall_us: u64,
}

#[derive(Serialize)]
struct PlaybackEnded {
    play: u64,
    reason: EndReason,
    frames: u64,
    underruns: u64,
    at_frame: u64,
    mono_us: u64,
    wall_us: u64,
}

#[derive(Serialize)]
struct PlaybackEvicted<'a> {
    play: u64,
    #[serde(flatten)]
    source: &'a Source,
    reason: EvictReason,
    frames: u64,
    at_frame: u64,
    mono_us: u64,
    wall_us: u64,
}

#[derive(Serialize)]
struct PlaybackRejected<'a> {
    #[serde(flatten)]
    source: &'a Source,
    reason: RejectReason,
    at_frame: u64,
    mono_us: u64,
    wall_us: u64,
}

#[derive(Serialize)]
struct SpeechSynthesised<'a> {
    text: &'a str,
    url: &'a str,
    model: &'a str,
    voice: &'a str,
    rate_hz: u32,
    channels: u16,
    frames: u64,
    elapsed_us: u64,
    mono_us: u64,
    wall_us: u64,
}

#[derive(Serialize)]
struct PlaybackFailed {
    reason: FailReason,
    detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    play: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    frames: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    at_frame: Option<u64>,
    mono_us: u64,
    wall_us: u64,
}

/// `playback_started`: play `play` of `source`, `frames` frames, on the stream
/// `opened`. Written when the device took the play's first frames, with the
/// clocks read directly after that write.
pub fn started<W: Write>(
    lines: &mut Lines<W>,
    play: u64,
    source: &Source,
    opened: &Opened,
    frames: u64,
    at: At,
) {
    lines.emit(
        "playback_started",
        &PlaybackStarted {
            play,
            source,
            device: &opened.device,
            granted: GrantedLine::from(&opened.granted),
            frames,
            at_frame: at.frame,
            mono_us: at.clocks.mono_us,
            wall_us: at.clocks.wall_us,
        },
    );
}

/// `playback_underrun`: play `play` underran at `frames_taken` and the stream
/// was recovered; `underruns` is the play's count, this one included.
pub fn underrun<W: Write>(
    lines: &mut Lines<W>,
    play: u64,
    frames_taken: u64,
    underruns: u64,
    at: At,
) {
    lines.emit(
        "playback_underrun",
        &PlaybackUnderrun {
            play,
            frames_taken,
            underruns,
            at_frame: at.frame,
            mono_us: at.clocks.mono_us,
            wall_us: at.clocks.wall_us,
        },
    );
}

/// `playback_ended`: play `play` is over, for `reason`, after the device took
/// `frames` frames with `underruns` underruns.
pub fn ended<W: Write>(
    lines: &mut Lines<W>,
    play: u64,
    reason: EndReason,
    frames: u64,
    underruns: u64,
    at: At,
) {
    lines.emit(
        "playback_ended",
        &PlaybackEnded {
            play,
            reason,
            frames,
            underruns,
            at_frame: at.frame,
            mono_us: at.clocks.mono_us,
            wall_us: at.clocks.wall_us,
        },
    );
}

/// `playback_evicted`: play `play` of `source`, `frames` frames long, was
/// accepted and dropped for `reason` before the device took a frame of it.
pub fn evicted<W: Write>(
    lines: &mut Lines<W>,
    play: u64,
    source: &Source,
    reason: EvictReason,
    frames: u64,
    at: At,
) {
    lines.emit(
        "playback_evicted",
        &PlaybackEvicted {
            play,
            source,
            reason,
            frames,
            at_frame: at.frame,
            mono_us: at.clocks.mono_us,
            wall_us: at.clocks.wall_us,
        },
    );
}

/// `playback_rejected`: a play of `source` was not accepted, for `reason`.
pub fn rejected<W: Write>(lines: &mut Lines<W>, source: &Source, reason: RejectReason, at: At) {
    lines.emit(
        "playback_rejected",
        &PlaybackRejected {
            source,
            reason,
            at_frame: at.frame,
            mono_us: at.clocks.mono_us,
            wall_us: at.clocks.wall_us,
        },
    );
}

/// What a service was asked to say and what it said, as `speech_synthesised`
/// states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Synthesised<'a> {
    /// The text, as given.
    pub text: &'a str,
    /// The service's base URL.
    pub url: &'a str,
    /// The model, as the service names it.
    pub model: &'a str,
    /// The voice, as the service names it.
    pub voice: &'a str,
    /// The frames' nominal rate, on no clock.
    pub rate_hz: u32,
    /// Their channel count.
    pub channels: u16,
    /// Their number: a count, not an index.
    pub frames: u64,
    /// How long the request took: the difference of two of this host's
    /// monotonic readings taken around it.
    pub elapsed_us: u64,
}

/// `speech_synthesised`: `what` was made into frames for the stream, written
/// with the clocks `at`.
pub fn synthesised<W: Write>(lines: &mut Lines<W>, what: Synthesised<'_>, at: ClockPair) {
    lines.emit(
        "speech_synthesised",
        &SpeechSynthesised {
            text: what.text,
            url: what.url,
            model: what.model,
            voice: what.voice,
            rate_hz: what.rate_hz,
            channels: what.channels,
            frames: what.frames,
            elapsed_us: what.elapsed_us,
            mono_us: at.mono_us,
            wall_us: at.wall_us,
        },
    );
}

/// `playback_failed`: playback is over for `reason`, with `detail`. `during`
/// is the play the failure ended, `None` before any play started; its fields
/// are absent from the line then.
pub fn failed<W: Write>(
    lines: &mut Lines<W>,
    reason: FailReason,
    detail: &dyn fmt::Display,
    during: Option<InPlay>,
    at: ClockPair,
) {
    lines.emit(
        "playback_failed",
        &PlaybackFailed {
            reason,
            detail: detail.to_string(),
            play: during.map(|p| p.play),
            frames: during.map(|p| p.frames),
            at_frame: during.map(|p| p.at_frame),
            mono_us: at.mono_us,
            wall_us: at.wall_us,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use alsa_pcm::{SelectError, StreamGranted};
    use audio_input::SampleFormat;
    use serde_json::{Value, json};

    const CLOCKS: ClockPair = ClockPair {
        mono_us: 1_000,
        wall_us: 2_000,
    };

    const AT: At = At {
        frame: 32_000,
        clocks: CLOCKS,
    };

    fn opened() -> Opened {
        Opened {
            card: None,
            device: "hw:2".to_owned(),
            granted: StreamGranted {
                rate_hz: 16_000,
                channels: 2,
                format: SampleFormat::S16Le,
                period_frames: 320,
                buffer_frames: 1_280,
            },
        }
    }

    /// The one line `write` wrote, parsed.
    fn one(write: impl FnOnce(&mut Lines<Vec<u8>>)) -> Value {
        let mut lines = Lines::new("test", Vec::new());
        write(&mut lines);
        let out = String::from_utf8(lines.into_inner()).unwrap();
        let all: Vec<Value> = out
            .lines()
            .map(|l| serde_json::from_str(l).expect("each line is JSON"))
            .collect();
        assert_eq!(all.len(), 1, "{all:?}");
        all.into_iter().next().unwrap()
    }

    /// The line's keys and values, without the envelope's stamp.
    fn fields(mut line: Value) -> Value {
        let map = line.as_object_mut().unwrap();
        assert!(map.remove("ts_ms").unwrap().is_u64());
        line
    }

    fn file() -> Source {
        Source::File {
            path: "/tmp/wake.wav".to_owned(),
            file_channels: 1,
        }
    }

    fn speech() -> Source {
        Source::Speech {
            text: "Hello there.".to_owned(),
        }
    }

    #[test]
    fn started_names_the_play_the_file_the_device_and_the_grant() {
        let line = one(|l| started(l, 1, &file(), &opened(), 25_600, AT));
        assert_eq!(
            fields(line),
            json!({
                "event": "playback_started",
                "play": 1,
                "source": "file",
                "path": "/tmp/wake.wav",
                "device": "hw:2",
                "granted": {
                    "rate_hz": 16_000,
                    "channels": 2,
                    "format": "s16_le",
                    "period_frames": 320,
                    "buffer_frames": 1_280,
                },
                "file_channels": 1,
                "frames": 25_600,
                "at_frame": 32_000,
                "mono_us": 1_000,
                "wall_us": 2_000,
            })
        );
    }

    #[test]
    fn started_for_speech_names_its_text_where_a_file_names_its_path() {
        let line = one(|l| started(l, 3, &speech(), &opened(), 96_000, AT));
        assert_eq!(
            fields(line),
            json!({
                "event": "playback_started",
                "play": 3,
                "source": "speech",
                "text": "Hello there.",
                "device": "hw:2",
                "granted": {
                    "rate_hz": 16_000,
                    "channels": 2,
                    "format": "s16_le",
                    "period_frames": 320,
                    "buffer_frames": 1_280,
                },
                "frames": 96_000,
                "at_frame": 32_000,
                "mono_us": 1_000,
                "wall_us": 2_000,
            })
        );
    }

    #[test]
    fn evicted_names_the_play_its_source_the_reason_and_its_length() {
        for (reason, name) in [
            (EvictReason::Stopped, "stopped"),
            (EvictReason::Cut, "cut"),
            (EvictReason::StreamDied, "stream_died"),
        ] {
            let line = one(|l| evicted(l, 2, &speech(), reason, 96_000, AT));
            assert_eq!(
                fields(line),
                json!({
                    "event": "playback_evicted",
                    "play": 2,
                    "source": "speech",
                    "text": "Hello there.",
                    "reason": name,
                    "frames": 96_000,
                    "at_frame": 32_000,
                    "mono_us": 1_000,
                    "wall_us": 2_000,
                })
            );
        }
        let line = one(|l| evicted(l, 4, &file(), EvictReason::Stopped, 25_600, AT));
        assert_eq!(
            fields(line),
            json!({
                "event": "playback_evicted",
                "play": 4,
                "source": "file",
                "path": "/tmp/wake.wav",
                "file_channels": 1,
                "reason": "stopped",
                "frames": 25_600,
                "at_frame": 32_000,
                "mono_us": 1_000,
                "wall_us": 2_000,
            })
        );
    }

    #[test]
    fn rejected_names_its_source_and_the_reason_and_no_play() {
        for (reason, name) in [
            (RejectReason::QueueFull, "queue_full"),
            (RejectReason::StreamDead, "stream_dead"),
            (RejectReason::Shape, "shape"),
        ] {
            let line = one(|l| rejected(l, &file(), reason, AT));
            assert_eq!(
                fields(line),
                json!({
                    "event": "playback_rejected",
                    "source": "file",
                    "path": "/tmp/wake.wav",
                    "file_channels": 1,
                    "reason": name,
                    "at_frame": 32_000,
                    "mono_us": 1_000,
                    "wall_us": 2_000,
                })
            );
        }
        let line = one(|l| rejected(l, &speech(), RejectReason::QueueFull, AT));
        assert_eq!(
            fields(line),
            json!({
                "event": "playback_rejected",
                "source": "speech",
                "text": "Hello there.",
                "reason": "queue_full",
                "at_frame": 32_000,
                "mono_us": 1_000,
                "wall_us": 2_000,
            })
        );
    }

    #[test]
    fn synthesised_names_the_text_the_service_and_the_frames() {
        let what = Synthesised {
            text: "Hello there.",
            url: "http://127.0.0.1:8000",
            model: "speaches-ai/Kokoro-82M-v1.0-ONNX",
            voice: "af_heart",
            rate_hz: 16_000,
            channels: 1,
            frames: 21_845,
            elapsed_us: 60_000,
        };
        let line = one(|l| synthesised(l, what, CLOCKS));
        assert_eq!(
            fields(line),
            json!({
                "event": "speech_synthesised",
                "text": "Hello there.",
                "url": "http://127.0.0.1:8000",
                "model": "speaches-ai/Kokoro-82M-v1.0-ONNX",
                "voice": "af_heart",
                "rate_hz": 16_000,
                "channels": 1,
                "frames": 21_845,
                "elapsed_us": 60_000,
                "mono_us": 1_000,
                "wall_us": 2_000,
            })
        );
    }

    #[test]
    fn a_synthesis_failure_carries_the_failures_text() {
        let line = one(|l| {
            failed(
                l,
                FailReason::Synthesis,
                &"refused: status 404: model not found",
                None,
                CLOCKS,
            )
        });
        assert_eq!(
            fields(line),
            json!({
                "event": "playback_failed",
                "reason": "synthesis",
                "detail": "refused: status 404: model not found",
                "mono_us": 1_000,
                "wall_us": 2_000,
            })
        );
    }

    #[test]
    fn an_underrun_names_the_play_its_position_and_its_count() {
        let line = one(|l| underrun(l, 2, 6_400, 3, AT));
        assert_eq!(
            fields(line),
            json!({
                "event": "playback_underrun",
                "play": 2,
                "frames_taken": 6_400,
                "underruns": 3,
                "at_frame": 32_000,
                "mono_us": 1_000,
                "wall_us": 2_000,
            })
        );
    }

    #[test]
    fn ended_names_the_reason_the_frames_and_the_underruns() {
        for (reason, name) in [
            (EndReason::Played, "played"),
            (EndReason::Cut, "cut"),
            (EndReason::Stopped, "stopped"),
        ] {
            let line = one(|l| ended(l, 1, reason, 25_600, 0, AT));
            assert_eq!(
                fields(line),
                json!({
                    "event": "playback_ended",
                    "play": 1,
                    "reason": name,
                    "frames": 25_600,
                    "underruns": 0,
                    "at_frame": 32_000,
                    "mono_us": 1_000,
                    "wall_us": 2_000,
                })
            );
        }
    }

    #[test]
    fn a_failure_before_any_play_carries_no_play() {
        let line = one(|l| {
            failed(
                l,
                FailReason::File,
                &"the file is at 48000 Hz; the stream is at 16000 Hz",
                None,
                CLOCKS,
            )
        });
        assert_eq!(
            fields(line),
            json!({
                "event": "playback_failed",
                "reason": "file",
                "detail": "the file is at 48000 Hz; the stream is at 16000 Hz",
                "mono_us": 1_000,
                "wall_us": 2_000,
            })
        );
    }

    #[test]
    fn a_failure_during_a_play_names_it() {
        let during = InPlay {
            play: 2,
            frames: 960,
            at_frame: 48_000,
        };
        let line = one(|l| {
            failed(
                l,
                FailReason::StreamDied,
                &"No such device",
                Some(during),
                CLOCKS,
            )
        });
        assert_eq!(
            fields(line),
            json!({
                "event": "playback_failed",
                "reason": "stream_died",
                "detail": "No such device",
                "play": 2,
                "frames": 960,
                "at_frame": 48_000,
                "mono_us": 1_000,
                "wall_us": 2_000,
            })
        );
    }

    #[test]
    fn each_open_error_has_its_reason() {
        let cases = [
            (
                PlaybackOpenError::Enumerate {
                    detail: "d".to_owned(),
                },
                FailReason::Open,
            ),
            (
                PlaybackOpenError::Select(SelectError::NoMatch {
                    needle: "x".to_owned(),
                    cards: vec![],
                }),
                FailReason::Open,
            ),
            (
                PlaybackOpenError::Open {
                    device: "hw:2".to_owned(),
                    detail: "busy".to_owned(),
                },
                FailReason::Open,
            ),
            (
                PlaybackOpenError::Params {
                    device: "hw:2".to_owned(),
                    detail: "refused".to_owned(),
                },
                FailReason::Params,
            ),
        ];
        for (error, reason) in cases {
            assert_eq!(FailReason::of(&error), reason, "{error:?}");
        }
    }

    #[test]
    fn each_reason_has_its_name() {
        for (reason, name) in [
            (FailReason::File, "file"),
            (FailReason::Synthesis, "synthesis"),
            (FailReason::Open, "open"),
            (FailReason::Params, "params"),
            (FailReason::StreamDied, "stream_died"),
        ] {
            assert_eq!(serde_json::to_value(reason).unwrap(), name);
        }
    }
}
