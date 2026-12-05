//! Announcements: speech a brain sends that answers no turn, and when it is
//! said.
//!
//! One state value, [`Announcements`], with no I/O. Glue hands it each body
//! read on a route's announcements channel ([`Announcements::taken`]), its
//! reading of what the device is doing with a person at readings of the
//! host's clock ([`Announcements::offer`]), each turn's start
//! ([`Announcements::turn_began`]), each cut of a wake that names an
//! announcement ([`Announcements::interrupted`]), and what became of each
//! thing an announcement asked to be said ([`Announcements::voice`]). It says
//! what follows through a `said` closure: requests for whatever synthesises
//! and plays, and each announcement's lifecycle, for the record and for
//! consumers outside the repository. Its state is `Clone`, and a clone
//! continues exactly as the original.
//!
//! The rule: an announcement taken waits, at most [`Config`]'s bound of them
//! beyond the one in progress, and one more is dropped. The oldest waiting
//! comes up at the first [`Announcements::offer`] that finds none in progress
//! and the device not [`Engaged`]: no capture window open, no settled
//! utterance awaiting its decision, no turn open. One is in progress at a
//! time, across every route. A turn that begins cuts the one in progress, so
//! a turn's reply and an announcement are never in progress together. An
//! announcement cut or lost is over and is not said again; nothing ages one
//! that waits.
//!
//! [`Owner`] names whose a thing asked to be said is, a turn's or an
//! announcement's, for every piece that carries a play from here or from the
//! turn ledger to the loudspeaker.
//!
//! **Saved state.** [`Announcements::save`] appends the state to bytes in
//! `brenn_stage`'s saved layout and [`Announcements::restore`] reads them
//! into a state built from the same bound, which then continues exactly as
//! the saved one would. [`Owner`] and [`Id`], values other states hold, are
//! written and read by their own `save` and `restore`.
//!
//! Not a `brenn_stage` stage: it reads no frame and consumes no span. It
//! reads no clock, mints no randomness and calls nothing. It allocates, and
//! is not in the constrained tier.
//!
//! # Clocks
//!
//! The stage reads no index and no time and is handed none. An [`Id`], a
//! route, a text and a mark are on no clock. [`Announcements::offer`] is
//! called by glue at readings of the host's clock and takes none: the order
//! of the calls it is handed is all the stage knows of time. Nothing is
//! assumed of how far apart two calls are.

use std::collections::VecDeque;
use std::fmt;
use std::num::NonZeroU64;

use brain_codec::{Reply, TurnRef, VolumeMark};
use brenn_stage::saved;

#[cfg(test)]
mod tests;

/// [`Announcements`]' mark in saved bytes.
const ANNOUNCEMENTS_MARK: u32 = u32::from_le_bytes(*b"ann1");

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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    most_waiting: usize,
}

/// Why [`Config::new`] refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidConfig {
    /// A bound of zero: every announcement taken while one is in progress
    /// would be dropped.
    NoneWaiting,
}

impl fmt::Display for InvalidConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoneWaiting => f.write_str("most_waiting is zero"),
        }
    }
}

impl std::error::Error for InvalidConfig {}

impl Config {
    /// At most `most_waiting` announcements wait beyond the one in progress.
    /// Refuses zero.
    pub fn new(most_waiting: usize) -> Result<Self, InvalidConfig> {
        if most_waiting == 0 {
            return Err(InvalidConfig::NoneWaiting);
        }
        Ok(Self { most_waiting })
    }
}

/// What the device is doing with a person, as glue reads it off the other
/// stages when it calls [`Announcements::offer`]. The device is engaged when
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
    /// A body taken for nothing, whole; no [`Id`] was minted for it.
    Dropped {
        route: String,
        reply: Reply,
        reason: DropReason,
    },
    /// The announcement's moment has come. `volume` is its `<volume/>` mark,
    /// for the volume state, said before its [`Said::Say`].
    Began {
        announcement: Id,
        volume: Option<VolumeMark>,
    },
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

/// One announcement taken and waiting.
#[derive(Debug, Clone, PartialEq)]
struct Waiting {
    announcement: Id,
    reply: Reply,
}

/// The announcement in progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct InProgress {
    announcement: Id,
    /// Cut by a wake or a turn; its [`Said::Say`] is not yet answered.
    interrupted: bool,
}

