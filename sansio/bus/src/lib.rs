//! What crosses an attachment to brenn's bus, as values: the subscriptions a
//! holder states, the publishes and operator alerts it makes, what it is
//! handed back, and why a call or an attachment failed.
//!
//! No I/O and no voice type. No type of brenn's appears here: an I/O library
//! translates between these values and the client it is built on.
//!
//! Clocks: no value here carries a frame index or is on a stream's clock. A
//! delivery carries three wall-clock readings, each in milliseconds since the
//! Unix epoch and each of a clock that may step:
//! [`Delivery::published_unix_ms`] and [`Delivery::released_unix_ms`] are the
//! server's, at the publish and at the release of a message parked for later;
//! [`Delivery::received_unix_ms`] is the receiving host's, when the delivery
//! was read off the attachment. A holder that compares the host's reading with
//! the server's two assumes the two hosts' wall clocks agree to within
//! seconds. [`Delivery::seq`] and [`Delivery::dropped`] count messages, not
//! time. [`Delivery::message_id`] is the server's identity for the message.

use std::fmt;

#[cfg(test)]
mod tests;

/// How urgently a publish asks to be delivered, in brenn's four levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Urgency {
    VeryLow,
    Low,
    Normal,
    High,
}

/// A subscription as its holder states it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hold {
    pub channel: String,
    /// Messages the server pushes ahead of the holder's reading.
    pub push_depth: u64,
    /// Retained messages replayed when the subscription opens.
    pub retain_depth: u64,
    pub resume: Resume,
}

/// Whether a hold presents a resume claim when it is re-sent at a new
/// attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resume {
    /// Present the latest accepted cursor, so a short drop loses nothing the
    /// server retained.
    Resume,
    /// Never present a claim: every subscribe is fresh.
    Cursorless,
}

/// One text publish. A remote publishes as itself: there is no attribution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Publish {
    pub channel: String,
    pub text: String,
    pub urgency: Urgency,
}

/// How grave an operator alert is, in brenn's three levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Info,
    Warning,
    Critical,
}

impl Severity {
    /// The severity's word on a line: `info`, `warning` or `critical`.
    pub fn name(self) -> &'static str {
        match self {
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Critical => "critical",
        }
    }
}

/// One operator alert.
///
/// A remote alerts as itself: there is no attribution. The client cuts the
/// title to 256 bytes and the body to 4096, on a character boundary and with
/// a marker; the server puts the remote's name before the title the operator
/// sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alert {
    pub severity: Severity,
    pub title: String,
    pub body: String,
}

/// A delivery's body, handed over uninterpreted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    /// A text body. A content type it carried is not handed over.
    Text(String),
    /// Any body that is not text, with its content type when it has one.
    Other {
        content_type: Option<String>,
        bytes: Vec<u8>,
    },
}

/// One message delivered on a held channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delivery {
    pub channel: String,
    pub body: Body,
    /// The server's identity for the message, as text.
    pub message_id: String,
    /// Who the server says published it.
    pub sender: String,
    /// The server's wall clock at the publish, in milliseconds since the Unix
    /// epoch: another host's clock, which may step. A message parked for later
    /// keeps the reading of the call that parked it.
    pub published_unix_ms: i64,
    /// The server's wall clock at which a message parked for later was due to
    /// be released, in milliseconds since the Unix epoch; the server releases
    /// it at or after that reading. `None` for a message never parked.
    pub released_unix_ms: Option<i64>,
    /// The receiving host's wall clock when the delivery was read off the
    /// attachment, in milliseconds since the Unix epoch. A clock that may
    /// step, assumed to agree with the server's to within seconds.
    pub received_unix_ms: i64,
    /// The message's place in its subscription span, restarting at 1 with each
    /// span. A count of messages, not time.
    pub seq: u64,
    /// Messages lost on the channel before this one, as the server counts them.
    pub dropped: u64,
}

/// What the server states of an attachment when it comes up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    pub session: String,
    pub protocol: u32,
    /// The largest publish body the server takes, in bytes.
    pub max_body_bytes: u64,
    /// Whether the server granted this attachment the alert plane. An alert
    /// raised on an attachment without the grant is refused before anything
    /// is sent.
    pub alert_granted: bool,
}

/// Why a subscription's replay could not cover its resume claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gap {
    /// The channel's epoch changed: positions before it mean nothing now.
    EpochChanged,
    /// The claim predates the oldest retained message.
    BeyondRetained,
}

/// What a reader of an attachment is handed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Delivery(Delivery),
    /// A held channel was re-sent at a new attachment and the server opened it.
    Resubscribed {
        channel: String,
        replay_count: u32,
        gap: Option<Gap>,
    },
    /// A held channel was answered unavailable when it was re-sent; the hold
    /// is gone.
    SubscriptionDropped {
        channel: String,
    },
    /// The attachment is live, for the first time or again. Every attachment
    /// is told to the reader, the first included.
    Attached(Facts),
    /// The attachment dropped; reconnection is under way. `detail` is what the
    /// loss said of itself.
    Detached {
        detail: String,
    },
}

