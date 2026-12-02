//! A [`Transcriber`] that asks a speech-to-text service over plain HTTP: an
//! OpenAI-compatible `/v1/audio/transcriptions`, as speaches serves it.
//!
//! [`HttpTranscriber`] owns the connection, the two budgets and the mapping of
//! transport errors onto the seam's [`FailureKind`]s. What is sent and how the
//! reply is read are `openai_transcription`'s: this library moves its bytes.
//!
//! - [`HttpTranscriber::new`] checks everything a request needs once, and
//!   opens nothing: a socket is opened when [`Transcriber::transcribe`] is
//!   called, to the address it was given, and kept for the next call when the
//!   service allows.
//! - A call blocks its caller until the reply has been read or a budget has
//!   run out.
//! - Plain HTTP only: no TLS stack is linked, so an `https` URL is refused at
//!   [`HttpTranscriber::new`]. No proxy is used, whatever the environment
//!   says.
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
//! the WAV's rate. The two [`Budgets`] are durations on the host's monotonic
//! clock, as `ureq` reads it: `connect` bounds the making of a connection, and
//! `total` runs from the start of a call to the last byte of the reply.

use std::fmt;
use std::time::Duration;

use openai_transcription::{Form, FormError, Hints, MAX_BODY_BYTES, PATH, refusal, reply};
use transcript::{Audio, Failure, FailureKind, Transcriber, Transcript};
use ureq::Agent;
use ureq::http::Uri;

/// What an [`HttpTranscriber`] is built from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Params {
    /// The service's base URL, `http` only; trailing slashes are dropped
    /// before the endpoint's path is joined to it.
    pub url: String,
    /// The model, as the service names it.
    pub model: String,
    /// The request's optional fields.
    pub hints: Hints,
    /// How long a call may take.
    pub budgets: Budgets,
}

/// How long a call may take, on the host's monotonic clock. Both above zero,
/// and `total` at least `connect`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budgets {
    /// The longest the making of a connection may take.
    pub connect: Duration,
    /// The longest a call may take, from its start to the last byte of the
    /// reply.
    pub total: Duration,
}

impl Budgets {
    /// 2 s to connect, 15 s in all.
    pub const PORTED: Budgets = Budgets {
        connect: Duration::from_secs(2),
        total: Duration::from_secs(15),
    };
}

