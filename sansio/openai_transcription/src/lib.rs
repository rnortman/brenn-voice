//! The request and the reply of an OpenAI-compatible
//! `/v1/audio/transcriptions`, as speaches serves it, as bytes.
//!
//! - [`Form`] holds what every request of one transcriber carries: the model
//!   and the [`Hints`]. [`Form::request`] builds one request's
//!   `multipart/form-data` body round an [`Audio`].
//! - [`reply`] reads a `verbose_json` reply into a [`Transcript`], or into a
//!   [`Failure`] of kind [`FailureKind::Unreadable`].
//!
//! Nothing here moves a byte: the caller sends the request and reads the
//! reply, under [`MAX_BODY_BYTES`].
//!
//! # The confidence
//!
//! A `verbose_json` reply carries a `segments` array, read leniently: absent,
//! `null` or not an array is no segment, and an element that is not an
//! object of the expected types is dropped. A segment contributes only if
//! its `avg_logprob`, `no_speech_prob` and `compression_ratio` are all
//! present and finite; its `start` and `end` default to zero. Over the
//! contributing segments, `avg_logprob` is the mean weighted by each
//! segment's duration, `max(end - start, 0)`, or the unweighted mean when
//! those sum to zero; `no_speech_prob` and `compression_ratio` are the
//! largest of any segment. No contributing segment, or a summary that is
//! not finite, is no confidence; the text stands either way.
//!
//! # Clocks
//!
//! The WAV's rate field is [`Audio::rate_hz`], and nothing else of a clock
//! enters or leaves. A segment's `start` and `end` are seconds from the
//! audio's first frame by the source's own count; they weight the summary
//! and are not carried.

use std::fmt;
use std::io::Cursor;

use serde::Deserialize;
use transcript::{Audio, Confidence, Failure, FailureKind, Transcript};

/// The endpoint's path, joined to a service's base URL.
pub const PATH: &str = "v1/audio/transcriptions";

/// The largest reply a reader should take, in bytes. The caller enforces it
/// while reading.
pub const MAX_BODY_BYTES: u64 = 256 * 1024;

/// The largest transcript text [`reply`] takes, in bytes.
pub const MAX_TRANSCRIPT_BYTES: usize = 64 * 1024;

/// The largest `prompt` or `hotwords` hint, in bytes.
pub const MAX_HINT_BYTES: usize = 1024;

/// The optional text fields of a request, each sent only when given and as
/// given, with every request of one transcriber.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hints {
    /// The language spoken, as the service names it.
    pub language: Option<String>,
    /// Text the decoder reads as what preceded the audio. It goes with every
    /// request, whatever the utterance holds, and a decoder may echo it as
    /// the transcript of a clip with little speech in it.
    pub prompt: Option<String>,
    /// Words the decoder is biased towards. The part is not OpenAI's:
    /// speaches takes it and, for a Whisper model, hands it to
    /// faster-whisper. A service or a model that does not know the part
    /// ignores it or refuses the request, as that service decides.
    pub hotwords: Option<String>,
}

/// Why [`Hints::check`] refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HintError {
    /// The hint named is given and holds nothing but white space.
    Empty(&'static str),
    /// The hint named is `len` bytes, more than [`MAX_HINT_BYTES`].
    TooLong { name: &'static str, len: usize },
}

impl fmt::Display for HintError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HintError::Empty(name) => {
                write!(
                    f,
                    "the {name} hint is given and holds nothing but white space"
                )
            }
            HintError::TooLong { name, len } => write!(
                f,
                "the {name} hint is {len} bytes, more than {MAX_HINT_BYTES}"
            ),
        }
    }
}

impl std::error::Error for HintError {}

impl Hints {
    /// Refuses, in the order `language`, `prompt`, `hotwords`, a hint given
    /// that trims to nothing, and a `prompt` or `hotwords` of more than
    /// [`MAX_HINT_BYTES`]. Emptiness is checked before length.
    pub fn check(&self) -> Result<(), HintError> {
        for (name, value, bounded) in [
            ("language", &self.language, false),
            ("prompt", &self.prompt, true),
            ("hotwords", &self.hotwords, true),
        ] {
            let Some(value) = value else { continue };
            if value.trim().is_empty() {
                return Err(HintError::Empty(name));
            }
            if bounded && value.len() > MAX_HINT_BYTES {
                return Err(HintError::TooLong {
                    name,
                    len: value.len(),
                });
            }
        }
        Ok(())
    }
}