/// Why one dial reached no attachment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialFailure {
    /// Name resolution or the TCP connect failed.
    Io { detail: String },
    /// The TLS handshake failed, an untrusted certificate included.
    Tls { detail: String },
    /// The server answered the websocket upgrade with this HTTP status.
    UpgradeRejected { status: u16 },
    /// Any other websocket handshake failure.
    Handshake { detail: String },
    /// The attempt outlived the connect deadline.
    TimedOut,
}

impl fmt::Display for DialFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DialFailure::Io { detail } => write!(f, "connect failed: {detail}"),
            DialFailure::Tls { detail } => write!(f, "TLS handshake failed: {detail}"),
            DialFailure::UpgradeRejected { status } => {
                write!(f, "the server rejected the upgrade with HTTP {status}")
            }
            DialFailure::Handshake { detail } => write!(f, "websocket handshake failed: {detail}"),
            DialFailure::TimedOut => f.write_str("the attempt outlived the connect deadline"),
        }
    }
}

/// Where an attachment stands now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Attached(Facts),
    /// No live attachment. `detail` is what the last drop said of itself;
    /// `last_dial` is the latest dial's failure since, which no event carries.
    Detached {
        detail: String,
        last_dial: Option<DialFailure>,
    },
    Ended(End),
}

/// How the server settled a subscribe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subscribed {
    /// The subscription is open; `replay_count` retained messages follow, and
    /// `gap` says the resume claim could not be covered.
    Open { replay_count: u32, gap: Option<Gap> },
    /// The channel is inside the grant but not there now. Nothing is held.
    Unavailable,
}

/// Why the server answered a publish and stored nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The sender's budget on the server refused the publish.
    RateLimited,
    /// The body is `len` bytes; the server takes at most `max`.
    BodyTooLarge { len: u64, max: u64 },
    /// The server took the frame, but the publish failed.
    Failed,
    /// The body is not text and the channel carries text only.
    TextOnlyChannel,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::RateLimited => f.write_str("the peer rate-limited the publish"),
            Refusal::BodyTooLarge { len, max } => write!(
                f,
                "the peer refused a body of {len} bytes; it takes at most {max}"
            ),
            Refusal::Failed => f.write_str("the peer accepted the frame but the publish failed"),
            Refusal::TextOnlyChannel => f.write_str("the channel carries text only"),
        }
    }
}

/// Why a publish, a subscribe or an unsubscribe got no good answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallFailure {
    /// No live attachment: nothing was sent.
    NotAttached,
    /// The server answered and stored nothing.
    Refused(Refusal),
    /// Refused before anything was sent: a channel already held or not held,
    /// a `local:` channel, both depths zero.
    Misuse { detail: String },
    /// The attachment dropped before the answer.
    Lost { detail: String },
    /// No answer within the budget; the attachment may still be up.
    TimedOut,
    /// The wait was given up. What was sent is not called back.
    Interrupted,
    /// The attachment is over, before the call was taken or while it was
    /// unanswered: the two cannot be told apart.
    Ended(End),
    /// An answer the attachment has no reading for; nothing is vouched for.
    Fault { detail: String },
}

impl CallFailure {
    /// Whether a publish that failed so may have been stored. `false` only
    /// where it is known not to be, so a caller that re-sends on `false`
    /// never makes a peer answer twice.
    pub fn may_have_landed(&self) -> bool {
        match self {
            CallFailure::NotAttached | CallFailure::Refused(_) | CallFailure::Misuse { .. } => {
                false
            }
            CallFailure::Lost { .. }
            | CallFailure::TimedOut
            | CallFailure::Interrupted
            | CallFailure::Ended(_)
            | CallFailure::Fault { .. } => true,
        }
    }
}

impl fmt::Display for CallFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CallFailure::NotAttached => f.write_str("no live attachment"),
            CallFailure::Refused(refusal) => write!(f, "{refusal}"),
            CallFailure::Misuse { detail } => write!(f, "refused before sending: {detail}"),
            CallFailure::Lost { detail } => {
                write!(f, "the attachment dropped before the answer: {detail}")
            }
            CallFailure::TimedOut => f.write_str("no answer within the budget"),
            CallFailure::Interrupted => f.write_str("the wait was interrupted"),
            CallFailure::Ended(end) => write!(f, "the attachment is over: {end}"),
            CallFailure::Fault { detail } => write!(f, "an answer with no reading: {detail}"),
        }
    }
}

