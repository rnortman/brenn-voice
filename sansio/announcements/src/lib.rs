//! Announcements: speech a brain sends that answers no turn, and when it is
//! said.
//!
//! One state value, [`Announcements`], with no I/O. Glue hands it each body
//! read on a route's announcements channel ([`Announcements::taken`]), its
//! reading of what the device is doing with a person at readings of the
//! host's clock ([`Announcements::offer`]), each turn's start
//! ([`Announcements::turn_began`]), each cut of a wake that names an
//! announcement ([`Announcements::interrupted`]), what became of each thing
//! an announcement asked to be said ([`Announcements::voice`]), each block of
//! the playback reference ([`Announcements::reference`]) and where a person
//! was last heard ([`Announcements::heard`]). It says what follows through a
//! `said` closure: requests for whatever synthesises and plays, requests to
//! listen for utterance capture, and each announcement's lifecycle, for the
//! record and for consumers outside the repository. Its state is `Clone`, and
//! a clone continues exactly as the original.
//!
//! The rule: an announcement taken waits, at most [`Config`]'s bound of them
//! beyond the one in progress, and one more is dropped. The oldest waiting
//! comes up at the first [`Announcements::offer`] that finds none in progress
//! and the device not [`Engaged`]: no capture window open, no settled
//! utterance awaiting its decision, no turn open. One is in progress at a
//! time, across every route. A turn that begins cuts the one in progress, so
//! a turn's reply and an announcement are never in progress together. An
//! announcement cut or lost is over and is not said again. One that waits
//! until its [`Life`]'s `expires_at` is dropped at the next
//! [`Announcements::offer`], whatever the device is doing: [`Said::Expired`],
//! then [`Said::Ended`] with [`How::Expired`]. One that has come up does not
//! expire: its speech has been asked for.
//!
//! An announcement whose body carries a `<listen/>` mark, played whole and
//! not interrupted, asks to listen. Where the stage has been told of no place
//! a person was heard, it says [`Said::Forgone`] with [`Forgone::Nowhere`].
//! Otherwise the request waits until the announcement's audio is over on the
//! playback reference, by `audible_end`'s rule with [`Config`]'s two figures,
//! and no other announcement comes up while it waits. It is then settled: with
//! the device [`Engaged`], [`Said::Forgone`] with [`Forgone::Engaged`];
//! otherwise [`Said::Listen`] at the place last told, with the audible span.
//! `<continued/>` and `<reply/>` mean nothing in an announcement.
//!
//! [`Owner`] names whose a thing asked to be said is, a turn's or an
//! announcement's, for every piece that carries a play from here or from the
//! turn ledger to the loudspeaker.
//!
//! **Saved state.** [`Announcements::save`] appends the state to bytes in
//! `brenn_stage`'s saved layout and [`Announcements::restore`] reads them
//! into a state built from the same configuration, which then continues
//! exactly as the saved one would. [`Owner`] and [`Id`], values other states
//! hold, are written and read by their own `save` and `restore`.
//!
//! Not a `brenn_stage` stage: it reads no frame and consumes no span. It
//! reads no clock of its own, mints no randomness and calls nothing. It
//! allocates, and is not in the constrained tier.
//!
//! # Clocks
//!
//! - The reference blocks handed to [`Announcements::reference`] are of one
//!   stream, in order; glue tells anything else with
//!   [`Announcements::reference_lost`]. The stage hands them to an
//!   `AudibleEnd` under that library's assumptions and compares no index
//!   itself. [`Config`]'s `quiet_frames` is frames of that stream's clock.
//! - `now`, on [`Announcements::offer`] and [`Announcements::voice`], is a
//!   reading of one monotonic clock of the host, a [`Duration`] from an
//!   origin its caller keeps: the clock the turn ledger is handed.
//!   [`Config`]'s `audible_wait` is a duration on it, and readings are
//!   compared only with each other.
//! - A [`Life`]'s `expires_at` is a reading of that same clock, from the same
//!   origin, compared with `now` at each offer; its `lifetime` is a duration
//!   carried for a report and compared with nothing.
//! - An [`Origin`]'s readings are the bus server's wall clock, carried for a
//!   report and compared with nothing here.
//! - A [`Place`]'s stream is a key and carries no index; the stage sets no
//!   index of it beside the reference's. [`Said::Listen`]'s `after` leaves
//!   under its stream and epoch, so that glue can ask its table before using
//!   it.
//! - An [`Id`], a route, a text and a mark are on no clock.