/// Why an [`HttpTranscriber`] could not be built. Each is a fault in its
/// caller's configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BuildError {
    /// The URL has a query or a fragment, or the endpoint URL does not
    /// parse, or names no host.
    Url { url: String, reason: String },
    /// The URL's scheme is not `http`.
    Scheme { url: String, scheme: String },
    /// A budget of zero.
    ZeroBudget,
    /// A `total` below `connect`.
    TotalBelowConnect { connect: Duration, total: Duration },
    /// The model or a hint was refused.
    Form(FormError),
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BuildError::Url { url, reason } => write!(f, "invalid URL {url:?}: {reason}"),
            BuildError::Scheme { url, scheme } if scheme.eq_ignore_ascii_case("https") => write!(
                f,
                "URL {url:?}: https needs a TLS stack, which this transcriber does not link; \
                 give an http URL"
            ),
            BuildError::Scheme { url, scheme } => {
                write!(f, "URL {url:?}: scheme {scheme:?} is not http")
            }
            BuildError::ZeroBudget => write!(f, "a transcription budget of zero"),
            BuildError::TotalBelowConnect { connect, total } => write!(
                f,
                "a transcription budget of {total:?} in all is below its {connect:?} to connect"
            ),
            BuildError::Form(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for BuildError {}

/// A [`Transcriber`] over plain HTTP. Holds one agent, kept for connection
/// reuse, the endpoint and the request's form.
#[derive(Debug)]
pub struct HttpTranscriber {
    agent: Agent,
    endpoint: Uri,
    form: Form,
}

impl HttpTranscriber {
    /// A transcriber for `params`. Joins the URL, less trailing slashes, to
    /// the endpoint's path. Refuses a URL with a query or a fragment, one
    /// that does not parse or names no host, a scheme other than `http`, a
    /// budget of zero, a `total` below `connect`, and what [`Form::new`]
    /// refuses. Opens nothing.
    pub fn new(params: Params) -> Result<Self, BuildError> {
        let Params {
            url,
            model,
            hints,
            budgets,
        } = params;
        if url.contains(['?', '#']) {
            return Err(BuildError::Url {
                url,
                reason: "a query or a fragment, which the endpoint's path cannot follow".into(),
            });
        }
        let joined = format!("{}/{PATH}", url.trim_end_matches('/'));
        let endpoint: Uri =
            joined
                .parse()
                .map_err(|e: ureq::http::uri::InvalidUri| BuildError::Url {
                    url: url.clone(),
                    reason: e.to_string(),
                })?;
        let Some(scheme) = endpoint.scheme_str() else {
            return Err(BuildError::Url {
                url,
                reason: "no scheme".into(),
            });
        };
        if scheme != "http" {
            return Err(BuildError::Scheme {
                scheme: scheme.to_owned(),
                url,
            });
        }
        if endpoint.host().is_none_or(str::is_empty) {
            return Err(BuildError::Url {
                url,
                reason: "no host".into(),
            });
        }
        if budgets.connect.is_zero() || budgets.total.is_zero() {
            return Err(BuildError::ZeroBudget);
        }
        if budgets.total < budgets.connect {
            return Err(BuildError::TotalBelowConnect {
                connect: budgets.connect,
                total: budgets.total,
            });
        }
        let form = Form::new(&model, hints).map_err(BuildError::Form)?;
        let agent: Agent = Agent::config_builder()
            .timeout_connect(Some(budgets.connect))
            .timeout_global(Some(budgets.total))
            .http_status_as_error(false)
            .proxy(None)
            .build()
            .into();
        Ok(HttpTranscriber {
            agent,
            endpoint,
            form,
        })
    }
}

impl Transcriber for HttpTranscriber {
    /// Posts `audio` and reads the reply, within the budgets.
    fn transcribe(&mut self, audio: Audio<'_>) -> Result<Transcript, Failure> {
        let mut boundary = [0u8; 16];
        getrandom::fill(&mut boundary).map_err(|e| Failure {
            kind: FailureKind::Unreachable,
            detail: format!("no request made: the random source failed: {e}"),
        })?;
        let request = self.form.request(audio, u128::from_ne_bytes(boundary));
        let response = self
            .agent
            .post(self.endpoint.clone())
            .header("Content-Type", &request.content_type)
            .send(&request.body[..])
            .map_err(transport)?;

        let status = response.status().as_u16();
        let body = response.into_body();
        if !(200..300).contains(&status) {
            return Err(match read_capped(body) {
                Ok(text) => refusal(status, &text),
                Err(_) => Failure {
                    kind: FailureKind::Refused,
                    detail: format!("status {status}: <error body unavailable>"),
                },
            });
        }
        if let Some(len) = body.content_length()
            && len > MAX_BODY_BYTES
        {
            return Err(Failure {
                kind: FailureKind::Unreadable,
                detail: format!("reply of {len} bytes is over the {MAX_BODY_BYTES}-byte cap"),
            });
        }
        let bytes = read_capped(body)?;
        reply(&bytes)
    }
}

/// The body, read whole under [`MAX_BODY_BYTES`].
fn read_capped(body: ureq::Body) -> Result<Vec<u8>, Failure> {
    body.into_with_config()
        .limit(MAX_BODY_BYTES)
        .read_to_vec()
        .map_err(transport)
}

/// The seam's failure for a `ureq` error, from the send or the body alike.
fn transport(e: ureq::Error) -> Failure {
    let kind = match e {
        ureq::Error::Timeout(_) => FailureKind::TimedOut,
        ureq::Error::Io(_) | ureq::Error::HostNotFound | ureq::Error::ConnectionFailed => {
            FailureKind::Unreachable
        }
        _ => FailureKind::Unreadable,
    };
    Failure {
        kind,
        detail: e.to_string(),
    }
}

#[cfg(test)]
mod tests;