/// Why [`Form::new`] refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormError {
    /// The model is the empty string.
    EmptyModel,
    /// [`Hints::check`] refused the hints.
    Hint(HintError),
}

impl From<HintError> for FormError {
    fn from(error: HintError) -> FormError {
        FormError::Hint(error)
    }
}

impl fmt::Display for FormError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FormError::EmptyModel => write!(f, "the model is empty"),
            FormError::Hint(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for FormError {}

/// What every request of one transcriber carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Form {
    model: String,
    hints: Hints,
}

/// One request: its content type and its body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// `multipart/form-data` with the body's boundary.
    pub content_type: String,
    /// The body.
    pub body: Vec<u8>,
}

impl Form {
    /// The form for `model`, as the service names it, with `hints`. Refuses
    /// an empty model, and hints [`Hints::check`] refuses.
    pub fn new(model: &str, hints: Hints) -> Result<Form, FormError> {
        if model.is_empty() {
            return Err(FormError::EmptyModel);
        }
        hints.check()?;
        Ok(Form {
            model: model.to_owned(),
            hints,
        })
    }

    /// The request for `audio`. The body is `multipart/form-data` with the
    /// boundary `brenn-voice-` followed by `boundary` as 32 hex digits, and
    /// these parts in this order: `file` (`segment.wav`, `audio/wav`, the
    /// audio as a mono 16-bit WAV at its rate), `model`, `response_format`
    /// (`verbose_json`), `temperature` (`0`), then `language`, `prompt` and
    /// `hotwords`, each only when given.
    ///
    /// The boundary is the caller's, minted from a random source; the body
    /// is not searched for it.
    ///
    /// # Panics
    ///
    /// On audio of more than `u32::MAX` bytes as a WAV, which no WAV can
    /// hold.
    pub fn request(&self, audio: Audio<'_>, boundary: u128) -> Request {
        let boundary = format!("brenn-voice-{boundary:032x}");
        let wav = wav(audio);
        let mut body = Vec::with_capacity(wav.len() + 1024);
        let open = |body: &mut Vec<u8>, name: &str| {
            body.extend_from_slice(b"--");
            body.extend_from_slice(boundary.as_bytes());
            body.extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"");
            body.extend_from_slice(name.as_bytes());
            body.extend_from_slice(b"\"");
        };
        open(&mut body, "file");
        body.extend_from_slice(b"; filename=\"segment.wav\"\r\nContent-Type: audio/wav\r\n\r\n");
        body.extend_from_slice(&wav);
        body.extend_from_slice(b"\r\n");
        let fields = [
            ("model", Some(self.model.as_str())),
            ("response_format", Some("verbose_json")),
            ("temperature", Some("0")),
            ("language", self.hints.language.as_deref()),
            ("prompt", self.hints.prompt.as_deref()),
            ("hotwords", self.hints.hotwords.as_deref()),
        ];
        for (name, value) in fields {
            let Some(value) = value else { continue };
            open(&mut body, name);
            body.extend_from_slice(b"\r\n\r\n");
            body.extend_from_slice(value.as_bytes());
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(b"--");
        body.extend_from_slice(boundary.as_bytes());
        body.extend_from_slice(b"--\r\n");
        Request {
            content_type: format!("multipart/form-data; boundary={boundary}"),
            body,
        }
    }
}

/// `audio` as a mono 16-bit WAV with a 44-byte header.
fn wav(audio: Audio<'_>) -> Vec<u8> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: audio.rate_hz(),
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut cursor = Cursor::new(Vec::with_capacity(44 + audio.frames().len() * 2));
    let mut writer =
        hound::WavWriter::new(&mut cursor, spec).expect("a WAV header writes to memory");
    for &frame in audio.frames() {
        writer
            .write_sample(frame)
            .expect("a WAV holds no more than u32::MAX bytes of frames");
    }
    writer
        .finalize()
        .expect("a WAV holds no more than u32::MAX bytes of frames");
    cursor.into_inner()
}

