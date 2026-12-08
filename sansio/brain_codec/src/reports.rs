//! What a host says back to the brain of the messages it was sent: the
//! message a report names, and the `dropped`, `missed` and `restarted`
//! bodies.

use std::time::Duration;

use serde::Serialize;

use crate::outbound::render;

#[cfg(test)]
mod tests;

/// `lifetime` in the whole seconds the brain is told a lifetime in, rounded
/// up: a [`Dropped`] report's `lifetime_s`, and the figures a caller states
/// as [`ContractTerms::lifetime_s`](crate::ContractTerms::lifetime_s) and
/// [`ContractTerms::most_lifetime_s`](crate::ContractTerms::most_lifetime_s)
/// for the lifetimes it enforces. A duration of whatever clock the caller
/// measures it on; nothing here reads a clock.
pub fn lifetime_seconds(lifetime: Duration) -> u64 {
    lifetime.as_secs() + u64::from(lifetime.subsec_nanos() > 0)
}

/// One inbound message as published: where it came from, the bus's identity
/// for it, its two readings of the bus server's wall clock and its body.
///
/// Clocks: `published_unix_ms` and `released_unix_ms` are readings of the
/// bus server's wall clock in milliseconds since the Unix epoch, a clock that
/// may step; the codec compares them with each other only, in
/// [`Origin::stamp_unix_ms`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    /// The channel it was delivered on.
    pub channel: String,
    /// The bus's id for it, the one the publisher was handed.
    pub message_id: String,
    /// When it was published; for a message parked for later, when the call
    /// that parked it was made.
    pub published_unix_ms: i64,
    /// When a message parked for later was due to be released; `None` for one
    /// never parked.
    pub released_unix_ms: Option<i64>,
    /// The body as published, markers and all.
    pub body: String,
}

impl Origin {
    /// When the message became current on the server: the later of its
    /// publish and its release, on the server's wall clock.
    pub fn stamp_unix_ms(&self) -> i64 {
        self.released_unix_ms
            .map_or(self.published_unix_ms, |released| {
                released.max(self.published_unix_ms)
            })
    }
}

/// Which inbound channel a message came on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Reply,
    Announcement,
}

/// Why a message's action was not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DroppedReason {
    /// It was older than its lifetime when the host would have acted on it.
    Expired,
    /// The host had just started and cannot tell whether it acted on the
    /// message before.
    Replayed,
    /// Too many announcements were waiting.
    Backlogged,
}

/// Why messages on a channel may never have reached the host, or did not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MissedCause {
    /// The server said the host's resume predates what it retains.
    BeyondRetained,
    /// The server said the channel's epoch changed.
    EpochChanged,
    /// A replay came back full with nothing in it the host had read.
    WindowFull,
    /// The server stated, on a delivery of a live subscription, how many
    /// messages it dropped on the channel directly ahead of that delivery.
    Overflow,
}

/// The report that a message's action was not taken, and why.
///
/// Clocks: `age` and `lifetime` are durations as the caller states them, an
/// age being a difference of two hosts' wall clocks; the origin's readings
/// are the bus server's wall clock. The codec reads no clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dropped {
    pod: String,
    room: String,
    kind: Kind,
    origin: Origin,
    published: String,
    reason: DroppedReason,
    age: Duration,
    lifetime: Duration,
}

#[derive(Serialize)]
struct DroppedWire<'a> {
    #[serde(rename = "type")]
    kind_of_body: &'static str,
    pod: &'a str,
    room: &'a str,
    kind: Kind,
    channel: &'a str,
    message_id: &'a str,
    published: &'a str,
    reason: DroppedReason,
    age_ms: u64,
    lifetime_s: u64,
    text: &'a str,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    cut: bool,
}

impl Dropped {
    /// The longest `text` a report carries, in bytes.
    pub const MAX_TEXT_BYTES: usize = 2048;

    /// The report of `origin`, of `kind`, given up for `reason` at `age`
    /// with `lifetime`. The origin's publish is written in UTC with
    /// milliseconds, as RFC 3339 in the years 0000 to 9999 and outside them
    /// with the year signed and in all its digits, at least four.
    pub fn new(
        pod: impl Into<String>,
        room: impl Into<String>,
        kind: Kind,
        origin: Origin,
        reason: DroppedReason,
        age: Duration,
        lifetime: Duration,
    ) -> Dropped {
        let published = utc_instant(origin.published_unix_ms);
        Dropped {
            pod: pod.into(),
            room: room.into(),
            kind,
            origin,
            published,
            reason,
            age,
            lifetime,
        }
    }

    /// Whether the report is of a message possibly replayed and already past
    /// its lifetime: one the brain can do nothing about now.
    pub fn stale_replay(&self) -> bool {
        self.reason == DroppedReason::Replayed && self.age > self.lifetime
    }

