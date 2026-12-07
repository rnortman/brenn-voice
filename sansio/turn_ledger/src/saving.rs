//! The ledger's state saved to bytes and restored from them, by the rules of
//! `brenn_stage::saved`.

use std::time::Duration;

use brain_codec::{Interrupted, Level, TurnRef};
use brenn_stage::{Addressed, saved};
use utterance_capture::Utterance;

use crate::{Answer, Awaited, Estimate, Ledger, Phase, Play, ReplyState, Turn};

/// [`Ledger`]'s mark in saved bytes.
pub(crate) const LEDGER_MARK: u32 = u32::from_le_bytes(*b"ldg2");

impl Ledger {
    /// Appends the ledger's state to `put`: the count of turns minted, the
    /// utterance held, the open turn whole (its token, route and utterance,
    /// the utterance's level, where its brain's part stands, every thing it asked with what was
    /// heard of it, the play running, where its reply stands, its
    /// interruption, its audible span, its quiet count and when it was done),
    /// and the estimate waiting. The configuration and the reference rate are
    /// not saved.
    ///
    /// **Clocks:** the readings saved (a turn's deadline and the start of its
    /// wait, a play's length, when a turn was done, when an estimate's wait
    /// began) are of the clock of `now`, from the origin its caller keeps.
    /// The addresses saved name their own streams and epochs: the held and
    /// open utterances' those they were heard on, a play's last block and a
    /// turn's audible span the reference stream's. The quiet count and what
    /// was heard of each play are frames of the reference stream's clock.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        put.mark(LEDGER_MARK);
        put.u64(self.minted);
        put.option(self.held.as_ref(), save_addressed);
        put.option(self.open.as_ref(), |put, turn| turn.save(put));
        put.option(self.estimate.as_ref(), |put, estimate| {
            put.str(&estimate.route);
            estimate.interrupted.save(put);
            put.option(estimate.since, saved::Put::duration);
        });
    }

    /// Restores a state [`Ledger::save`] saved into a ledger built from the
    /// configuration it is to continue under. Refuses, changing nothing,
    /// another mark, a value no ledger holds (an open turn that has settled
    /// more than it asked or played more than it settled, a running play it
    /// never asked, a tag no value has, a reading's nanoseconds of a second or
    /// more, a token, route or utterance its reader refuses, a level holding
    /// a number that is not finite or a source no level has, text that is
    /// not UTF-8) and bytes that end early.
    ///
    /// **Clocks:** its caller answers for handing it next readings of the
    /// same clock from the same origin, the reference stream's blocks
    /// continuing where the saved state stood or [`Ledger::reference_lost`]
    /// first, and the decisions and settles of the utterances capture says
    /// after those the saved ledger took.
    pub fn restore(&mut self, take: &mut saved::Take<'_>) -> Result<(), saved::Refused> {
        let mut ahead = take.clone();
        ahead.mark(LEDGER_MARK)?;
        let minted = ahead.u64()?;
        let held = ahead.option("held utterance", restore_addressed)?;
        let open = ahead.option("open turn", Turn::restore)?;
        let estimate = ahead.option("estimate", |take| {
            Ok(Estimate {
                route: take.str("estimate's route")?.to_owned(),
                interrupted: Interrupted::restore(take)?,
                since: take.option("estimate's wait", restore_reading)?,
            })
        })?;
        self.minted = minted;
        self.held = held;
        self.open = open;
        self.estimate = estimate;
        *take = ahead;
        Ok(())
    }
}

impl Turn {
    fn save(&self, put: &mut saved::Put<'_>) {
        self.token.save(put);
        put.str(&self.route);
        save_addressed(put, &self.utterance);
        put.option(self.level.as_ref(), |put, level| level.save(put));
        match self.phase {
            Phase::Awaiting {
                deadline,
                since,
                segments,
            } => {
                put.u8(0);
                put.duration(deadline);
                put.duration(since);
                put.u32(segments);
            }
            Phase::Answered(answer) => {
                put.u8(1);
                save_answer(put, answer);
            }
        }
        put.u32(self.settled);
        put.u32(self.played);
        put.usize(self.plays.len());
        for play in &self.plays {
            play.save(put);
        }
        put.option(self.running, saved::Put::usize);
        put.u8(match self.progress {
            ReplyState::Unasked => 0,
            ReplyState::InProgress => 1,
            ReplyState::Over => 2,
        });
        put.u8(match self.interrupted {
            None => 0,
            Some(Awaited(false)) => 1,
            Some(Awaited(true)) => 2,
        });
        put.option(self.audible, saved::Put::address);
        put.u64(self.quiet);
        put.option(self.done_at, saved::Put::duration);
    }