use std::collections::VecDeque;
use std::fmt;
use std::num::NonZeroU64;
use std::time::Duration;

use audible_end::AudibleEnd;
use brain_codec::{Origin, Reply, TurnRef};
use brenn_stage::{Address, StreamKey, saved};
use wake_claim::Direction;
use wake_policy::{restore_direction, save_direction};

#[cfg(test)]
mod tests;

/// [`Announcements`]' mark in saved bytes.
const ANNOUNCEMENTS_MARK: u32 = u32::from_le_bytes(*b"ann3");

/// How long an announcement stays worth saying.
///
/// **Clocks:** `expires_at` is a reading of the clock of
/// [`Announcements::offer`]'s `now`, from the origin its caller keeps: the
/// announcement is dropped at the first offer at or after it. `lifetime` is
/// the duration the message was given, carried for a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Life {
    pub lifetime: Duration,
    pub expires_at: Duration,
}

impl Life {
    /// Appends the two durations to `put`.
    fn save(self, put: &mut saved::Put<'_>) {
        put.duration(self.lifetime);
        put.duration(self.expires_at);
    }

    /// Reads a [`Life`] [`Life::save`] wrote.
    fn restore(take: &mut saved::Take<'_>) -> Result<Life, saved::Refused> {
        Ok(Life {
            lifetime: take.duration("announcement's lifetime")?,
            expires_at: take.duration("announcement's expiry")?,
        })
    }
}

/// How many announcements wait beyond the one in progress in the ported
/// configuration.
pub const PORTED_WAITING: usize = 4;

/// An announcement's name: a count from 1 in the order the stage took them,
/// for this run of the stage. On no clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Id(NonZeroU64);

impl Id {
    /// The announcement taken `count`th, as a record names it.
    pub fn new(count: NonZeroU64) -> Self {
        Self(count)
    }

    /// The count, from 1.
    pub fn get(self) -> u64 {
        self.0.get()
    }
}

/// Whose a thing asked to be said is. Compared for equality and nothing else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Owner {
    /// A turn's: its reply's speech or a notice.
    Turn(TurnRef),
    /// An announcement's speech.
    Announcement(Id),
}

/// The stage's configuration. Made by [`Config::new`].
///
/// **Clocks:** `quiet_frames` is frames of the playback reference stream's
/// clock; `audible_wait` is a duration on the clock of the readings handed
/// to [`Announcements::offer`] and [`Announcements::voice`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    most_waiting: usize,
    quiet_frames: u64,
    audible_wait: Duration,
}

/// Why [`Config::new`] refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidConfig {
    /// A bound of zero: every announcement taken while one is in progress
    /// would be dropped.
    NoneWaiting,
    /// `quiet_frames` of zero: a request would be settled at the first
    /// inactive block, under the announcement's own last frames.
    QuietFrames,
    /// `audible_wait` of zero: a request would be settled at the reading its
    /// play's fate was told at.
    AudibleWait,
}

impl fmt::Display for InvalidConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoneWaiting => f.write_str("most_waiting is zero"),
            Self::QuietFrames => f.write_str("quiet_frames is zero"),
            Self::AudibleWait => f.write_str("audible_wait is zero"),
        }
    }
}

impl std::error::Error for InvalidConfig {}

