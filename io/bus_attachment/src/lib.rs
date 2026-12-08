//! An attachment to brenn's bus as a remote: it holds the attachment up,
//! subscribes, publishes, and hands over deliveries and the attachment's state.
//!
//! A face over brenn's blocking client, `brenn-attach-blocking`, which runs one
//! background thread that dials, holds the connection live, reconnects with
//! backoff and re-sends held channels. This library owns the translation
//! between that client's types and `//sansio/bus`; no type of brenn's appears
//! in its public items. TLS is the client's own, on rustls.
//!
//! What a caller depends on, passed on from the client:
//!
//! - A publish made with no live attachment fails at once with
//!   [`CallFailure::NotAttached`] and is not queued; one in flight when the
//!   attachment drops is [`CallFailure::Lost`].
//! - Held channels are re-sent at every attachment, and the answer arrives as
//!   [`Event::Resubscribed`] or [`Event::SubscriptionDropped`].
//! - Every attachment is told to the reader as [`Event::Attached`], the first
//!   included. The client tells its first attachment only by
//!   [`Attachment::attach`] returning; this library hands its facts, taken as
//!   `attach` returns, to the first [`Attachment::recv`], ahead of every other
//!   event. From then on [`Event::Attached`] and [`Event::Detached`] are the
//!   client's, coalesced to the latest the reader has not seen, after the
//!   subscription events before them. A reader may therefore read two
//!   [`Event::Attached`] with no [`Event::Detached`] between; and if the
//!   attachment was replaced in the instant between the client's first
//!   attachment and the facts being taken, the facts are the newer
//!   attachment's and the client's own [`Event::Attached`] for it follows, so
//!   one attachment is told twice.
//! - **A client that holds a subscription must read.** At 256 unread events the
//!   client stops reading the socket and the server drops messages for this
//!   attacher; the loss reaches the reader as [`Delivery::dropped`] or as the
//!   `gap` of an [`Event::Resubscribed`] once it reads again. While the 256
//!   stay unread no answer to a publish or a subscribe is read either: a call
//!   made then waits until the reader drains or its timeout passes. An
//!   unsubscribe is answered by the client, not the server, and does not
//!   wait.
//! - An operator alert raised by [`Attachment::alert`] is sent only on a live
//!   attachment granted the alert plane ([`Facts::alert_granted`]) and is
//!   never held for a later one. `Ok(())` means it was handed to the live
//!   attachment and no more: the server answers an alert with nothing, and an
//!   alert is not delivered when the attachment drops before it is written,
//!   when the server's budget for the connection or the host's own limiter
//!   drops it, or when the host has no alerting. Nothing is retried. The call
//!   is taken even while 256 events are unread.
//!
//! Clocks: every timeout and budget is a duration on the host's monotonic
//! clock, as the standard library reads it. Nothing here is handed a frame
//! index or reads a frame clock. [`Delivery::published_unix_ms`] and
//! [`Delivery::released_unix_ms`] are the server's wall clock, taken from the
//! message's envelope (`publish_ts` and `deferred_until`) and compared with
//! nothing here. [`Delivery::received_unix_ms`] is the host's wall clock, read
//! here once per [`Attachment::recv`] that takes an event from the client; a
//! clock that may step, and one that reads before the Unix epoch panics.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use brenn_attach_blocking::{AttachParams, BlockingClient, PublishRequest, SubscriptionDepths};
use brenn_attach_proto::MessageBody;
use bus::{
    Alert, AlertFailure, CallFailure, DialFailure, End, Event, Facts, Hold, Publish, RecvFailure,
    Status, Subscribed,
};
use secret_file::{Posture, Secret, SecretError};

mod translate;

/// What [`Attachment::attach`] needs.
pub struct Params {
    /// The full `ws://` or `wss://` URL of the server's route for this remote.
    /// Cleartext `ws://` is refused unless the host is a loopback address.
    pub url: String,
    /// The remote's bearer token.
    pub token: Secret,
    /// A build identifier for the server's logs.
    pub ident: String,
    /// PEM certificates to trust for `wss://`, and nothing else; `None`
    /// trusts the trust store of the machine the process runs on, read at run
    /// time.
    pub ca_pem: Option<Vec<u8>>,
    /// How long [`Attachment::attach`] waits for the first attachment, on the
    /// host's monotonic clock.
    pub first_attach: Duration,
}