    /// `{"type":"dropped","pod":…,"room":…,"kind":…,"channel":…,
    /// "message_id":…,"published":…,"reason":…,"age_ms":…,"lifetime_s":…,
    /// "text":…}`, in that order, with `"cut":true` after the text when the
    /// body was cut to [`Dropped::MAX_TEXT_BYTES`] on a character boundary.
    /// `age_ms` is the age in whole milliseconds, `lifetime_s` the lifetime
    /// by [`lifetime_seconds`].
    pub fn render(&self) -> String {
        let body = self.origin.body.as_str();
        let mut end = body.len().min(Self::MAX_TEXT_BYTES);
        while !body.is_char_boundary(end) {
            end -= 1;
        }
        render(&DroppedWire {
            kind_of_body: "dropped",
            pod: &self.pod,
            room: &self.room,
            kind: self.kind,
            channel: &self.origin.channel,
            message_id: &self.origin.message_id,
            published: &self.published,
            reason: self.reason,
            age_ms: u64::try_from(self.age.as_millis()).unwrap_or(u64::MAX),
            lifetime_s: lifetime_seconds(self.lifetime),
            text: &body[..end],
            cut: end < body.len(),
        })
    }
}

/// The report that messages on a channel may never have reached the host,
/// or, for [`MissedCause::Overflow`], that `lost` of them did not.
///
/// Clocks: `after` and `before` are readings of the bus server's wall clock
/// in milliseconds since the Unix epoch, as the caller states them. For the
/// span causes they bound a stretch of publish times; for `Overflow` they
/// name two messages and bound nothing, since a scheduled message comes onto
/// the channel at its release and not at its publish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Missed {
    pod: String,
    room: String,
    kind: Kind,
    channel: String,
    cause: MissedCause,
    after: Option<String>,
    before: Option<String>,
    lost: Option<u64>,
}

#[derive(Serialize)]
struct MissedWire<'a> {
    #[serde(rename = "type")]
    kind_of_body: &'static str,
    pod: &'a str,
    room: &'a str,
    kind: Kind,
    channel: &'a str,
    cause: MissedCause,
    #[serde(skip_serializing_if = "Option::is_none")]
    after: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    before: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lost: Option<u64>,
}

impl Missed {
    /// The report for `channel`, of `kind`. `after_unix_ms` is the publish
    /// of the last message the host read there before the loss.
    ///
    /// For the span causes `lost` is `None` and `before_unix_ms` is the
    /// publish of the oldest message the host was then handed: messages
    /// published between the two may never have reached it. For
    /// [`MissedCause::Overflow`] `lost` is the server's count and
    /// `before_unix_ms` the publish of the message that carried it: the
    /// `lost` messages that came onto the channel directly ahead of that one
    /// never reached the host, whatever their publish times.
    ///
    /// Both times are written as [`Dropped::new`] writes a publish.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        pod: impl Into<String>,
        room: impl Into<String>,
        kind: Kind,
        channel: impl Into<String>,
        cause: MissedCause,
        lost: Option<u64>,
        after_unix_ms: Option<i64>,
        before_unix_ms: Option<i64>,
    ) -> Missed {
        Missed {
            pod: pod.into(),
            room: room.into(),
            kind,
            channel: channel.into(),
            cause,
            after: after_unix_ms.map(utc_instant),
            before: before_unix_ms.map(utc_instant),
            lost,
        }
    }

    /// `{"type":"missed","pod":…,"room":…,"kind":…,"channel":…,"cause":…,
    /// "after":…,"before":…,"lost":…}`, in that order, `after`, `before` and
    /// `lost` omitted where absent.
    pub fn render(&self) -> String {
        render(&MissedWire {
            kind_of_body: "missed",
            pod: &self.pod,
            room: &self.room,
            kind: self.kind,
            channel: &self.channel,
            cause: self.cause,
            after: self.after.as_deref(),
            before: self.before.as_deref(),
            lost: self.lost,
        })
    }
}

/// The report that the host started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restarted {
    pub pod: String,
    pub room: String,
}

#[derive(Serialize)]
struct RestartedWire<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    pod: &'a str,
    room: &'a str,
}

impl Restarted {
    /// `{"type":"restarted","pod":…,"room":…}`.
    pub fn render(&self) -> String {
        render(&RestartedWire {
            kind: "restarted",
            pod: &self.pod,
            room: &self.room,
        })
    }
}

/// `unix_ms` in UTC with milliseconds, `YYYY-MM-DDTHH:MM:SS.mmmZ`, by the
/// proleptic Gregorian calendar: RFC 3339 in the years 0000 to 9999, and
/// outside them the same layout with the year written with its sign and all
/// its digits, at least four (`+10000-01-01T00:00:00.000Z`,
/// `-0001-12-31T23:59:59.999Z`). Every `i64` has a form.
pub(crate) fn utc_instant(unix_ms: i64) -> String {
    let days = unix_ms.div_euclid(86_400_000);
    let in_day = unix_ms.rem_euclid(86_400_000);
    let (year, month, day) = civil(days);
    let (hours, minutes) = (in_day / 3_600_000, in_day / 60_000 % 60);
    let (seconds, millis) = (in_day / 1000 % 60, in_day % 1000);
    let year = if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else {
        format!("{year:+05}")
    };
    format!("{year}-{month:02}-{day:02}T{hours:02}:{minutes:02}:{seconds:02}.{millis:03}Z")
}

/// The civil date of `days` since 1970-01-01, after Howard Hinnant's
/// `civil_from_days`: eras of 400 years from 0000-03-01.
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}