impl Config {
    /// At most `most_waiting` announcements wait beyond the one in progress.
    /// A listen request waits until the reference has been inactive for
    /// `quiet_frames` after its play's fate was told, or `audible_wait` after
    /// the reading the fate was told at, whichever is first: the figures a
    /// turn's reply ends under in the turn ledger. Refuses zero of any.
    pub fn new(
        most_waiting: usize,
        quiet_frames: u64,
        audible_wait: Duration,
    ) -> Result<Self, InvalidConfig> {
        if most_waiting == 0 {
            return Err(InvalidConfig::NoneWaiting);
        }
        if quiet_frames == 0 {
            return Err(InvalidConfig::QuietFrames);
        }
        if audible_wait.is_zero() {
            return Err(InvalidConfig::AudibleWait);
        }
        Ok(Self {
            most_waiting,
            quiet_frames,
            audible_wait,
        })
    }
}

/// Where a person was last heard: a stream, one channel of it, and where
/// that channel listens.
///
/// **Clocks:** on no clock. The stream is named by its key; the channel and
/// the direction carry no index.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    /// The stream the person was heard on.
    pub stream: StreamKey,
    /// Which channel of it.
    pub channel: usize,
    /// Where that channel listens.
    pub direction: Direction,
}

/// Why an announcement that asked to listen makes no request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forgone {
    /// The stage has been told of no place a person was heard.
    Nowhere,
    /// The device was [`Engaged`] when the announcement's audio was over: a
    /// person already has it.
    Engaged,
}

/// What the device is doing with a person, as glue reads it off the other
/// stages when it calls [`Announcements::offer`] or
/// [`Announcements::reference`]. The device is engaged when
/// any of the three is true. On no clock: it holds for the call it is handed
/// with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Engaged {
    /// A capture window is open.
    pub listening: bool,
    /// An utterance is settled and the gate's decision on it has not reached
    /// the turn ledger.
    pub deciding: bool,
    /// A turn is open in the turn ledger.
    pub turn: bool,
}

impl Engaged {
    fn any(self) -> bool {
        self.listening || self.deciding || self.turn
    }
}

/// What became of the one thing an announcement asked to be said, reported
/// by whatever synthesises and plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fate {
    /// It was played whole.
    Played,
    /// It was cut off part way.
    Cut,
    /// It never played or never finished: a synthesis that failed, a queue
    /// that refused, an eviction, a stop or a dead stream.
    Lost,
}

/// Why an announcement was taken for nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropReason {
    /// The bound's worth of announcements already wait.
    Backlogged,
}

/// What cut an announcement in progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    /// A wake's cut, by way of glue.
    Wake,
    /// A turn that began.
    Turn,
}

/// How an announcement ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    /// Its play was played whole.
    Played,
    /// Its play was cut off part way.
    Cut,
    /// Its play never played or never finished.
    Lost,
    /// Its speech trims to nothing, and nothing was asked to be said.
    Silent,
    /// It waited past its [`Life`]'s `expires_at` and was never said.
    Expired,
}

impl From<Fate> for How {
    fn from(fate: Fate) -> Self {
        match fate {
            Fate::Played => How::Played,
            Fate::Cut => How::Cut,
            Fate::Lost => How::Lost,
        }
    }
}