impl Params {
    /// The parameters with the token and the certificates read from their
    /// files: the token file under [`Posture::Payload`], refused unread if any
    /// other account may write it and taken when other accounts may read it;
    /// the certificate file, when one is named, read whole as PEM. Nothing is
    /// dialled. `first_attach` is a duration on the host's monotonic clock.
    pub fn from_files(
        url: String,
        token_file: &Path,
        ident: String,
        ca_file: Option<&Path>,
        first_attach: Duration,
    ) -> Result<Params, ParamsError> {
        // TODO(bus-token-owner-only): read under Posture::OwnerOnly once brenn-os's payload can deliver a file only the account that runs it can read.
        let token =
            Secret::read(token_file, "token file", Posture::Payload).map_err(ParamsError::Token)?;
        let ca_pem = match ca_file {
            None => None,
            Some(path) => Some(std::fs::read(path).map_err(|source| ParamsError::CaFile {
                path: path.to_path_buf(),
                source,
            })?),
        };
        Ok(Params {
            url,
            token,
            ident,
            ca_pem,
            first_attach,
        })
    }
}

/// Why [`Params::from_files`] built no parameters.
#[derive(Debug)]
pub enum ParamsError {
    /// The token file was refused or could not be read.
    Token(SecretError),
    /// The certificate file could not be read.
    CaFile {
        path: PathBuf,
        source: std::io::Error,
    },
}

impl fmt::Display for ParamsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParamsError::Token(error) => error.fmt(f),
            ParamsError::CaFile { path, source } => {
                write!(f, "failed to read CA file {}: {source}", path.display())
            }
        }
    }
}

impl std::error::Error for ParamsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ParamsError::Token(error) => Some(error),
            ParamsError::CaFile { source, .. } => Some(source),
        }
    }
}

/// Why [`Attachment::attach`] returned no attachment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachFailure {
    /// An argument was refused before anything was dialled.
    Invalid { detail: String },
    /// No attachment within `first_attach`; the latest dial's failure, if one
    /// was seen.
    TimedOut { last_dial: Option<DialFailure> },
    /// The first attachment ended for good.
    Ended(End),
    /// The caller's interrupt check asked to give up the wait.
    Interrupted,
}

impl fmt::Display for AttachFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AttachFailure::Invalid { detail } => write!(f, "refused before dialling: {detail}"),
            AttachFailure::TimedOut {
                last_dial: Some(failure),
            } => write!(f, "no attachment in time; last dial: {failure}"),
            AttachFailure::TimedOut { last_dial: None } => f.write_str("no attachment in time"),
            AttachFailure::Ended(end) => write!(f, "the attachment ended: {end}"),
            AttachFailure::Interrupted => f.write_str("the wait was interrupted"),
        }
    }
}

impl std::error::Error for AttachFailure {}

/// A live attachment to brenn's bus, supervised by a background thread.
///
/// Every method takes `&self` and the type is `Send + Sync`: any thread calls
/// in, and a call blocks only its caller.
pub struct Attachment {
    client: BlockingClient,
    /// The facts of the attachment `attach` returned on, until a `recv` has
    /// returned them as an [`Event::Attached`].
    first: Mutex<Option<Facts>>,
}

const _: () = {
    const fn send_and_sync<T: Send + Sync>() {}
    send_and_sync::<Attachment>();
};

impl Attachment {
    /// Start the attachment and block until the first attachment, a terminal
    /// end, `params.first_attach` passing on the host's monotonic clock, or
    /// `interrupted` answering true. `interrupted` is asked at least every
    /// 100 ms while the wait lasts.
    ///
    /// The facts of the attachment it returned on are kept unread, and the
    /// first [`Attachment::recv`] returns them as [`Event::Attached`].
    pub fn attach(
        params: Params,
        interrupted: &mut dyn FnMut() -> bool,
    ) -> Result<Attachment, AttachFailure> {
        let upstream = AttachParams {
            url: params.url,
            token: params.token.expose().to_string(),
            ident: params.ident,
            ca_pem: params.ca_pem,
            timeout: params.first_attach,
        };
        let client = BlockingClient::attach(upstream, interrupted)
            .map_err(|error| translate::attach_error(&error))?;
        let first = translate::facts(&client.facts());
        Ok(Attachment {
            client,
            first: Mutex::new(Some(first)),
        })
    }

    /// Hold `hold.channel` and wait up to `timeout` for the server's answer.
    /// A hold the server opens is re-sent at every later attachment. While 256
    /// events are unread no answer is read, so the wait lasts until the reader
    /// drains or `timeout` passes.
    pub fn subscribe(
        &self,
        hold: &Hold,
        timeout: Duration,
        interrupted: &mut dyn FnMut() -> bool,
    ) -> Result<Subscribed, CallFailure> {
        let depths = SubscriptionDepths {
            push_depth: hold.push_depth,
            retain_depth: hold.retain_depth,
        };
        self.client
            .subscribe(
                &hold.channel,
                depths,
                translate::resume(hold.resume),
                timeout,
                interrupted,
            )
            .map(|answer| translate::subscribe_answer(&answer))
            .map_err(|error| translate::call_error(&error))
    }

