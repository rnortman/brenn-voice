//! The bytes of a WAV file as interleaved 16-bit frames for a stream of a
//! stated rate and channel count: [`frames_for`].
//!
//! A file with the stream's channel count is taken as it is; a one-channel
//! file for a two-channel stream is put on both channels of each frame with
//! [`expand_mono_to_stereo`]. Nothing is resampled or converted: a file at
//! another rate, of another sample format or of another channel count is
//! refused with a [`WavError`] that says what the file holds and what was
//! wanted.
//!
//! **Clocks.** A file's frames have a nominal rate and no clock until a
//! device plays them: no index, no stream key and no epoch. The file's rate
//! is compared with the stream's nominal rate, never converted, and nothing
//! here reads a clock.
//!
//! It allocates when a file is loaded and not after: the decoded samples, and
//! for a one-channel file the expanded frames beside them, the decoded ones
//! freed on return.

use std::fmt;

use audio_output::expand_mono_to_stereo;
use hound::{SampleFormat, WavReader};

/// A file's frames, ready for the stream they were loaded for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WavFrames {
    /// Interleaved frames of the stream's channel count.
    pub samples: Vec<i16>,
    /// The frames in `samples`: a count, with no index and no clock.
    pub frames: u64,
    /// The channel count of the file.
    pub file_channels: u16,
}

/// Why a file's bytes are not frames for the stream asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WavError {
    /// The bytes are not a WAV file the decoder reads.
    NotWav { detail: String },
    /// The samples are not 16-bit integer PCM. `holds` names what they are.
    NotPcm16 { holds: String },
    /// The samples are 16-bit integers each stored in more than 2 bytes.
    WideContainer,
    /// The file is at another rate. Both are nominal rates, compared and
    /// never converted.
    Rate { file_hz: u32, wanted_hz: u32 },
    /// The file has a channel count that is neither the stream's nor one for
    /// a two-channel stream.
    Channels { file: u16, wanted: u16 },
    /// The file holds no frames.
    NoFrames,
    /// The header states sample data that is not a whole number of frames.
    PartialFrame { detail: String },
    /// The sample data ends short of what the header states: after `read`
    /// samples of the `stated` ones, possibly inside a frame.
    Truncated {
        stated: u64,
        read: u64,
        channels: u16,
    },
}

impl fmt::Display for WavError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotWav { detail } => write!(f, "not a WAV file: {detail}"),
            Self::NotPcm16 { holds } => write!(
                f,
                "the file holds {holds} samples; 16-bit integer PCM is wanted"
            ),
            Self::WideContainer => write!(
                f,
                "the file holds 16-bit integer samples each stored in more than 2 bytes; \
                 16-bit integer PCM in 2 bytes is wanted"
            ),
            Self::Rate { file_hz, wanted_hz } => write!(
                f,
                "the file is at {file_hz} Hz; the stream is at {wanted_hz} Hz"
            ),
            Self::Channels { file, wanted } => {
                write!(
                    f,
                    "the file has {file} channels; a {wanted}-channel stream takes a file of {wanted}"
                )?;
                if *wanted == 2 {
                    write!(f, " or of 1")?;
                }
                Ok(())
            }
            Self::NoFrames => write!(f, "the file holds no frames; at least one is wanted"),
            Self::PartialFrame { detail } => write!(
                f,
                "the file's sample data is not a whole number of frames ({detail})"
            ),
            Self::Truncated {
                stated,
                read,
                channels,
            } => write!(
                f,
                "the file's header states {stated} samples ({} frames of {channels} channels), \
                 and its sample data ends after {read}",
                stated / u64::from((*channels).max(1))
            ),
        }
    }
}

impl std::error::Error for WavError {}

/// What the decoder's refusal to open a file says the file is. The decoder
/// refuses a data chunk that is not whole samples, or not whole frames, with
/// these two texts; anything else it refuses is not a WAV file it reads.
fn refused(e: hound::Error) -> WavError {
    match e {
        hound::Error::FormatError(
            detail @ ("data chunk length is not a multiple of sample size"
            | "invalid data chunk length"),
        ) => WavError::PartialFrame {
            detail: detail.to_owned(),
        },
        hound::Error::Unsupported => WavError::NotPcm16 {
            holds: "an encoding other than PCM".to_owned(),
        },
        e => WavError::NotWav {
            detail: e.to_string(),
        },
    }
}