/// What the stage says.
#[derive(Debug, Clone, PartialEq)]
pub enum Said {
    /// An announcement taken, whole with every mark, and waiting. `route` is
    /// the route whose announcements channel it was read on.
    Taken {
        announcement: Id,
        route: String,
        reply: Reply,
    },
    /// A body taken for nothing, whole, with the message it came in and its
    /// life; no [`Id`] was minted for it.
    Dropped {
        route: String,
        reply: Reply,
        origin: Origin,
        life: Life,
        reason: DropReason,
    },
    /// `announcement` waited past its life's `expires_at` and is dropped
    /// unsaid, with its body whole, the message it came in and its life;
    /// its [`Said::Ended`] with [`How::Expired`] follows.
    Expired {
        announcement: Id,
        route: String,
        reply: Reply,
        origin: Origin,
        life: Life,
    },
    /// The announcement's moment has come, said before its [`Said::Say`].
    Began { announcement: Id },
    /// For the synthesiser and whatever plays: say `text`, the body's speech
    /// untrimmed, owned by [`Owner::Announcement`] of `announcement`. `db` is
    /// the mark's gain for this speech alone, as asked and unbounded; `None`
    /// where the body asked for none. Answered through
    /// [`Announcements::voice`] by exactly one [`Fate`].
    Say {
        announcement: Id,
        text: String,
        db: Option<f32>,
    },
    /// For whatever plays: everything held of `announcement`'s speech goes.
    /// Its [`Said::Say`] is still answered.
    Cut { announcement: Id },
    /// `announcement` was cut while in progress.
    Interrupted { announcement: Id, by: By },
    /// `announcement` is over and nothing of it is in progress.
    Ended { announcement: Id, how: How },
    /// For utterance capture, by way of glue: listen at `place`, for `route`,
    /// the route `announcement` was read on. Said once, after its
    /// [`Said::Ended`] with [`How::Played`], when its audio is over and the
    /// device is not engaged. `after` is the announcement's audible span on
    /// the reference stream, under its stream and epoch, or `None` where the
    /// reference showed none of it; glue places the window from it as it
    /// places a turn's.
    Listen {
        announcement: Id,
        route: String,
        place: Place,
        after: Option<Address>,
    },
    /// `announcement` asked to listen and no request is made.
    Forgone { announcement: Id, why: Forgone },
}

/// Why an operation was refused. A refusal changes nothing and says nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Misuse {
    /// A fate for an announcement that is not in progress: every
    /// [`Said::Say`] has one answer, and its announcement stays in progress
    /// until the answer comes.
    Unasked,
}

impl fmt::Display for Misuse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Misuse::Unasked => "a fate for an announcement not in progress",
        })
    }
}

impl std::error::Error for Misuse {}

/// One announcement taken and waiting, with the route it was read on.
#[derive(Debug, Clone, PartialEq)]
struct Waiting {
    announcement: Id,
    route: String,
    reply: Reply,
    origin: Origin,
    life: Life,
}

/// The announcement in progress.
#[derive(Debug, Clone, PartialEq)]
struct InProgress {
    announcement: Id,
    /// Cut by a wake or a turn; its [`Said::Say`] is not yet answered.
    interrupted: bool,
    /// Its body carries a `<listen/>` mark.
    listen: bool,
    /// The route it was read on.
    route: String,
    /// Its audio on the reference, counted unsettled.
    end: AudibleEnd,
}

/// A listen request waiting for its announcement's audio to be over.
#[derive(Debug, Clone, PartialEq)]
struct Request {
    announcement: Id,
    route: String,
    /// The announcement's audio on the reference, settled at its fate.
    end: AudibleEnd,
}

/// The state: the configuration, the announcements waiting, oldest first,
/// the one in progress, where a person was last heard and the listen
/// request waiting.
#[derive(Debug, Clone, PartialEq)]
pub struct Announcements {
    config: Config,
    /// The count the last [`Id`] minted carries; 0 before the first.
    minted: u64,
    waiting: VecDeque<Waiting>,
    in_progress: Option<InProgress>,
    place: Option<Place>,
    request: Option<Request>,
}

impl Announcements {
    /// None waiting, none in progress, nowhere heard and no request.
    pub fn new(config: Config) -> Self {
        Self {
            config,
            minted: 0,
            waiting: VecDeque::with_capacity(config.most_waiting),
            in_progress: None,
            place: None,
            request: None,
        }
    }