    /// Drop the hold on `channel`; no read yields an event of it afterwards.
    pub fn unsubscribe(
        &self,
        channel: &str,
        interrupted: &mut dyn FnMut() -> bool,
    ) -> Result<(), CallFailure> {
        self.client
            .unsubscribe(channel, interrupted)
            .map_err(|error| translate::call_error(&error))
    }

    /// Publish one text message as this remote and wait up to `timeout` for
    /// the server's outcome. While 256 events are unread no outcome is read,
    /// so the wait lasts until the reader drains or `timeout` passes. Read
    /// [`CallFailure::may_have_landed`] before sending it again.
    pub fn publish(
        &self,
        publish: &Publish,
        timeout: Duration,
        interrupted: &mut dyn FnMut() -> bool,
    ) -> Result<(), CallFailure> {
        let request = PublishRequest::new(
            publish.channel.clone(),
            MessageBody::text(publish.text.as_str()),
            translate::urgency(publish.urgency),
        );
        match self.client.publish(request, timeout, interrupted) {
            Ok(outcome) => translate::publish_outcome(outcome),
            Err(error) => Err(translate::call_error(&error)),
        }
    }

    /// Raise one operator alert as this remote and wait up to `timeout`, a
    /// duration on the host's monotonic clock, for the attachment's supervisor
    /// to take it. `interrupted` is asked while the wait lasts.
    ///
    /// With no live attachment, [`AlertFailure::NotAttached`], and with one
    /// not granted the alert plane, [`AlertFailure::NotGranted`]: nothing is
    /// sent, and nothing is held for the next attachment. `Ok(())` means the
    /// alert was handed to the live attachment and no more; the server answers
    /// nothing, and the alert is lost when the attachment drops before it is
    /// written, when the server's budget for the connection or the host's own
    /// limiter drops it, or when the host has no alerting. Nothing is retried.
    /// The call waits for no answer from the server, so it is taken even while
    /// 256 events are unread; behind a write to a server that has stopped
    /// reading it is [`AlertFailure::TimedOut`], and the alert stays queued
    /// and may still be sent.
    pub fn alert(
        &self,
        alert: &Alert,
        timeout: Duration,
        interrupted: &mut dyn FnMut() -> bool,
    ) -> Result<(), AlertFailure> {
        self.client
            .alert(
                translate::severity(alert.severity),
                alert.title.clone(),
                alert.body.clone(),
                timeout,
                interrupted,
            )
            .map_err(|error| translate::alert_error(&error))
    }

    /// The next event.
    ///
    /// The first `recv` on an attachment, by whichever thread makes it,
    /// returns [`Event::Attached`] with the facts [`Attachment::attach`]
    /// took, at once: it does not wait, does not ask `interrupted` and reads
    /// nothing from the client. Exactly one `recv` returns it, also when the
    /// attachment was closed or ended before it; the end is then read by the
    /// next.
    ///
    /// Every later `recv` returns subscription events first, in the order the
    /// server sent them, then the latest connection state not yet seen.
    /// `Ok(None)` when `timeout` passed on the host's monotonic clock; `None`
    /// waits without bound. [`RecvFailure::Interrupted`] when `interrupted`
    /// answered true, which it is asked at least every 100 ms.
    pub fn recv(
        &self,
        timeout: Option<Duration>,
        interrupted: &mut dyn FnMut() -> bool,
    ) -> Result<Option<Event>, RecvFailure> {
        let first = self
            .first
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(facts) = first {
            return Ok(Some(Event::Attached(facts)));
        }
        match self.client.recv(timeout, interrupted) {
            Ok(event) => Ok(event.map(|event| translate::event(event, wall_unix_ms()))),
            Err(error) => Err(translate::recv_error(&error)),
        }
    }

    /// The most recent attachment's facts.
    pub fn facts(&self) -> Facts {
        translate::facts(&self.client.facts())
    }

    /// Where the attachment stands now. Never blocks. While detached,
    /// `last_dial` is the latest dial's failure, which no event carries.
    pub fn status(&self) -> Status {
        translate::status(&self.client.status())
    }

    /// End the attachment and join its thread. Idempotent.
    pub fn close(&self) {
        self.client.close();
    }
}

/// The host's wall clock, `CLOCK_REALTIME`, in milliseconds since the Unix
/// epoch. Disciplined by time sync and able to step.
///
/// # Panics
///
/// On a clock that reads before 1970. A reading of 0 in its place would make
/// every delivery's age against the server's stamp zero.
fn wall_unix_ms() -> i64 {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("CLOCK_REALTIME read before 1970");
    i64::try_from(since.as_millis()).expect("CLOCK_REALTIME beyond i64 milliseconds")
}
