//! The notices as the synthesiser's thread says them: [`Notices::load`]
//! reads a failed wake's clip once, for the playback stream, so that a clip
//! stated and a clip loaded are one value.

use std::sync::Arc;

use reply_playback::Shape;

use crate::settings::{Notices, Untranscribed};

/// What is said for each notice the turn ledger asks for, loaded for one
/// playback stream, and that stream's shape; `None` says nothing for it.
/// Made only by [`Notices::load`], so a clip's frames are for the stream
/// held beside it.
///
/// **Clocks.** `stream`'s rate is the playback device's nominal rate, on no
/// clock this side numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedNotices {
    pub(crate) unsent: Option<String>,
    pub(crate) unanswered: Option<String>,
    pub(crate) unfinished: Option<String>,
    pub(crate) untranscribed: Option<LoadedUntranscribed>,
    pub(crate) stream: Shape,
}

/// What is said for a wake whose transcription failed, loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadedUntranscribed {
    /// A text, said through the synthesiser.
    Text(String),
    /// A file's frames, played as they are at the gain asked.
    Clip(NoticeClip),
}

/// A WAV file's frames for the playback stream it was loaded for; made only
/// by [`Notices::load`], so its frames are whole, not empty, and of the
/// stream's shape.
///
/// **Clocks.** The frames are consecutive frames at the stream's nominal
/// rate, on no clock until a device plays them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeClip {
    /// The path as stated.
    pub(crate) path: String,
    /// The channel count of the file.
    pub(crate) file_channels: u16,
    /// Interleaved frames of the stream's channel count, at its rate.
    pub(crate) samples: Arc<[i16]>,
}

impl Notices {
    /// The notices for a playback stream of shape `stream`: the texts as
    /// stated, and a failed wake's clip read from its file and made frames
    /// for the stream by [`wav_frames::frames_for`], 16-bit PCM at the
    /// stream's rate, of its channel count or one channel. `Err` names the
    /// path and says why the file cannot be read or is not frames for the
    /// stream. Nothing is resampled.
    ///
    /// **Clocks.** `stream.rate_hz` is the playback device's nominal rate;
    /// the file's rate is compared with it, never converted.
    pub fn load(&self, stream: Shape) -> Result<LoadedNotices, String> {
        let Notices {
            unsent,
            unanswered,
            unfinished,
            untranscribed,
        } = self;
        let untranscribed = match untranscribed {
            None => None,
            Some(Untranscribed::Text(text)) => Some(LoadedUntranscribed::Text(text.clone())),
            Some(Untranscribed::Clip(path)) => {
                let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
                let wav = wav_frames::frames_for(&bytes, stream.rate_hz, stream.channels)
                    .map_err(|e| format!("{path}: {e}"))?;
                Some(LoadedUntranscribed::Clip(NoticeClip {
                    path: path.clone(),
                    file_channels: wav.file_channels,
                    samples: Arc::from(wav.samples),
                }))
            }
        };
        Ok(LoadedNotices {
            unsent: unsent.clone(),
            unanswered: unanswered.clone(),
            unfinished: unfinished.clone(),
            untranscribed,
            stream,
        })
    }
}

#[cfg(test)]
mod tests {
    use wav_frames::WavError;

    use super::*;

    const STEREO: Shape = Shape {
        rate_hz: 16_000,
        channels: 2,
    };

    /// A WAV file of 16-bit PCM at `rate_hz` with `channels` channels and
    /// `samples` interleaved.
    fn wav(rate_hz: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
        let spec = hound::WavSpec {
            channels,
            sample_rate: rate_hz,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut bytes = std::io::Cursor::new(Vec::new());
        let mut w = hound::WavWriter::new(&mut bytes, spec).unwrap();
        for &s in samples {
            w.write_sample(s).unwrap();
        }
        w.finalize().unwrap();
        bytes.into_inner()
    }

    /// The notices stating `path` as a failed wake's clip.
    fn clip_at(path: &str) -> Notices {
        Notices {
            untranscribed: Some(Untranscribed::Clip(path.to_owned())),
            ..Notices::default()
        }
    }

    /// A file of `bytes` in a directory of its own, removed when dropped,
    /// and its path.
    fn file(bytes: &[u8]) -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notice.wav");
        std::fs::write(&path, bytes).unwrap();
        let named = path.to_str().unwrap().to_owned();
        (dir, named)
    }

    #[test]
    fn texts_are_taken_as_stated_and_nothing_is_read() {
        let notices = Notices {
            unsent: Some("Not sent.".to_owned()),
            unanswered: None,
            unfinished: Some("Cut short.".to_owned()),
            untranscribed: Some(Untranscribed::Text("Again?".to_owned())),
        };
        assert_eq!(
            notices.load(STEREO).unwrap(),
            LoadedNotices {
                unsent: Some("Not sent.".to_owned()),
                unanswered: None,
                unfinished: Some("Cut short.".to_owned()),
                untranscribed: Some(LoadedUntranscribed::Text("Again?".to_owned())),
                stream: STEREO,
            }
        );
        assert_eq!(
            Notices::default().load(STEREO).unwrap(),
            LoadedNotices {
                unsent: None,
                unanswered: None,
                unfinished: None,
                untranscribed: None,
                stream: STEREO,
            }
        );
    }

    #[test]
    fn a_one_channel_clip_is_put_on_both_channels_of_a_two_channel_stream() {
        let (_dir, path) = file(&wav(16_000, 1, &[1, -2, 3]));
        let loaded = clip_at(&path).load(STEREO).unwrap();
        assert_eq!(
            loaded.untranscribed,
            Some(LoadedUntranscribed::Clip(NoticeClip {
                path: path.clone(),
                file_channels: 1,
                samples: Arc::from(vec![1, 1, -2, -2, 3, 3]),
            }))
        );
    }

    #[test]
    fn a_clip_that_cannot_be_read_or_is_not_frames_for_the_stream_names_its_path() {
        let missing = "/nonexistent/turn_front_end/notice.wav";
        let why = clip_at(missing).load(STEREO).unwrap_err();
        assert!(why.starts_with(&format!("{missing}: ")), "{why}");
        let rate = WavError::Rate {
            file_hz: 48_000,
            wanted_hz: 16_000,
        }
        .to_string();
        let channels = WavError::Channels { file: 3, wanted: 2 }.to_string();
        let empty = WavError::NoFrames.to_string();
        for (bytes, reason) in [
            (wav(48_000, 1, &[1, 2]), rate.as_str()),
            (b"not a wav file".to_vec(), "not a WAV file: "),
            (wav(16_000, 3, &[1, 2, 3]), channels.as_str()),
            (wav(16_000, 1, &[]), empty.as_str()),
        ] {
            let (_dir, path) = file(&bytes);
            let why = clip_at(&path).load(STEREO).unwrap_err();
            assert!(why.starts_with(&format!("{path}: {reason}")), "{why}");
        }
    }
}