    /// A person was heard at `place`. Kept in place of any told before, for
    /// the state's life. Says nothing.
    ///
    /// **Clocks:** on no clock; the place is not aged, and no discontinuity
    /// or epoch forgets it.
    pub fn heard(&mut self, place: Place) {
        self.place = Some(place);
    }

    /// Where a person was last heard, as last told by
    /// [`Announcements::heard`] or restored; `None` before either.
    pub fn place(&self) -> Option<Place> {
        self.place
    }

    /// A body read on `route`'s announcements channel, from the message
    /// `origin`, worth saying for `life`. With fewer than the bound waiting,
    /// mints the next [`Id`], says [`Said::Taken`] and keeps it at the end of
    /// those waiting; otherwise says [`Said::Dropped`] with
    /// [`DropReason::Backlogged`] and mints nothing. The one in progress does
    /// not count against the bound. Never says the announcement in this call,
    /// whatever the device is doing.
    ///
    /// **Clocks:** `life`'s `expires_at` is of the clock of `now` on
    /// [`Announcements::offer`].
    pub fn taken(
        &mut self,
        route: &str,
        reply: Reply,
        origin: Origin,
        life: Life,
        said: &mut impl FnMut(Said),
    ) {
        if self.waiting.len() >= self.config.most_waiting {
            said(Said::Dropped {
                route: route.to_owned(),
                reply,
                origin,
                life,
                reason: DropReason::Backlogged,
            });
            return;
        }
        self.minted += 1;
        let announcement = Id(NonZeroU64::new(self.minted).expect("a count from 1"));
        said(Said::Taken {
            announcement,
            route: route.to_owned(),
            reply: reply.clone(),
        });
        self.waiting.push_back(Waiting {
            announcement,
            route: route.to_owned(),
            reply,
            origin,
            life,
        });
    }

    /// Glue's reading of the device, at `now`. First, every waiting
    /// announcement whose life's `expires_at` is at or before `now` is
    /// dropped, oldest first, whatever the device is doing: [`Said::Expired`]
    /// then [`Said::Ended`] with [`How::Expired`]. Then a listen request whose
    /// audio is over at `now` is settled against `engaged`, and nothing comes
    /// up in this call: what it said may open a window `engaged` does not
    /// show. Otherwise, with an announcement in progress, a listen request
    /// waiting, none waiting, or the device [`Engaged`], says nothing more and
    /// changes nothing more. Otherwise the oldest waiting comes up:
    /// [`Said::Began`]; then, where its speech does not
    /// trim to nothing, [`Said::Say`], and it is in progress; where it does,
    /// [`Said::Ended`] with [`How::Silent`], and the next waiting comes up in
    /// the same call, until one is in progress or none waits.
    ///
    /// **Clocks:** `now` is a reading of the clock every reading handed to
    /// the stage is of; it is compared only with the reading a fate was told
    /// at and with each waiting announcement's `expires_at`.
    pub fn offer(&mut self, engaged: Engaged, now: Duration, said: &mut impl FnMut(Said)) {
        let mut index = 0;
        while index < self.waiting.len() {
            if self.waiting[index].life.expires_at > now {
                index += 1;
                continue;
            }
            let Waiting {
                announcement,
                route,
                reply,
                origin,
                life,
            } = self
                .waiting
                .remove(index)
                .expect("an index below the length");
            said(Said::Expired {
                announcement,
                route,
                reply,
                origin,
                life,
            });
            said(Said::Ended {
                announcement,
                how: How::Expired,
            });
        }
        if let Some(request) = &self.request {
            if request.end.over(
                self.config.quiet_frames,
                self.config.audible_wait,
                Some(now),
            ) {
                self.settle(engaged, said);
            }
            return;
        }
        if self.in_progress.is_some() || engaged.any() {
            return;
        }
        while let Some(Waiting {
            announcement,
            route,
            reply,
            ..
        }) = self.waiting.pop_front()
        {
            let db = reply.volume().and_then(|mark| mark.db);
            said(Said::Began { announcement });
            if reply.speech.trim().is_empty() {
                said(Said::Ended {
                    announcement,
                    how: How::Silent,
                });
                continue;
            }
            self.in_progress = Some(InProgress {
                announcement,
                interrupted: false,
                listen: reply.listen(),
                route,
                end: AudibleEnd::new(),
            });
            said(Said::Say {
                announcement,
                text: reply.speech,
                db,
            });
            return;
        }
    }