/// Why an alert was not handed to an attachment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlertFailure {
    /// No live attachment: nothing was sent, and nothing is held for the next
    /// one.
    NotAttached,
    /// The live attachment was not granted the alert plane: nothing was sent.
    NotGranted,
    /// The attachment's supervisor did not take the alert within the budget;
    /// it stays queued and may still be sent.
    TimedOut,
    /// The wait was given up; the alert stays queued and may still be sent.
    Interrupted,
    /// The attachment is over.
    Ended(End),
    /// An answer the attachment has no reading for; nothing is vouched for.
    Fault { detail: String },
}

impl AlertFailure {
    /// The failure's word on a line: `not_attached`, `not_granted`,
    /// `timed_out`, `interrupted`, `ended` or `fault`.
    pub fn name(&self) -> &'static str {
        match self {
            AlertFailure::NotAttached => "not_attached",
            AlertFailure::NotGranted => "not_granted",
            AlertFailure::TimedOut => "timed_out",
            AlertFailure::Interrupted => "interrupted",
            AlertFailure::Ended(_) => "ended",
            AlertFailure::Fault { .. } => "fault",
        }
    }

    /// Whether an alert that failed so may still reach an operator. `false`
    /// only where nothing was sent.
    pub fn may_still_page(&self) -> bool {
        match self {
            AlertFailure::NotAttached | AlertFailure::NotGranted | AlertFailure::Ended(_) => false,
            AlertFailure::TimedOut | AlertFailure::Interrupted | AlertFailure::Fault { .. } => true,
        }
    }
}

impl fmt::Display for AlertFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AlertFailure::NotAttached => f.write_str("no live attachment"),
            AlertFailure::NotGranted => {
                f.write_str("the live attachment is not granted the alert plane")
            }
            AlertFailure::TimedOut => {
                f.write_str("the attachment did not take the alert within the budget")
            }
            AlertFailure::Interrupted => f.write_str("the wait was interrupted"),
            AlertFailure::Ended(end) => write!(f, "the attachment is over: {end}"),
            AlertFailure::Fault { detail } => write!(f, "an answer with no reading: {detail}"),
        }
    }
}

/// Why an attachment is over for good.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// The attachment was closed by its holder.
    Closed,
    /// The server rejected the credential on the upgrade.
    CredentialRejected { status: u16 },
    /// The two ends have no protocol version in common; `detail` names both.
    Incompatible { detail: String },
    /// This many attachments in a row sent something and were answered
    /// nothing: the server is refusing what this attacher sends.
    Futile { attachments: u32 },
    /// A server frame could not be reconciled with the protocol.
    Protocol { detail: String },
    /// The attachment's own supervisor failed.
    Fault { detail: String },
}

impl fmt::Display for End {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            End::Closed => f.write_str("the attachment was closed"),
            End::CredentialRejected { status } => {
                write!(f, "the server rejected the credential with HTTP {status}")
            }
            End::Incompatible { detail } => write!(f, "no protocol version in common: {detail}"),
            End::Futile { attachments } => write!(
                f,
                "{attachments} attachments in a row were answered nothing after sending"
            ),
            End::Protocol { detail } => write!(f, "attachment protocol error: {detail}"),
            End::Fault { detail } => write!(f, "the attachment's supervisor failed: {detail}"),
        }
    }
}

/// Why a read returned no event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecvFailure {
    /// The attachment is over and every event before the end has been read.
    Ended(End),
    /// The wait was given up. Not an end: the attachment stands and may be
    /// read again.
    Interrupted,
}

impl fmt::Display for RecvFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RecvFailure::Ended(end) => write!(f, "the attachment is over: {end}"),
            RecvFailure::Interrupted => f.write_str("the wait was interrupted"),
        }
    }
}

/// Whether `name` has the shape of a channel an attachment can carry: a
/// scheme of ASCII lowercase letters, digits and `_`, not `local`, a colon,
/// and a non-empty rest. The scheme is not matched against a list: which
/// schemes cross an attachment is the server's to say. The refusal names the
/// channel and the rule it broke.
pub fn check_channel(name: &str) -> Result<(), String> {
    let Some((scheme, rest)) = name.split_once(':') else {
        return Err(format!(
            "channel {name:?} has no scheme: a channel is `<scheme>:<name>`"
        ));
    };
    if scheme.is_empty() {
        return Err(format!("channel {name:?} has an empty scheme"));
    }
    if !scheme
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err(format!(
            "channel {name:?} has scheme {scheme:?}: a scheme is ASCII lowercase letters, digits and `_`"
        ));
    }
    if scheme == "local" {
        return Err(format!(
            "channel {name:?} is a local: channel, which never crosses an attachment"
        ));
    }
    if rest.is_empty() {
        return Err(format!("channel {name:?} names nothing after its scheme"));
    }
    Ok(())
}
