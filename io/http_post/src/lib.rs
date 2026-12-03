//! One endpoint of a service over plain HTTP, posted to under a budget to
//! connect and a budget in all, with the reply read under a cap and every way
//! it can fail mapped onto a [`FailureKind`].
//!
//! What is posted and how the reply is read are the caller's: this library
//! moves bytes.
//!
//! - [`Endpoint::new`] checks the URL and the budgets once, and opens
//!   nothing: a socket is opened when [`Endpoint::post`] is called, to the
//!   address it was given, and kept for the next call when the service
//!   allows.
//! - A post blocks its caller until the reply has been read or a budget has
//!   run out.
//! - Plain HTTP only: no TLS stack is linked, so an `https` URL is refused at
//!   [`Endpoint::new`]. No proxy is used, whatever the environment says.
//! - A status outside 2xx is [`FailureKind::Refused`] with the status and the
//!   service's own text, as [`source_failure::refusal`] words it; a reply
//!   that cannot be read, or that is larger than its cap, is
//!   [`FailureKind::Unreadable`]; a connection that cannot be made or is lost
//!   is [`FailureKind::Unreachable`]; a budget run out is
//!   [`FailureKind::TimedOut`].
//!
//! # Clocks
//!
//! The library is handed no frame index and reads no frame clock. The two
//! [`Budgets`] are durations on the host's monotonic clock, as `ureq` reads
//! it: `connect` bounds the making of a connection, and `total` runs from the
//! start of a post to the last byte of the reply.

use std::fmt;
use std::time::Duration;

use source_failure::{Failure, FailureKind, refusal};
use ureq::Agent;
use ureq::http::Uri;

/// The most of a refusal's body that is read, in bytes.
const MAX_ERROR_BODY_BYTES: u64 = 256 * 1024;

/// How long a post may take, on the host's monotonic clock. Both above zero,
/// and `total` at least `connect`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budgets {
    /// The longest the making of a connection may take.
    pub connect: Duration,
    /// The longest a post may take, from its start to the last byte of the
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

/// Why an [`Endpoint`] could not be built. Each is a fault in its caller's
/// configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EndpointError {
    /// The URL's authority holds user information (`user:password@`). The
    /// URL is not carried, so the refusal never writes it out.
    Credentials,
    /// The URL has a query or a fragment, or the endpoint URL does not
    /// parse, or names no host.
    Url { url: String, reason: String },
    /// The URL's scheme is not `http`.
    Scheme { url: String, scheme: String },
    /// A budget of zero.
    ZeroBudget,
    /// A `total` below `connect`.
    TotalBelowConnect { connect: Duration, total: Duration },
}

impl fmt::Display for EndpointError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EndpointError::Credentials => write!(
                f,
                "the URL holds user information, which is not taken; give it without"
            ),
            EndpointError::Url { url, reason } => write!(f, "invalid URL {url:?}: {reason}"),
            EndpointError::Scheme { url, scheme } if scheme.eq_ignore_ascii_case("https") => {
                write!(
                    f,
                    "URL {url:?}: https needs a TLS stack, which this client does not link; \
                     give an http URL"
                )
            }
            EndpointError::Scheme { url, scheme } => {
                write!(f, "URL {url:?}: scheme {scheme:?} is not http")
            }
            EndpointError::ZeroBudget => write!(f, "a request budget of zero"),
            EndpointError::TotalBelowConnect { connect, total } => write!(
                f,
                "a request budget of {total:?} in all is below its {connect:?} to connect"
            ),
        }
    }
}

impl std::error::Error for EndpointError {}

/// One endpoint over plain HTTP.
#[derive(Debug)]
pub struct Endpoint {
    agent: Agent,
    uri: Uri,
}

impl Endpoint {
    /// The endpoint at `path` under `base_url`, posted to within `budgets`.
    /// Joins the URL, less trailing slashes, to `path`. Refuses a URL whose
    /// authority holds user information, before any other check and without
    /// naming the URL; then a URL with a query or a fragment, one that does
    /// not parse or names no host, a scheme other than `http`, a budget of
    /// zero and a `total` below `connect`. Opens nothing.
    pub fn new(base_url: &str, path: &str, budgets: Budgets) -> Result<Endpoint, EndpointError> {
        let authority = base_url
            .split_once("://")
            .map_or(base_url, |(_, rest)| rest)
            .split(['/', '?', '#'])
            .next()
            .unwrap_or_default();
        if authority.contains('@') {
            return Err(EndpointError::Credentials);
        }
        let url = base_url.to_owned();
        if url.contains(['?', '#']) {
            return Err(EndpointError::Url {
                url,
                reason: "a query or a fragment, which the endpoint's path cannot follow".into(),
            });
        }
        let joined = format!("{}/{path}", url.trim_end_matches('/'));
        let uri: Uri =
            joined
                .parse()
                .map_err(|e: ureq::http::uri::InvalidUri| EndpointError::Url {
                    url: url.clone(),
                    reason: e.to_string(),
                })?;
        let Some(scheme) = uri.scheme_str() else {
            return Err(EndpointError::Url {
                url,
                reason: "no scheme".into(),
            });
        };
        if scheme != "http" {
            return Err(EndpointError::Scheme {
                scheme: scheme.to_owned(),
                url,
            });
        }
        if uri.host().is_none_or(str::is_empty) {
            return Err(EndpointError::Url {
                url,
                reason: "no host".into(),
            });
        }
        if budgets.connect.is_zero() || budgets.total.is_zero() {
            return Err(EndpointError::ZeroBudget);
        }
        if budgets.total < budgets.connect {
            return Err(EndpointError::TotalBelowConnect {
                connect: budgets.connect,
                total: budgets.total,
            });
        }
        let agent: Agent = Agent::config_builder()
            .timeout_connect(Some(budgets.connect))
            .timeout_global(Some(budgets.total))
            .http_status_as_error(false)
            .proxy(None)
            .build()
            .into();
        Ok(Endpoint { agent, uri })
    }

    /// Posts `body` as `content_type` and reads the reply's body whole, of
    /// at most `reply_cap` bytes, within the budgets. A reply whose
    /// `Content-Length` is above `reply_cap` is refused before a byte of its
    /// body is read; one without is refused when its body passes the cap.
    pub fn post(
        &mut self,
        content_type: &str,
        body: &[u8],
        reply_cap: u64,
    ) -> Result<Vec<u8>, Failure> {
        let response = self
            .agent
            .post(self.uri.clone())
            .header("Content-Type", content_type)
            .send(body)
            .map_err(transport)?;

        let status = response.status().as_u16();
        let body = response.into_body();
        if !(200..300).contains(&status) {
            return Err(match read_capped(body, MAX_ERROR_BODY_BYTES) {
                Ok(text) => refusal(status, &text),
                Err(_) => Failure {
                    kind: FailureKind::Refused,
                    detail: format!("status {status}: <error body unavailable>"),
                },
            });
        }
        if let Some(len) = body.content_length()
            && len > reply_cap
        {
            return Err(Failure {
                kind: FailureKind::Unreadable,
                detail: format!("reply of {len} bytes is over the {reply_cap}-byte cap"),
            });
        }
        read_capped(body, reply_cap)
    }
}

/// The body, read whole under `cap` bytes.
fn read_capped(body: ureq::Body, cap: u64) -> Result<Vec<u8>, Failure> {
    body.into_with_config()
        .limit(cap)
        .read_to_vec()
        .map_err(transport)
}

/// The failure for a `ureq` error, from the send or the body alike.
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