    /// The turn ledger said a turn started. With an announcement in progress
    /// and not yet interrupted, says [`Said::Cut`] and then
    /// [`Said::Interrupted`] with [`By::Turn`]. Those waiting are not
    /// touched.
    pub fn turn_began(&mut self, said: &mut impl FnMut(Said)) {
        let Some(progress) = self.in_progress.as_mut() else {
            return;
        };
        if progress.interrupted {
            return;
        }
        progress.interrupted = true;
        let announcement = progress.announcement;
        said(Said::Cut { announcement });
        said(Said::Interrupted {
            announcement,
            by: By::Turn,
        });
    }

    /// A wake's cut naming `announcement`, by way of glue, which has already
    /// asked for the cut. For the announcement in progress and not yet
    /// interrupted, says [`Said::Interrupted`] with [`By::Wake`]. Naming any
    /// other, or one already interrupted, changes nothing and says nothing.
    pub fn interrupted(&mut self, announcement: Id, said: &mut impl FnMut(Said)) {
        let Some(progress) = self.in_progress.as_mut() else {
            return;
        };
        if progress.announcement != announcement || progress.interrupted {
            return;
        }
        progress.interrupted = true;
        said(Said::Interrupted {
            announcement,
            by: By::Wake,
        });
    }

    /// What became of `announcement`'s [`Said::Say`], told at `now`. For the
    /// announcement in progress: [`Said::Ended`] with the fate, and nothing
    /// is in progress. An interrupted announcement whose play had already
    /// finished ends [`How::Played`].
    ///
    /// Where its body carries a `<listen/>` mark, the fate is
    /// [`Fate::Played`] and it was not interrupted, it asks to listen: with
    /// no place told, [`Said::Forgone`] with [`Forgone::Nowhere`] follows;
    /// otherwise a listen request waits, its audio settled as of `now`.
    ///
    /// [`Misuse::Unasked`] for any other announcement.
    ///
    /// **Clocks:** `now` is a reading of the clock every reading handed to
    /// the stage is of.
    pub fn voice(
        &mut self,
        announcement: Id,
        fate: Fate,
        now: Duration,
        said: &mut impl FnMut(Said),
    ) -> Result<(), Misuse> {
        let progress = match self.in_progress.take() {
            Some(progress) if progress.announcement == announcement => progress,
            other => {
                self.in_progress = other;
                return Err(Misuse::Unasked);
            }
        };
        said(Said::Ended {
            announcement,
            how: fate.into(),
        });
        if !progress.listen || fate != Fate::Played || progress.interrupted {
            return Ok(());
        }
        if self.place.is_none() {
            said(Said::Forgone {
                announcement,
                why: Forgone::Nowhere,
            });
            return Ok(());
        }
        let mut end = progress.end;
        end.settled_at(now);
        self.request = Some(Request {
            announcement,
            route: progress.route,
            end,
        });
        Ok(())
    }

    /// One block of the playback reference, under its full address,
    /// `active` where the reference carried sound. Counted for the
    /// announcement in progress, unsettled, and for a listen request waiting,
    /// settled; a request whose audio is then over is settled against
    /// `engaged`. With neither, nothing.
    ///
    /// **Clocks:** `at` is of the one reference stream every block handed to
    /// the stage is of, after the last one handed or after
    /// [`Announcements::reference_lost`]. Its length is counted against
    /// [`Config`]'s `quiet_frames`; its span joins the audible span only in
    /// its stream and epoch.
    pub fn reference(
        &mut self,
        at: Address,
        active: bool,
        engaged: Engaged,
        said: &mut impl FnMut(Said),
    ) {
        if let Some(progress) = &mut self.in_progress {
            progress.end.block(at, active, false);
        }
        if let Some(request) = &mut self.request {
            request.end.block(at, active, true);
            if request
                .end
                .over(self.config.quiet_frames, self.config.audible_wait, None)
            {
                self.settle(engaged, said);
            }
        }
    }

