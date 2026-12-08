//! A [`Transcriber`] that asks a speech-to-text service over plain HTTP: an
//! OpenAI-compatible `/v1/audio/transcriptions`, as speaches serves it.
//!
//! [`HttpTranscriber`] mints each request's multipart boundary and holds the
//! request's form and the endpoint. What is sent and how the reply is read
//! are `openai_transcription`'s; the connection, the two budgets, the cap on
//! the reply and the mapping of transport errors onto the seam's
//! [`FailureKind`]s are `http_post`'s.
//!
//! - [`HttpTranscriber::new`] checks everything a request needs once, and
//!   opens nothing: a socket is opened when [`Transcriber::transcribe`] is
//!   called, to the address it was given, and kept for the next call when the
//!   service allows.
//! - A call blocks its caller until the reply has been read or a budget has
//!   run out.
//! - Plain HTTP only: an `https` URL is refused at [`HttpTranscriber::new`].
//!   No proxy is used, whatever the environment says.
//! - A status outside 2xx is [`FailureKind::Refused`] with the status and the
//!   service's own text; a reply that cannot be read, or that is larger than
//!   [`MAX_BODY_BYTES`], is [`FailureKind::Unreadable`]; a connection that
//!   cannot be made or is lost is [`FailureKind::Unreachable`]; a budget run
//!   out is [`FailureKind::TimedOut`].
//!
//! # Clocks
//!
//! The library is handed no frame index and reads no frame clock: an
//! [`Audio`]'s clock is its caller's, and only its nominal rate is sent, as
//! the WAV's rate. The two [`Budgets`] are `http_post`'s, durations on the
//! host's monotonic clock: `connect` bounds the making of a connection, and
//! `total` runs from the start of a call to the last byte of the reply.

use std::fmt;

pub use http_post::Budgets;
use http_post::{Endpoint, EndpointError};
use openai_transcription::{Form, FormError, MAX_BODY_BYTES, PATH, PhraseAs, reply};
use transcript::{Audio, Failure, FailureKind, Phrase, Transcriber, Transcript};

/// What an [`HttpTranscriber`] is built from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Params {
    /// The service's base URL, `http` only; trailing slashes are dropped
    /// before the endpoint's path is joined to it.
    pub url: String,
    /// The model, as the service names it.
    pub model: String,
    /// The language spoken, as the service names it, sent with every request
    /// when given.
    pub language: Option<String>,
    /// The parts a request's phrase is written to.
    pub phrase_as: PhraseAs,
    /// How long a call may take.
    pub budgets: Budgets,
}

/// Why an [`HttpTranscriber`] could not be built. Each is a fault in its
/// caller's configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BuildError {
    /// The URL or the budgets were refused.
    Endpoint(EndpointError),
    /// The model or the language was refused.
    Form(FormError),
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BuildError::Endpoint(e) => write!(f, "{e}"),
            BuildError::Form(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for BuildError {}

/// A [`Transcriber`] over plain HTTP.
#[derive(Debug)]
pub struct HttpTranscriber {
    endpoint: Endpoint,
    form: Form,
}

impl HttpTranscriber {
    /// A transcriber for `params`. Refuses what [`Endpoint::new`] refuses of
    /// the URL and the budgets, and what [`Form::new`] refuses. Opens
    /// nothing.
    pub fn new(params: Params) -> Result<Self, BuildError> {
        let Params {
            url,
            model,
            language,
            phrase_as,
            budgets,
        } = params;
        let endpoint = Endpoint::new(&url, PATH, budgets).map_err(BuildError::Endpoint)?;
        let form = Form::new(&model, language, phrase_as).map_err(BuildError::Form)?;
        Ok(HttpTranscriber { endpoint, form })
    }
}

impl Transcriber for HttpTranscriber {
    /// Posts `audio`, with `phrase` written to the parts the form's
    /// [`PhraseAs`] names, and reads the reply, within the budgets.
    fn transcribe(
        &mut self,
        audio: Audio<'_>,
        phrase: Option<Phrase<'_>>,
    ) -> Result<Transcript, Failure> {
        let mut boundary = [0u8; 16];
        getrandom::fill(&mut boundary).map_err(|e| Failure {
            kind: FailureKind::Unreachable,
            detail: format!("no request made: the random source failed: {e}"),
        })?;
        let request = self
            .form
            .request(audio, phrase, u128::from_ne_bytes(boundary));
        let bytes = self
            .endpoint
            .post(&request.content_type, &request.body, MAX_BODY_BYTES)?;
        reply(&bytes)
    }
}

#[cfg(test)]
mod tests;