/// The bytes of a WAV file as interleaved frames for a stream of `rate_hz`
/// and `channels`. A file of `channels` channels is taken as it is; a
/// one-channel file for a two-channel stream is put on both channels. Refused:
/// bytes that are not a WAV file, samples that are not 16-bit integer PCM, a
/// rate other than `rate_hz`, any other channel count, no frames, and sample
/// data that ends inside a frame or short of what the header states.
///
/// `rate_hz` is the stream's nominal rate; the frames returned are taken as
/// consecutive frames at it, on whatever clock plays them.
pub fn frames_for(wav: &[u8], rate_hz: u32, channels: u16) -> Result<WavFrames, WavError> {
    let mut reader = WavReader::new(wav).map_err(refused)?;
    let spec = reader.spec();
    let kind = match spec.sample_format {
        SampleFormat::Int => "integer",
        SampleFormat::Float => "float",
    };
    if spec.sample_format != SampleFormat::Int || spec.bits_per_sample != 16 {
        return Err(WavError::NotPcm16 {
            holds: format!("{}-bit {kind}", spec.bits_per_sample),
        });
    }
    if spec.sample_rate != rate_hz {
        return Err(WavError::Rate {
            file_hz: spec.sample_rate,
            wanted_hz: rate_hz,
        });
    }
    let mono_to_two = spec.channels == 1 && channels == 2;
    if spec.channels != channels && !mono_to_two {
        return Err(WavError::Channels {
            file: spec.channels,
            wanted: channels,
        });
    }
    let stated = reader.len() as usize;
    if stated == 0 {
        return Err(WavError::NoFrames);
    }
    // No more than the bytes can hold, whatever the header states.
    let mut decoded = Vec::with_capacity(stated.min(wav.len() / 2));
    for sample in reader.samples::<i16>() {
        match sample {
            Ok(s) => decoded.push(s),
            // The decoder reads 16-bit samples only from 2-byte containers.
            Err(hound::Error::TooWide) => return Err(WavError::WideContainer),
            Err(_) => {
                return Err(WavError::Truncated {
                    stated: stated as u64,
                    read: decoded.len() as u64,
                    channels: spec.channels,
                });
            }
        }
    }
    // The decoder has refused a stated length that is not whole frames, and
    // every stated sample was read.
    let frames = decoded.len() / usize::from(spec.channels);
    let samples = if mono_to_two {
        let mut out = vec![0; frames * 2];
        expand_mono_to_stereo(&decoded, &mut out);
        out
    } else {
        decoded
    };
    Ok(WavFrames {
        samples,
        frames: frames as u64,
        file_channels: spec.channels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PCM: u16 = 1;
    const IEEE_FLOAT: u16 = 3;

    /// A WAV file: a 16-byte `fmt ` chunk of `format_tag`, then a `data`
    /// chunk whose header states `stated_len` bytes and which holds `data`.
    fn raw_wav(
        format_tag: u16,
        channels: u16,
        rate_hz: u32,
        bits: u16,
        stated_len: u32,
        data: &[u8],
    ) -> Vec<u8> {
        raw_wav_in(
            format_tag,
            channels,
            rate_hz,
            bits,
            bits / 8,
            stated_len,
            data,
        )
    }

    /// [`raw_wav`] with each sample stored in `container` bytes.
    fn raw_wav_in(
        format_tag: u16,
        channels: u16,
        rate_hz: u32,
        bits: u16,
        container: u16,
        stated_len: u32,
        data: &[u8],
    ) -> Vec<u8> {
        let block_align = channels * container;
        let mut w = Vec::new();
        w.extend_from_slice(b"RIFF");
        w.extend_from_slice(&(36 + stated_len).to_le_bytes());
        w.extend_from_slice(b"WAVEfmt ");
        w.extend_from_slice(&16u32.to_le_bytes());
        w.extend_from_slice(&format_tag.to_le_bytes());
        w.extend_from_slice(&channels.to_le_bytes());
        w.extend_from_slice(&rate_hz.to_le_bytes());
        w.extend_from_slice(&(rate_hz * u32::from(block_align)).to_le_bytes());
        w.extend_from_slice(&block_align.to_le_bytes());
        w.extend_from_slice(&bits.to_le_bytes());
        w.extend_from_slice(b"data");
        w.extend_from_slice(&stated_len.to_le_bytes());
        w.extend_from_slice(data);
        w
    }

    fn le(samples: &[i16]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    /// A 16-bit PCM file of `channels` at `rate_hz` holding `samples`.
    fn pcm16(channels: u16, rate_hz: u32, samples: &[i16]) -> Vec<u8> {
        let data = le(samples);
        raw_wav(PCM, channels, rate_hz, 16, data.len() as u32, &data)
    }

    #[test]
    fn a_file_of_the_streams_channels_is_taken_as_it_is() {
        let samples = [1, -1, 2, -2, 3, -3];
        let got = frames_for(&pcm16(2, 16_000, &samples), 16_000, 2).unwrap();
        assert_eq!(
            got,
            WavFrames {
                samples: samples.to_vec(),
                frames: 3,
                file_channels: 2,
            }
        );
    }

    #[test]
    fn a_one_channel_file_is_put_on_both_channels() {
        let got = frames_for(&pcm16(1, 16_000, &[100, -200, 300]), 16_000, 2).unwrap();
        assert_eq!(
            got,
            WavFrames {
                samples: vec![100, 100, -200, -200, 300, 300],
                frames: 3,
                file_channels: 1,
            }
        );
    }

    #[test]
    fn a_one_channel_file_for_a_one_channel_stream_is_taken_as_it_is() {
        let got = frames_for(&pcm16(1, 16_000, &[7, 8]), 16_000, 1).unwrap();
        assert_eq!(got.samples, vec![7, 8]);
        assert_eq!(got.frames, 2);
    }

    #[test]
    fn bytes_that_are_not_a_wav_file_are_refused() {
        let e = frames_for(b"this is not a WAV file at all", 16_000, 2).unwrap_err();
        assert!(matches!(e, WavError::NotWav { .. }), "{e:?}");
        assert!(e.to_string().starts_with("not a WAV file: "), "{e}");
    }

    #[test]
    fn samples_that_are_not_16_bit_integers_are_refused() {
        let cases = [
            (raw_wav(PCM, 2, 16_000, 8, 2, &[0, 0]), "8-bit integer"),
            (raw_wav(PCM, 1, 16_000, 24, 3, &[0, 0, 0]), "24-bit integer"),
            (raw_wav(PCM, 1, 16_000, 32, 4, &[0; 4]), "32-bit integer"),
            (
                raw_wav(IEEE_FLOAT, 1, 16_000, 32, 4, &[0; 4]),
                "32-bit float",
            ),
        ];
        for (wav, holds) in cases {
            let e = frames_for(&wav, 16_000, 2).unwrap_err();
            assert_eq!(
                e,
                WavError::NotPcm16 {
                    holds: holds.to_owned()
                }
            );
            assert_eq!(
                e.to_string(),
                format!("the file holds {holds} samples; 16-bit integer PCM is wanted")
            );
        }
    }

    #[test]
    fn sixteen_bit_samples_in_wider_containers_are_refused_as_such() {
        for container in [3u16, 4] {
            let data = vec![0u8; usize::from(container) * 2 * 3];
            let wav = raw_wav_in(PCM, 2, 16_000, 16, container, data.len() as u32, &data);
            let e = frames_for(&wav, 16_000, 2).unwrap_err();
            assert_eq!(e, WavError::WideContainer, "a {container}-byte container");
            assert_eq!(
                e.to_string(),
                "the file holds 16-bit integer samples each stored in more than 2 bytes; \
                 16-bit integer PCM in 2 bytes is wanted"
            );
        }
    }

    #[test]
    fn an_encoding_other_than_pcm_is_refused() {
        // Format tag 6 is A-law.
        let e = frames_for(&raw_wav(6, 1, 16_000, 8, 2, &[0, 0]), 16_000, 2).unwrap_err();
        assert_eq!(
            e.to_string(),
            "the file holds an encoding other than PCM samples; 16-bit integer PCM is wanted"
        );
    }

    #[test]
    fn a_file_at_another_rate_is_refused() {
        let e = frames_for(&pcm16(2, 48_000, &[0, 0]), 16_000, 2).unwrap_err();
        assert_eq!(
            e,
            WavError::Rate {
                file_hz: 48_000,
                wanted_hz: 16_000
            }
        );
        assert_eq!(
            e.to_string(),
            "the file is at 48000 Hz; the stream is at 16000 Hz"
        );
    }

    #[test]
    fn a_channel_count_that_is_neither_the_streams_nor_one_for_two_is_refused() {
        let e = frames_for(&pcm16(3, 16_000, &[0, 0, 0]), 16_000, 2).unwrap_err();
        assert_eq!(e, WavError::Channels { file: 3, wanted: 2 });
        assert_eq!(
            e.to_string(),
            "the file has 3 channels; a 2-channel stream takes a file of 2 or of 1"
        );

        let e = frames_for(&pcm16(2, 16_000, &[0, 0]), 16_000, 1).unwrap_err();
        assert_eq!(e, WavError::Channels { file: 2, wanted: 1 });
        assert_eq!(
            e.to_string(),
            "the file has 2 channels; a 1-channel stream takes a file of 1"
        );

        // One channel is put on two, and on no other count.
        let e = frames_for(&pcm16(1, 16_000, &[0]), 16_000, 4).unwrap_err();
        assert_eq!(e, WavError::Channels { file: 1, wanted: 4 });
    }

    #[test]
    fn a_file_of_no_frames_is_refused() {
        let e = frames_for(&pcm16(2, 16_000, &[]), 16_000, 2).unwrap_err();
        assert_eq!(e, WavError::NoFrames);
        assert_eq!(
            e.to_string(),
            "the file holds no frames; at least one is wanted"
        );
    }

    #[test]
    fn sample_data_stated_to_end_inside_a_frame_is_refused() {
        // Three samples of a two-channel file: a frame and a half.
        let data = le(&[1, 2, 3]);
        let wav = raw_wav(PCM, 2, 16_000, 16, data.len() as u32, &data);
        let e = frames_for(&wav, 16_000, 2).unwrap_err();
        assert_eq!(
            e,
            WavError::PartialFrame {
                detail: "invalid data chunk length".to_owned()
            }
        );
        assert_eq!(
            e.to_string(),
            "the file's sample data is not a whole number of frames (invalid data chunk length)"
        );

        // Three bytes: a sample and a half.
        let wav = raw_wav(PCM, 1, 16_000, 16, 3, &[1, 0, 2]);
        let e = frames_for(&wav, 16_000, 2).unwrap_err();
        assert_eq!(
            e,
            WavError::PartialFrame {
                detail: "data chunk length is not a multiple of sample size".to_owned()
            }
        );
    }

    #[test]
    fn sample_data_ending_short_of_the_header_is_refused() {
        // The header states two frames of two channels; the data holds three
        // samples and so ends inside the second frame.
        let wav = raw_wav(PCM, 2, 16_000, 16, 8, &le(&[1, 2, 3]));
        let e = frames_for(&wav, 16_000, 2).unwrap_err();
        assert_eq!(
            e,
            WavError::Truncated {
                stated: 4,
                read: 3,
                channels: 2
            }
        );
        assert_eq!(
            e.to_string(),
            "the file's header states 4 samples (2 frames of 2 channels), and its sample data \
             ends after 3"
        );

        // A whole frame short.
        let wav = raw_wav(PCM, 1, 16_000, 16, 6, &le(&[1, 2]));
        let e = frames_for(&wav, 16_000, 2).unwrap_err();
        assert_eq!(
            e,
            WavError::Truncated {
                stated: 3,
                read: 2,
                channels: 1
            }
        );
    }

    #[test]
    fn a_header_stating_more_than_the_bytes_hold_allocates_for_the_bytes() {
        // A header stating 2 GiB of samples over a few bytes of data.
        let wav = raw_wav(PCM, 1, 16_000, 16, 0x7fff_fffe, &le(&[1, 2]));
        let e = frames_for(&wav, 16_000, 2).unwrap_err();
        assert!(matches!(e, WavError::Truncated { read: 2, .. }), "{e:?}");
    }

    /// A file `hound` did not write: the recording the board's bench plays.
    #[test]
    fn a_recorded_one_channel_file_decodes_for_a_two_channel_stream() {
        let path = std::env::var("WAKE_PHRASE_WAV").expect("the test's data path is set");
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("read {path}: {e}"));
        let header = WavReader::new(bytes.as_slice()).unwrap();
        assert_eq!(header.spec().channels, 1);
        let stated_frames = u64::from(header.duration());
        assert!(stated_frames > 0);

        let got = frames_for(&bytes, 16_000, 2).unwrap();
        assert_eq!(got.file_channels, 1);
        assert_eq!(got.frames, stated_frames);
        assert_eq!(got.samples.len() as u64, 2 * stated_frames);
        assert!(
            got.samples.as_chunks::<2>().0.iter().all(|[l, r]| l == r),
            "every frame carries one sample on both channels"
        );
    }
}