    /// A discontinuity of the playback reference: the inactive count of the
    /// announcement in progress and of a listen request waiting starts again.
    /// Their audible spans stand.
    ///
    /// **Clocks:** the next block handed may be of any index, epoch or
    /// stream.
    pub fn reference_lost(&mut self) {
        if let Some(progress) = &mut self.in_progress {
            progress.end.lost();
        }
        if let Some(request) = &mut self.request {
            request.end.lost();
        }
    }

    /// Settles the listen request waiting: [`Said::Forgone`] with
    /// [`Forgone::Engaged`] where the device is engaged, [`Said::Listen`]
    /// otherwise.
    fn settle(&mut self, engaged: Engaged, said: &mut impl FnMut(Said)) {
        let Some(Request {
            announcement,
            route,
            end,
        }) = self.request.take()
        else {
            return;
        };
        if engaged.any() {
            said(Said::Forgone {
                announcement,
                why: Forgone::Engaged,
            });
            return;
        }
        said(Said::Listen {
            announcement,
            route,
            place: self
                .place
                .expect("a listen request waits only with a place told"),
            after: end.span(),
        });
    }

    /// The announcement in progress, if any: from its [`Said::Say`] to its
    /// [`Said::Ended`].
    pub fn in_progress(&self) -> Option<Id> {
        self.in_progress
            .as_ref()
            .map(|progress| progress.announcement)
    }

