//! What a device granted a capture stream, and how the hello states each
//! sample format.

use audio_input::SampleFormat;
use wire_frames::wide::MAX_WIDE_PCM_BYTES;
use wire_frames::wire::Codec;

/// The stream parameters the device granted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Granted {
    /// The nominal rate of the capture clock: what the device was asked for
    /// and granted, not a measurement against any other clock.
    pub rate_hz: u32,
    pub channels: u32,
    pub sample_format: SampleFormat,
    /// A count of frames of the capture clock.
    pub period_frames: u32,
    /// A count of frames of the capture clock.
    pub buffer_frames: u32,
}

impl Granted {
    /// Bytes of one frame: one sample per channel.
    pub fn frame_bytes(&self) -> usize {
        self.channels as usize * self.sample_format.bytes_per_sample()
    }

    /// The most whole frames one audio frame can carry: a count of frames,
    /// and no duration.
    ///
    /// # Panics
    ///
    /// If the grant has no channels.
    pub fn max_block_frames(&self) -> usize {
        MAX_WIDE_PCM_BYTES / self.frame_bytes()
    }
}

/// The hello's `bits_per_sample` and `codec` for `format`. The match is
/// exhaustive, so a format [`SampleFormat`] gains is not recorded until it
/// has an arm here.
pub fn hello_format(format: SampleFormat) -> (u8, Codec) {
    match format {
        SampleFormat::S16Le => (16, Codec::S16Le),
        SampleFormat::S32Le => (32, Codec::S32Le),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_format_is_its_width_and_codec_on_the_wire() {
        assert_eq!(hello_format(SampleFormat::S16Le), (16, Codec::S16Le));
        assert_eq!(hello_format(SampleFormat::S32Le), (32, Codec::S32Le));
        assert_eq!(SampleFormat::S16Le.bytes_per_sample(), 2);
        assert_eq!(SampleFormat::S32Le.bytes_per_sample(), 4);
    }

    #[test]
    fn a_block_holds_the_most_whole_frames_that_fit_a_wide_audio_frame() {
        let g = Granted {
            rate_hz: 16_000,
            channels: 6,
            sample_format: SampleFormat::S16Le,
            period_frames: 320,
            buffer_frames: 5120,
        };
        assert_eq!(g.frame_bytes(), 12);
        assert_eq!(g.max_block_frames(), MAX_WIDE_PCM_BYTES / 12);
    }
}