/// The state: the configuration, the announcements waiting, oldest first,
/// and the one in progress.
#[derive(Debug, Clone, PartialEq)]
pub struct Announcements {
    config: Config,
    /// The count the last [`Id`] minted carries; 0 before the first.
    minted: u64,
    waiting: VecDeque<Waiting>,
    in_progress: Option<InProgress>,
}

impl Announcements {
    /// None waiting and none in progress.
    pub fn new(config: Config) -> Self {
        Self {
            config,
            minted: 0,
            waiting: VecDeque::with_capacity(config.most_waiting),
            in_progress: None,
        }
    }

    /// A body read on `route`'s announcements channel. With fewer than the
    /// bound waiting, mints the next [`Id`], says [`Said::Taken`] and keeps
    /// it at the end of those waiting; otherwise says [`Said::Dropped`] with
    /// [`DropReason::Backlogged`] and mints nothing. The one in progress does
    /// not count against the bound. Never says the announcement in this call,
    /// whatever the device is doing.
    pub fn taken(&mut self, route: &str, reply: Reply, said: &mut impl FnMut(Said)) {
        if self.waiting.len() >= self.config.most_waiting {
            said(Said::Dropped {
                route: route.to_owned(),
                reply,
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
            reply,
        });
    }

    /// Glue's reading of the device, at a reading of the host's clock. With
    /// an announcement in progress, or none waiting, or the device
    /// [`Engaged`], says nothing and changes nothing. Otherwise the oldest
    /// waiting comes up: [`Said::Began`] with its volume mark; then, where its
    /// speech does not trim to nothing, [`Said::Say`], and it is in progress;
    /// where it does, [`Said::Ended`] with [`How::Silent`], and the next
    /// waiting comes up in the same call, until one is in progress or none
    /// waits.
    pub fn offer(&mut self, engaged: Engaged, said: &mut impl FnMut(Said)) {
        if self.in_progress.is_some() || engaged.any() {
            return;
        }
        while let Some(Waiting {
            announcement,
            reply,
        }) = self.waiting.pop_front()
        {
            let volume = reply.volume().copied();
            said(Said::Began {
                announcement,
                volume,
            });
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
            });
            said(Said::Say {
                announcement,
                text: reply.speech,
                db: volume.and_then(|mark| mark.db),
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

    /// What became of `announcement`'s [`Said::Say`]. For the announcement in
    /// progress: [`Said::Ended`] with the fate, and nothing is in progress.
    /// An interrupted announcement whose play had already finished ends
    /// [`How::Played`].
    ///
    /// [`Misuse::Unasked`] for any other announcement.
    pub fn voice(
        &mut self,
        announcement: Id,
        fate: Fate,
        said: &mut impl FnMut(Said),
    ) -> Result<(), Misuse> {
        match self.in_progress {
            Some(progress) if progress.announcement == announcement => {
                self.in_progress = None;
                said(Said::Ended {
                    announcement,
                    how: fate.into(),
                });
                Ok(())
            }
            _ => Err(Misuse::Unasked),
        }
    }

    /// The announcement in progress, if any: from its [`Said::Say`] to its
    /// [`Said::Ended`].
    pub fn in_progress(&self) -> Option<Id> {
        self.in_progress.map(|progress| progress.announcement)
    }

    /// Appends the state to `put`: the count minted, those waiting, oldest
    /// first, each with its body whole, and the one in progress with whether
    /// it was cut. The bound is configuration and is not saved.
    ///
    /// Clocks: on no clock; nothing saved is an index or a reading.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        put.mark(ANNOUNCEMENTS_MARK);
        put.u64(self.minted);
        put.usize(self.waiting.len());
        for waiting in &self.waiting {
            waiting.announcement.save(put);
            waiting.reply.save(put);
        }
        put.option(self.in_progress, |put, progress| {
            progress.announcement.save(put);
            put.bool(progress.interrupted);
        });
    }

    /// Restores a state [`Announcements::save`] saved. Refuses, changing
    /// nothing, another mark, more waiting than the configuration's bound,
    /// an [`Id`] above the count minted, a body [`Reply::restore`] refuses,
    /// and bytes that end early.
    ///
    /// Clocks: on no clock; the order of the calls handed next is all it
    /// knows of time, as before.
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
                reply: Reply::restore(&mut ahead)?,
            });
        }
        let in_progress = ahead.option("announcement in progress", |take| {
            Ok(InProgress {
                announcement: minted_id(take)?,
                interrupted: take.bool("announcement's cut")?,
            })
        })?;
        *take = ahead;
        self.minted = minted;
        self.waiting = waiting;
        self.in_progress = in_progress;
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
