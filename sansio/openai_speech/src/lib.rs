//! The request and the reply of an OpenAI-compatible `/v1/audio/speech`, as
//! speaches serves it, as bytes.
//!
//! - [`Form`] holds what every request of one synthesiser carries: the
//!   model, the voice and the rate asked for. [`Form::request`] builds one
//!   request's JSON body round a [`Text`].
//! - [`Form::reply`] reads a WAV reply into a one-channel [`Speech`] at the
//!   form's rate, or into a [`Failure`] of kind [`FailureKind::Unreadable`].
//!
//! Nothing here moves a byte: the caller sends the request and reads the
//! reply, under [`MAX_BODY_BYTES`]. Nothing is resampled or mixed down: a
//! reply at another rate, of more than one channel or of samples other than
//! 16-bit integer PCM has not answered the request.
//!
//! # Clocks
//!
//! The request's `sample_rate` and the check of the reply's rate field are
//! the form's nominal rate, and nothing else of a clock enters or leaves.
//! The frames read are on no clock.

use std::fmt;

use serde::Serialize;
use synthesis::{Failure, FailureKind, Speech, Text};

/// The endpoint's path, joined to a service's base URL.
pub const PATH: &str = "v1/audio/speech";

/// The largest reply a reader should take, in bytes. The caller enforces it
/// while reading. At 16 kHz, one channel, it is about 8.7 minutes.
pub const MAX_BODY_BYTES: u64 = 16 * 1024 * 1024;

/// The lowest rate a request may ask for, in frames per second.
pub const MIN_RATE_HZ: u32 = 8_000;

/// The highest rate a request may ask for, in frames per second.
pub const MAX_RATE_HZ: u32 = 48_000;

/// Why [`Form::new`] refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormError {
    /// The model is the empty string.
    EmptyModel,
    /// The voice is the empty string.
    EmptyVoice,
    /// The rate is outside [`MIN_RATE_HZ`] to [`MAX_RATE_HZ`].
    Rate { rate_hz: u32 },
}

impl fmt::Display for FormError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FormError::EmptyModel => write!(f, "the model is empty"),
            FormError::EmptyVoice => write!(f, "the voice is empty"),
            FormError::Rate { rate_hz } => write!(
                f,
                "a speech rate of {rate_hz} Hz is outside {MIN_RATE_HZ} to {MAX_RATE_HZ} Hz"
            ),
        }
    }
}

impl std::error::Error for FormError {}

/// What every request of one synthesiser carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Form {
    model: String,
    voice: String,
    rate_hz: u32,
}

/// One request: its content type and its body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// `application/json`.
    pub content_type: &'static str,
    /// The body.
    pub body: Vec<u8>,
}

/// The request's JSON object, its fields in this order.
#[derive(Serialize)]
struct Body<'a> {
    model: &'a str,
    voice: &'a str,
    input: &'a str,
    response_format: &'a str,
    sample_rate: u32,
}

impl Form {
    /// The form for `model` and `voice`, as the service names them, asking
    /// for frames at `rate_hz`, a nominal rate. Refuses an empty model, an
    /// empty voice, and a rate outside [`MIN_RATE_HZ`] to [`MAX_RATE_HZ`].
    pub fn new(model: &str, voice: &str, rate_hz: u32) -> Result<Form, FormError> {
        if model.is_empty() {
            return Err(FormError::EmptyModel);
        }
        if voice.is_empty() {
            return Err(FormError::EmptyVoice);
        }
        if !(MIN_RATE_HZ..=MAX_RATE_HZ).contains(&rate_hz) {
            return Err(FormError::Rate { rate_hz });
        }
        Ok(Form {
            model: model.to_owned(),
            voice: voice.to_owned(),
            rate_hz,
        })
    }

    /// The nominal rate asked for, in frames per second.
    pub fn rate_hz(&self) -> u32 {
        self.rate_hz
    }

    /// The request for `text`: `application/json`, the object `{"model",
    /// "voice", "input", "response_format": "wav", "sample_rate"}` in that
    /// order, `input` the text as given.
    pub fn request(&self, text: Text<'_>) -> Request {
        let body = Body {
            model: &self.model,
            voice: &self.voice,
            input: text.as_str(),
            response_format: "wav",
            sample_rate: self.rate_hz,
        };
        Request {
            content_type: "application/json",
            body: serde_json::to_vec(&body).expect("an object of strings and a number serialises"),
        }
    }

    /// The speech a reply's body holds: a WAV of one channel of 16-bit
    /// integer PCM at the form's rate, with at least one frame, as a
    /// one-channel [`Speech`] at that rate. Anything else is
    /// [`FailureKind::Unreadable`], its detail saying what the reply held and
    /// what was wanted: bytes that are not a WAV file (an empty body among
    /// them), samples of another format, another rate, more than one
    /// channel, no frames, and sample data short of what the header states.
    pub fn reply(&self, body: &[u8]) -> Result<Speech, Failure> {
        let unreadable = |detail: String| Failure {
            kind: FailureKind::Unreadable,
            detail,
        };
        let frames =
            wav_frames::frames_for(body, self.rate_hz, 1).map_err(|e| unreadable(e.to_string()))?;
        Speech::new(frames.samples, self.rate_hz, 1)
            .ok_or_else(|| unreadable("the reply holds no frames".into()))
    }
}

#[cfg(test)]
mod tests;
