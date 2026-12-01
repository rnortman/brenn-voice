//! What the event lines of both stream directions share.
//!
//! [`GrantedLine`] is the grant of a stream of either direction, as
//! `capture_started` and `playback_started` both carry it under `granted`:
//! `rate_hz`, `format`, `channels`, `period_frames`, `buffer_frames`, in that
//! order. `rate_hz` is nominal: what the device was asked for and granted,
//! not a measurement against any other clock; the periods and buffers are
//! counts of frames of that stream's device clock.

use alsa_pcm::StreamGranted;
use serde::Serialize;

/// What a stream was granted, as an event line carries it under `granted`.
/// Made only from a [`StreamGranted`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct GrantedLine {
    rate_hz: u32,
    format: &'static str,
    channels: u32,
    period_frames: u32,
    buffer_frames: u32,
}

impl From<&StreamGranted> for GrantedLine {
    fn from(g: &StreamGranted) -> Self {
        Self {
            rate_hz: g.rate_hz,
            format: g.format.name(),
            channels: g.channels,
            period_frames: g.period_frames,
            buffer_frames: g.buffer_frames,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use audio_input::SampleFormat;

    fn line(format: SampleFormat) -> String {
        serde_json::to_string(&GrantedLine::from(&StreamGranted {
            rate_hz: 16_000,
            channels: 2,
            format,
            period_frames: 320,
            buffer_frames: 1_280,
        }))
        .unwrap()
    }

    #[test]
    fn the_grant_is_written_with_its_five_fields_in_one_order() {
        assert_eq!(
            line(SampleFormat::S16Le),
            r#"{"rate_hz":16000,"format":"s16_le","channels":2,"period_frames":320,"buffer_frames":1280}"#
        );
    }

    #[test]
    fn the_format_is_written_by_its_name() {
        assert_eq!(
            line(SampleFormat::S32Le),
            r#"{"rate_hz":16000,"format":"s32_le","channels":2,"period_frames":320,"buffer_frames":1280}"#
        );
    }
}