    fn restore(take: &mut saved::Take<'_>) -> Result<Turn, saved::Refused> {
        let refused = |what| saved::Refused::Value { what };
        let token = TurnRef::restore(take)?;
        let route = take.str("turn's route")?.to_owned();
        let utterance = restore_addressed(take)?;
        let level = take.option("turn's level", Level::restore)?;
        let phase = match take.u8()? {
            0 => Phase::Awaiting {
                deadline: restore_reading(take)?,
                since: restore_reading(take)?,
                segments: take.u32()?,
            },
            1 => Phase::Answered(restore_answer(take)?),
            _ => return Err(refused("turn's phase")),
        };
        let settled = take.u32()?;
        let played = take.u32()?;
        let count = take.usize("play count")?;
        if count > take.left() || u32::try_from(count).is_err() {
            return Err(refused("play count"));
        }
        let mut plays = Vec::with_capacity(count);
        for _ in 0..count {
            plays.push(Play::restore(take)?);
        }
        if settled as usize > count || played > settled {
            return Err(refused("plays settled"));
        }
        let running = take.option("play running", |take| take.usize("play running"))?;
        if running.is_some_and(|running| running >= count) {
            return Err(refused("play running"));
        }
        let progress = match take.u8()? {
            0 => ReplyState::Unasked,
            1 => ReplyState::InProgress,
            2 => ReplyState::Over,
            _ => return Err(refused("reply's progress")),
        };
        let interrupted = match take.u8()? {
            0 => None,
            1 => Some(Awaited(false)),
            2 => Some(Awaited(true)),
            _ => return Err(refused("interruption")),
        };
        let audible = take.option("audible span", saved::Take::address)?;
        let quiet = take.u64()?;
        let done_at = take.option("turn done", restore_reading)?;
        Ok(Turn {
            token,
            route,
            utterance,
            level,
            phase,
            settled,
            played,
            plays,
            running,
            progress,
            interrupted,
            audible,
            quiet,
            done_at,
        })
    }
}

impl Play {
    fn save(&self, put: &mut saved::Put<'_>) {
        put.option(self.text.as_deref(), saved::Put::str);
        put.option(self.length, saved::Put::duration);
        put.u64(self.heard);
        put.option(self.last, saved::Put::address);
        put.bool(self.whole);
    }

    fn restore(take: &mut saved::Take<'_>) -> Result<Play, saved::Refused> {
        Ok(Play {
            text: take.option("play's text", |take| {
                take.str("play's text").map(str::to_owned)
            })?,
            length: take.option("play's length", restore_reading)?,
            heard: take.u64()?,
            last: take.option("play's last block", saved::Take::address)?,
            whole: take.bool("play whole")?,
        })
    }
}

fn save_answer(put: &mut saved::Put<'_>, answer: Answer) {
    match answer {
        Answer::Final { listen } => {
            put.u8(0);
            put.bool(listen);
        }
        Answer::Capped => put.u8(1),
        Answer::Untranscribed => put.u8(2),
        Answer::Unsent => put.u8(3),
        Answer::Unanswered { waited } => {
            put.u8(4);
            put.duration(waited);
        }
        Answer::Unfinished { waited } => {
            put.u8(5);
            put.duration(waited);
        }
        Answer::Interrupted => put.u8(6),
    }
}

fn restore_answer(take: &mut saved::Take<'_>) -> Result<Answer, saved::Refused> {
    Ok(match take.u8()? {
        0 => Answer::Final {
            listen: take.bool("answer's listen")?,
        },
        1 => Answer::Capped,
        2 => Answer::Untranscribed,
        3 => Answer::Unsent,
        4 => Answer::Unanswered {
            waited: restore_reading(take)?,
        },
        5 => Answer::Unfinished {
            waited: restore_reading(take)?,
        },
        6 => Answer::Interrupted,
        _ => return Err(saved::Refused::Value { what: "answer" }),
    })
}

/// An utterance under its full address: the address, then the body.
fn save_addressed(put: &mut saved::Put<'_>, utterance: &Addressed<Utterance>) {
    put.address(utterance.address);
    utterance.body.save(put);
}

fn restore_addressed(take: &mut saved::Take<'_>) -> Result<Addressed<Utterance>, saved::Refused> {
    let address = take.address()?;
    let body = Utterance::restore(take)?;
    Ok(Addressed { address, body })
}

/// A reading of the clock of `now`, refusing nanoseconds not below a second.
fn restore_reading(take: &mut saved::Take<'_>) -> Result<Duration, saved::Refused> {
    take.duration("reading")
}
