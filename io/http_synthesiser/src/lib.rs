//! A [`Synthesiser`] that asks a text-to-speech service over plain HTTP: an
//! OpenAI-compatible `/v1/audio/speech`, as speaches serves it.
//!
//! What is sent and how the reply is read are `openai_speech`'s; the
//! connection, the two budgets, the cap on the reply and the mapping of
//! transport errors onto the seam's [`FailureKind`]s are `http_post`'s. This
//! library adds no failure of its own.
//!
//! - [`HttpSynthesiser::new`] checks everything a request needs once, and
//!   opens nothing: a socket is opened when [`Synthesiser::synthesise`] is
//!   called, to the address it was given, and kept for the next call when the
//!   service allows.
//! - A call blocks its caller until the reply has been read or a budget has
//!   run out.
//! - Plain HTTP only: an `https` URL is refused at [`HttpSynthesiser::new`].
//!   No proxy is used, whatever the environment says.
//! - A status outside 2xx is [`FailureKind::Refused`] with the status and the
//!   service's own text; a reply that is not one channel of 16-bit frames at
//!   the rate asked for, or that is larger than [`MAX_BODY_BYTES`], is
//!   [`FailureKind::Unreadable`]; a connection that cannot be made or is lost
//!   is [`FailureKind::Unreachable`]; a budget run out is
//!   [`FailureKind::TimedOut`].
//!
//! # Clocks
//!
//! The library is handed no frame index and reads no frame clock. The rate
//! in [`Params`] is the nominal rate asked of the service and stated by every
//! [`Speech`] returned. The two [`Budgets`] are `http_post`'s, durations on
//! the host's monotonic clock: `connect` bounds the making of a connection,
//! and `total` runs from the start of a call to the last byte of the reply.
//!
//! [`FailureKind`]: synthesis::FailureKind
//! [`FailureKind::Refused`]: synthesis::FailureKind::Refused
//! [`FailureKind::Unreadable`]: synthesis::FailureKind::Unreadable
//! [`FailureKind::Unreachable`]: synthesis::FailureKind::Unreachable
//! [`FailureKind::TimedOut`]: synthesis::FailureKind::TimedOut

use std::fmt;

pub use http_post::Budgets;
use http_post::{Endpoint, EndpointError};
use openai_speech::{Form, FormError, MAX_BODY_BYTES, PATH};
use synthesis::{Failure, Speech, Synthesiser, Text};

/// What an [`HttpSynthesiser`] is built from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Params {
    /// The service's base URL, `http` only; trailing slashes are dropped
    /// before the endpoint's path is joined to it.
    pub url: String,
    /// The model, as the service names it.
    pub model: String,
    /// The voice, as the service names it.
    pub voice: String,
    /// The nominal rate asked for, in frames per second.
    pub rate_hz: u32,
    /// How long a call may take.
    pub budgets: Budgets,
}

/// Why an [`HttpSynthesiser`] could not be built. Each is a fault in its
/// caller's configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BuildError {
    /// The URL or the budgets were refused.
    Endpoint(EndpointError),
    /// The model, the voice or the rate was refused.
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

/// A [`Synthesiser`] over plain HTTP.
#[derive(Debug)]
pub struct HttpSynthesiser {
    endpoint: Endpoint,
    form: Form,
}

impl HttpSynthesiser {
    /// A synthesiser for `params`. Refuses what [`Endpoint::new`] refuses of
    /// the URL and the budgets, and what [`Form::new`] refuses of the model,
    /// the voice and the rate. Opens nothing.
    pub fn new(params: Params) -> Result<Self, BuildError> {
        let Params {
            url,
            model,
            voice,
            rate_hz,
            budgets,
        } = params;
        let endpoint = Endpoint::new(&url, PATH, budgets).map_err(BuildError::Endpoint)?;
        let form = Form::new(&model, &voice, rate_hz).map_err(BuildError::Form)?;
        Ok(HttpSynthesiser { endpoint, form })
    }
}

impl Synthesiser for HttpSynthesiser {
    /// Posts `text` and reads the reply, within the budgets.
    fn synthesise(&mut self, text: Text<'_>) -> Result<Speech, Failure> {
        let request = self.form.request(text);
        let bytes = self
            .endpoint
            .post(request.content_type, &request.body, MAX_BODY_BYTES)?;
        self.form.reply(&bytes)
    }
}

#[cfg(test)]
mod tests;