/// The reply's fields that are read.
#[derive(Deserialize)]
struct Reply {
    text: String,
    #[serde(default, deserialize_with = "lenient_segments")]
    segments: Vec<Segment>,
}

/// `segments` as an array of the elements that read as [`Segment`]s: any
/// other value is no segment, and an element that does not read is dropped.
fn lenient_segments<'de, D>(deserializer: D) -> Result<Vec<Segment>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = serde_json::Value::deserialize(deserializer)?;
    let serde_json::Value::Array(elements) = raw else {
        return Ok(Vec::new());
    };
    Ok(elements
        .into_iter()
        .filter_map(|v| serde_json::from_value(v).ok())
        .collect())
}

/// One segment's fields that are read. `start` and `end` are seconds.
#[derive(Deserialize)]
struct Segment {
    #[serde(default)]
    start: f64,
    #[serde(default)]
    end: f64,
    #[serde(default)]
    avg_logprob: Option<f32>,
    #[serde(default)]
    no_speech_prob: Option<f32>,
    #[serde(default)]
    compression_ratio: Option<f32>,
}

/// The transcript a reply's body holds. [`FailureKind::Unreadable`] for
/// bytes that are not the JSON object `{"text": <string>, …}` and for a text
/// of more than [`MAX_TRANSCRIPT_BYTES`]. The confidence is the summary the
/// crate documentation states.
pub fn reply(body: &[u8]) -> Result<Transcript, Failure> {
    let parsed: Reply = serde_json::from_slice(body).map_err(|e| Failure {
        kind: FailureKind::Unreadable,
        detail: e.to_string(),
    })?;
    if parsed.text.len() > MAX_TRANSCRIPT_BYTES {
        return Err(Failure {
            kind: FailureKind::Unreadable,
            detail: format!(
                "transcript {} bytes exceeds {MAX_TRANSCRIPT_BYTES}-byte cap",
                parsed.text.len()
            ),
        });
    }
    let confidence = summarize(&parsed.segments);
    Ok(Transcript {
        text: parsed.text,
        confidence,
    })
}

/// The confidence over the segments that carry all three figures, finite.
fn summarize(segments: &[Segment]) -> Option<Confidence> {
    struct Usable {
        duration: f64,
        avg_logprob: f32,
        no_speech_prob: f32,
        compression_ratio: f32,
    }
    let usable: Vec<Usable> = segments
        .iter()
        .filter_map(|s| {
            let usable = Usable {
                duration: (s.end - s.start).max(0.0),
                avg_logprob: s.avg_logprob?,
                no_speech_prob: s.no_speech_prob?,
                compression_ratio: s.compression_ratio?,
            };
            let finite = usable.avg_logprob.is_finite()
                && usable.no_speech_prob.is_finite()
                && usable.compression_ratio.is_finite();
            finite.then_some(usable)
        })
        .collect();
    let (first, rest) = usable.split_first()?;
    let total: f64 = usable.iter().map(|s| s.duration).sum();
    let avg_logprob = if total > 0.0 {
        let weighted: f64 = usable
            .iter()
            .map(|s| f64::from(s.avg_logprob) * s.duration)
            .sum();
        (weighted / total) as f32
    } else {
        let sum: f64 = usable.iter().map(|s| f64::from(s.avg_logprob)).sum();
        (sum / usable.len() as f64) as f32
    };
    let no_speech_prob = rest
        .iter()
        .fold(first.no_speech_prob, |m, s| m.max(s.no_speech_prob));
    let compression_ratio = rest
        .iter()
        .fold(first.compression_ratio, |m, s| m.max(s.compression_ratio));
    let segments = u32::try_from(usable.len()).unwrap_or(u32::MAX);
    Confidence::new(avg_logprob, no_speech_prob, compression_ratio, segments)
}

#[cfg(test)]
mod tests;
