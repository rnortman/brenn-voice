//! What a device granted a capture stream, how the hello states each sample
//! format, and the stream a recording's hello and `Describe` state.

use audio_input::{ChannelRole, ParseError, SampleFormat, SpecError, StreamSpec};
use wire_frames::wide::MAX_WIDE_PCM_BYTES;
use wire_frames::wire::{Codec, Hello};

use crate::Description;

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

/// The [`SampleFormat`] a hello's `bits_per_sample` and `codec` state, the
/// inverse of [`hello_format`]; `None` for a pair that is no format.
pub fn sample_format(bits_per_sample: u8, codec: Codec) -> Option<SampleFormat> {
    match (bits_per_sample, codec) {
        (16, Codec::S16Le) => Some(SampleFormat::S16Le),
        (32, Codec::S32Le) => Some(SampleFormat::S32Le),
        _ => None,
    }
}

/// A recorded stream's description, rebuilt from its hello and `Describe`:
/// `rate_hz` is the recorded clock's nominal rate, the hello's; nothing is
/// measured, and no index passes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedStream {
    rate_hz: u32,
    format: SampleFormat,
    roles: Vec<ChannelRole>,
}

impl RecordedStream {
    /// The recorded clock's nominal rate, the hello's.
    pub fn rate_hz(&self) -> u32 {
        self.rate_hz
    }

    pub fn format(&self) -> SampleFormat {
        self.format
    }

    /// One role per channel, in interleave order.
    pub fn roles(&self) -> &[ChannelRole] {
        &self.roles
    }

    /// The stream's spec, which [`recorded_stream`] checked
    /// [`StreamSpec::new`] accepts.
    pub fn spec(&self) -> StreamSpec<'_> {
        StreamSpec::new(self.rate_hz, self.format, &self.roles)
            .expect("a recorded stream holds a spec StreamSpec accepts")
    }
}

/// Why a recording's hello and `Describe` state no stream spec.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum RecordedStreamError {
    #[error("{bits} bits of codec {codec:?} is no sample format")]
    Format { bits: u8, codec: Codec },
    #[error("the describe names {names} channels where the hello has {channels}")]
    Channels { names: usize, channels: u8 },
    #[error(
        "channel names {not_roles:?} of {names:?}: each is {}",
        ParseError::NotARole
    )]
    NotRoles {
        names: Vec<String>,
        not_roles: Vec<String>,
    },
    #[error("{0}")]
    Spec(SpecError),
}

/// The stream `hello` and `description` state: its nominal rate and format
/// from the hello, a role for each channel name. A pair that is no format,
/// a name that is not a role and a role list [`StreamSpec::new`] refuses are
/// refused; nothing is coerced.
pub fn recorded_stream(
    hello: &Hello,
    description: &Description,
) -> Result<RecordedStream, RecordedStreamError> {
    let format =
        sample_format(hello.bits_per_sample, hello.codec).ok_or(RecordedStreamError::Format {
            bits: hello.bits_per_sample,
            codec: hello.codec,
        })?;
    let names = &description.channel_names;
    if names.len() != usize::from(hello.channels) {
        return Err(RecordedStreamError::Channels {
            names: names.len(),
            channels: hello.channels,
        });
    }
    let parsed: Vec<Result<ChannelRole, _>> = names.iter().map(|n| n.parse()).collect();
    if parsed.iter().any(Result::is_err) {
        return Err(RecordedStreamError::NotRoles {
            names: names.clone(),
            not_roles: names
                .iter()
                .zip(&parsed)
                .filter(|(_, p)| p.is_err())
                .map(|(n, _)| n.clone())
                .collect(),
        });
    }
    let roles: Vec<ChannelRole> = parsed.into_iter().map(Result::unwrap).collect();
    StreamSpec::new(hello.sample_rate_hz, format, &roles).map_err(RecordedStreamError::Spec)?;
    Ok(RecordedStream {
        rate_hz: hello.sample_rate_hz,
        format,
        roles,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wire_frames::wire::{AUDIO_PROTOCOL_VERSION, ChannelSource};

    #[test]
    fn sample_format_inverts_hello_format() {
        for format in [SampleFormat::S16Le, SampleFormat::S32Le] {
            let (bits, codec) = hello_format(format);
            assert_eq!(sample_format(bits, codec), Some(format));
        }
        assert_eq!(sample_format(16, Codec::S32Le), None);
        assert_eq!(sample_format(32, Codec::S16Le), None);
        assert_eq!(sample_format(24, Codec::S32Le), None);
    }

    fn hello(channels: u8, bits: u8, codec: Codec) -> Hello {
        Hello {
            version: AUDIO_PROTOCOL_VERSION,
            pod_id: "bench".try_into().unwrap(),
            sample_rate_hz: 16_000,
            bits_per_sample: bits,
            channels,
            codec,
            channel_source: ChannelSource::Described,
        }
    }

    fn description(names: &[&str]) -> Description {
        Description {
            schema: 2,
            channel_names: names.iter().map(|n| (*n).to_owned()).collect(),
            period_frames: 320,
            mono_us: 0,
        }
    }

    #[test]
    fn a_capture_layout_is_rebuilt_as_its_roles() {
        let names = ["reference", "mic0", "mic1", "mic2", "mic3", "mic4"];
        let stream = recorded_stream(&hello(6, 32, Codec::S32Le), &description(&names)).unwrap();
        assert_eq!(stream.rate_hz, 16_000);
        assert_eq!(stream.format, SampleFormat::S32Le);
        let mut roles = vec![ChannelRole::PlaybackReference];
        roles.extend((0..5).map(|index| ChannelRole::Microphone { index }));
        assert_eq!(stream.roles, roles);
        let spec = stream.spec();
        assert_eq!(spec.channels(), 6);
        assert_eq!(spec.rate_hz(), 16_000);
    }

    #[test]
    fn names_that_are_not_roles_are_refused_with_every_name() {
        let names = ["mic0", "left", "Mic1", "beam2"];
        let err = recorded_stream(&hello(4, 16, Codec::S16Le), &description(&names)).unwrap_err();
        assert_eq!(
            err,
            RecordedStreamError::NotRoles {
                names: names.iter().map(|n| (*n).to_owned()).collect(),
                not_roles: vec!["left".to_owned(), "Mic1".to_owned()],
            }
        );
        assert!(err.to_string().contains("\"left\""), "{err}");
        assert!(
            err.to_string()
                .ends_with(&audio_input::ParseError::NotARole.to_string()),
            "{err}"
        );
    }

    #[test]
    fn a_role_twice_no_format_and_a_count_mismatch_are_refused() {
        let err = recorded_stream(&hello(2, 16, Codec::S16Le), &description(&["mic0", "mic0"]))
            .unwrap_err();
        assert_eq!(
            err,
            RecordedStreamError::Spec(SpecError::RoleTwice(ChannelRole::Microphone { index: 0 }))
        );
        let err =
            recorded_stream(&hello(1, 16, Codec::S32Le), &description(&["mic0"])).unwrap_err();
        assert_eq!(
            err,
            RecordedStreamError::Format {
                bits: 16,
                codec: Codec::S32Le
            }
        );
        let err =
            recorded_stream(&hello(2, 16, Codec::S16Le), &description(&["mic0"])).unwrap_err();
        assert_eq!(
            err,
            RecordedStreamError::Channels {
                names: 1,
                channels: 2
            }
        );
    }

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
