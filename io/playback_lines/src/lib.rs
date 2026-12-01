//! The plays of a file through a playback stream, as event lines.
//!
//! Functions over the caller's [`Lines`], in the envelope of [`event_lines`],
//! so that these lines and a capture's go out through one writer, in order.
//! Every line carries the clocks of its event as `mono_us` and `wall_us`, and
//! every line about a play its `at_frame`: the capture's position, in frames
//! delivered, when the event was seen, so a reader places a play against a
//! recording by frame as well as by clock.
//!
//! - `playback_started`: the device took the play's first frames. `play`
//!   counts the plays from 1; `path` is the file, `device` the PCM, `granted`
//!   what the device granted (`rate_hz`, `format`, `channels`,
//!   `period_frames`, `buffer_frames`), `file_channels` the file's channel
//!   count and `frames` the frames to be played.
//! - `playback_underrun`: the device underran and was recovered; the frames it
//!   had not taken are offered again. `frames_taken` is the play's position,
//!   `underruns` the play's underruns, this one included.
//! - `playback_ended`: the play is over. `reason` is `played` (the device
//!   played every frame and the stream is idle) or `stopped` (the play was cut
//!   short); `frames` the frames the device took, `underruns` the play's.
//! - `playback_failed`: no play, or no more plays. `reason` is `file`, `open`,
//!   `params` or `stream_died`; `detail` the error's text; and, once a play
//!   has started, that play's `play`, `frames` and `at_frame`.
//!
//! **Clocks.** Every `at_frame` is a frame index of the capture clock: the
//! capture's position when the event was seen, not an index of the playback
//! clock. `frames` and `frames_taken` count the frames the playback device
//! took of the play, from the play's own zero: a count and not an index of
//! the playback clock, running over every epoch of that clock the play went
//! through (one at its start and one more after each underrun). The two
//! clocks are related only by these pairs of readings, to within one capture
//! turn.

use std::fmt;
use std::io::Write;

use alsa_pcm::{ClockPair, Opened, PlaybackOpenError};
use event_lines::Lines;
use pcm_lines::GrantedLine;
use serde::Serialize;

/// Why playback failed, as `playback_failed`'s `reason` states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailReason {
    /// The file could not be read, or is not frames for the stream.
    File,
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
    /// The play was cut short.
    Stopped,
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
    /// The play, counted from 1.
    pub play: u32,
    /// The frames the device took: a count, not an index of the playback
    /// clock.
    pub frames: u64,
    /// The capture's position when the failure was seen, a frame index of the
    /// capture clock.
    pub at_frame: u64,
}

#[derive(Serialize)]
struct PlaybackStarted<'a> {
    play: u32,
    path: &'a str,
    device: &'a str,
    granted: GrantedLine,
    file_channels: u16,
    frames: u64,
    at_frame: u64,
    mono_us: u64,
    wall_us: u64,
}

#[derive(Serialize)]
struct PlaybackUnderrun {
    play: u32,
    frames_taken: u64,
    underruns: u64,
    at_frame: u64,
    mono_us: u64,
    wall_us: u64,
}

#[derive(Serialize)]
struct PlaybackEnded {
    play: u32,
    reason: EndReason,
    frames: u64,
    underruns: u64,
    at_frame: u64,
    mono_us: u64,
    wall_us: u64,
}

#[derive(Serialize)]
struct PlaybackFailed {
    reason: FailReason,
    detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    play: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    frames: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    at_frame: Option<u64>,
    mono_us: u64,
    wall_us: u64,
}

/// `playback_started`: play `play` of the file at `path`, `frames` frames of
/// a file of `file_channels` channels, on the stream `opened`. Written when
/// the device took the play's first frames, with the clocks read directly
/// after that write.
pub fn started<W: Write>(
    lines: &mut Lines<W>,
    play: u32,
    path: &str,
    opened: &Opened,
    file_channels: u16,
    frames: u64,
    at: At,
) {
    lines.emit(
        "playback_started",
        &PlaybackStarted {
            play,
            path,
            device: &opened.device,
            granted: GrantedLine::from(&opened.granted),
            file_channels,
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
    play: u32,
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
    play: u32,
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

    #[test]
    fn started_names_the_play_the_file_the_device_and_the_grant() {
        let line = one(|l| started(l, 1, "/tmp/wake.wav", &opened(), 1, 25_600, AT));
        assert_eq!(
            fields(line),
            json!({
                "event": "playback_started",
                "play": 1,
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
            (FailReason::Open, "open"),
            (FailReason::Params, "params"),
            (FailReason::StreamDied, "stream_died"),
        ] {
            assert_eq!(serde_json::to_value(reason).unwrap(), name);
        }
    }
}