    /// Appends the state to `put`: the count minted; those waiting, oldest
    /// first, each with its route, its body whole, the message it came in and
    /// its life; the place last told;
    /// the one in progress with whether it was cut, whether it asked to
    /// listen, its route and its audio on the reference; and the listen
    /// request waiting with its route and its audio. The configuration is
    /// not saved.
    ///
    /// **Clocks:** the audible spans name their own stream and epoch; the
    /// inactive counts are frames of the reference stream's clock; a reading
    /// kept is of the clock of `now`, from the origin its caller keeps. The
    /// place is on no clock.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        put.mark(ANNOUNCEMENTS_MARK);
        put.u64(self.minted);
        put.usize(self.waiting.len());
        for waiting in &self.waiting {
            waiting.announcement.save(put);
            put.str(&waiting.route);
            waiting.reply.save(put);
            waiting.origin.save(put);
            waiting.life.save(put);
        }
        put.option(self.place, |put, place| {
            put.stream(place.stream);
            put.usize(place.channel);
            save_direction(put, place.direction);
        });
        put.option(self.in_progress.as_ref(), |put, progress| {
            progress.announcement.save(put);
            put.bool(progress.interrupted);
            put.bool(progress.listen);
            put.str(&progress.route);
            progress.end.save(put);
        });
        put.option(self.request.as_ref(), |put, request| {
            request.announcement.save(put);
            put.str(&request.route);
            request.end.save(put);
        });
    }

    /// Restores a state [`Announcements::save`] saved. Refuses, changing
    /// nothing, another mark, more waiting than the configuration's bound,
    /// an [`Id`] above the count minted, a body [`Reply::restore`] refuses or
    /// an origin [`Origin::restore`] refuses, a
    /// direction or an audible end its reader refuses, a listen request with
    /// no place or beside an announcement in progress, and bytes that end
    /// early.
    ///
    /// **Clocks:** its caller answers for handing it next the reference
    /// stream's blocks continuing where the saved state stood, or
    /// [`Announcements::reference_lost`] first, and readings of the same
    /// clock from the same origin.
    pub fn restore(&mut self, take: &mut saved::Take<'_>) -> Result<(), saved::Refused> {
        let mut ahead = take.clone();
        ahead.mark(ANNOUNCEMENTS_MARK)?;
        let minted = ahead.u64()?;
        let minted_id = |take: &mut saved::Take<'_>| {
            Id::restore(take).and_then(|id| {
                if id.get() <= minted {
                    Ok(id)
                } else {
                    Err(saved::Refused::Value {
                        what: "announcement",
                    })
                }
            })
        };
        let count = ahead.usize("announcements waiting")?;
        if count > self.config.most_waiting {
            return Err(saved::Refused::Value {
                what: "announcements waiting",
            });
        }
        let mut waiting = VecDeque::with_capacity(self.config.most_waiting);
        for _ in 0..count {
            waiting.push_back(Waiting {
                announcement: minted_id(&mut ahead)?,
                route: ahead.str("announcement's route")?.to_owned(),
                reply: Reply::restore(&mut ahead)?,
                origin: Origin::restore(&mut ahead)?,
                life: Life::restore(&mut ahead)?,
            });
        }
        let place = ahead.option("place heard", |take| {
            Ok(Place {
                stream: take.stream()?,
                channel: take.usize("place heard")?,
                direction: restore_direction(take)?,
            })
        })?;
        let in_progress = ahead.option("announcement in progress", |take| {
            Ok(InProgress {
                announcement: minted_id(take)?,
                interrupted: take.bool("announcement's cut")?,
                listen: take.bool("announcement's listen")?,
                route: take.str("announcement's route")?.to_owned(),
                end: AudibleEnd::restore(take)?,
            })
        })?;
        let request = ahead.option("listen request", |take| {
            Ok(Request {
                announcement: minted_id(take)?,
                route: take.str("listen request's route")?.to_owned(),
                end: AudibleEnd::restore(take)?,
            })
        })?;
        if request.is_some() && (place.is_none() || in_progress.is_some()) {
            return Err(saved::Refused::Value {
                what: "listen request",
            });
        }
        *take = ahead;
        self.minted = minted;
        self.waiting = waiting;
        self.in_progress = in_progress;
        self.place = place;
        self.request = request;
        Ok(())
    }
}

impl Id {
    /// Appends the count to `put`. On no clock.
    pub fn save(self, put: &mut saved::Put<'_>) {
        put.u64(self.get());
    }

    /// Reads an [`Id`] [`Id::save`] wrote. Refuses, consuming nothing, a
    /// count of zero and bytes that end early.
    pub fn restore(take: &mut saved::Take<'_>) -> Result<Id, saved::Refused> {
        let mut ahead = take.clone();
        let id = NonZeroU64::new(ahead.u64()?).ok_or(saved::Refused::Value {
            what: "announcement",
        })?;
        *take = ahead;
        Ok(Id(id))
    }
}

impl Owner {
    /// Appends the owner to `put`: a tag, then the turn's token or the
    /// announcement's count. On no clock.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        match self {
            Owner::Turn(turn) => {
                put.u8(0);
                turn.save(put);
            }
            Owner::Announcement(id) => {
                put.u8(1);
                id.save(put);
            }
        }
    }

    /// Reads an owner [`Owner::save`] wrote. Refuses, consuming nothing, a
    /// tag no owner has, a token or count its reader refuses, and bytes that
    /// end early.
    pub fn restore(take: &mut saved::Take<'_>) -> Result<Owner, saved::Refused> {
        let mut ahead = take.clone();
        let owner = match ahead.u8()? {
            0 => Owner::Turn(TurnRef::restore(&mut ahead)?),
            1 => Owner::Announcement(Id::restore(&mut ahead)?),
            _ => return Err(saved::Refused::Value { what: "owner" }),
        };
        *take = ahead;
        Ok(owner)
    }
}
