//! Transcript requests: which utterances' transcripts are asked for, which
//! are forgone, and when a transcript is ready to be decided on.
//!
//! [`Requests`] is one state value. It takes what utterance capture says of
//! an utterance, as glue addresses it, and the answers to the requests it
//! asked, and says a [`Said`]:
//!
//! - capture said an utterance ([`Requests::said`]): transcribe it,
//!   [`Said::Ask`];
//! - its audio could not be lent ([`Requests::unmade`]): the request never
//!   left, and nothing is said of it again;
//! - capture withdrew it ([`Requests::withdrawn`]): the request is no longer
//!   wanted, [`Said::Forgo`];
//! - capture settled it ([`Requests::settled`]): nothing yet, or
//!   [`Said::Ready`] where its transcript is already in hand;
//! - an answer came ([`Requests::answered`]): forgone requests ahead of it
//!   are [`Said::Unanswered`], and the answered one is [`Said::Stale`] where
//!   it was forgone, [`Said::InHand`] where its utterance is not yet
//!   settled, and [`Said::Ready`] where it is.
//!
//! It holds no transcript: a transcript is paired with its utterance and
//! passed on inside the call that brings it. A transcript is decided on in
//! the order capture said the utterances, at most once each.
//!
//! # Requests
//!
//! Each request outstanding is an utterance and one of five states:
//! unsettled, unmade, in hand, settled, forgone. At most one is unsettled,
//! unmade or in hand, and it is the last: capture says one utterance at a
//! time. An unmade request is one whose audio could not be lent, so that it
//! never left: it is asked of nobody and expects no answer. A request lent
//! and then forgone is forgone, whether or not whoever transcribes began it.
//!
//! Answers are taken in the order asked. That order lets a forgone request
//! go unanswered with no memory kept of it: the next answer passes over it.
//! A forgone request with nothing asked after it stays until the next
//! answer. An answer names the oldest request of its address that was lent
//! and has no answer yet; two utterances of one address are therefore
//! answered in the order they were said.
//!
//! # Clocks
//!
//! An address is carried and compared for equality only: no index of one is
//! set beside another's, no stream's clock is asked, and an address of any
//! stream and epoch is taken as it is. Nothing here is on the host's clock.
//! Glue hands the addresses of capture's messages under the epoch each was
//! said in.
//!
//! # Saved state
//!
//! [`Requests::save`] and [`Requests::restore`] carry the requests
//! outstanding, each with its address, its utterance and its state, under
//! `brenn_stage::saved`'s rules. A restore takes an address of any stream;
//! its holder checks the streams through [`Requests::outstanding`].

use std::collections::VecDeque;
use std::fmt;

use brenn_stage::{Address, Addressed};
use utterance_capture::Utterance;

mod saving;

/// What the requests say. Every address is an utterance's, as capture said
/// it, under the epoch it was said in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Said {
    /// For whoever lends the audio: transcribe this utterance.
    Ask(Addressed<Utterance>),
    /// For whoever transcribes: this request, asked and not answered, is no
    /// longer wanted. Its utterance was withdrawn.
    Forgo(Address),
    /// A forgone request passed over by a later request's answer: it will
    /// not be answered.
    Unanswered(Address),
    /// The answer to a forgone request: dropped.
    Stale(Address),
    /// For utterance capture: this utterance, not yet settled, has its
    /// transcript in hand.
    InHand(Addressed<Utterance>),
    /// For the gate: decide on this utterance with the transcript of the
    /// call this is said in.
    Ready(Addressed<Utterance>),
}

/// Why an operation was refused. A refusal changes nothing and says nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Misuse {
    /// An utterance said while the last request is still unsettled, unmade
    /// or in hand: capture says one utterance at a time.
    Unsettled,
    /// A lend's failure, a withdrawal or a settling naming no request that
    /// is unsettled (or, for a withdrawal, unmade; for a settling, unmade or
    /// in hand).
    NotUnsettled,
    /// An answer naming no request that was lent and has no answer yet.
    NotAsked,
    /// An answer to a request with one ahead of it that is not forgone.
    OutOfOrder,
}

impl fmt::Display for Misuse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Misuse::Unsettled => "an utterance said over one not yet settled",
            Misuse::NotUnsettled => "the address names no utterance not yet settled",
            Misuse::NotAsked => "the address names no request awaiting an answer",
            Misuse::OutOfOrder => "an answer out of the order asked",
        })
    }
}

impl std::error::Error for Misuse {}

/// Where a request stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Lent; its utterance may still be withdrawn.
    Unsettled,
    /// Its audio could not be lent: asked of nobody.
    Unmade,
    /// Answered before its utterance settled.
    InHand,
    /// Lent, its utterance settled, no answer yet.
    Settled,
    /// Lent, its utterance withdrawn, no answer yet.
    Forgone,
}

impl State {
    /// Whether the request was lent and has no answer yet.
    fn awaits(self) -> bool {
        matches!(self, State::Unsettled | State::Settled | State::Forgone)
    }

    /// Whether its utterance is not yet settled or withdrawn.
    fn open(self) -> bool {
        matches!(self, State::Unsettled | State::Unmade | State::InHand)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Request {
    utterance: Addressed<Utterance>,
    state: State,
}

/// The requests outstanding, in the order asked. A value its caller owns; a
/// clone continues exactly as the original would. See the crate's
/// **Clocks**.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Requests {
    requests: VecDeque<Request>,
}

impl Requests {
    /// No request outstanding.
    pub const fn new() -> Requests {
        Requests {
            requests: VecDeque::new(),
        }
    }

    /// Capture said `utterance`, under its full address: a request is added,
    /// unsettled, and [`Said::Ask`] is said. [`Misuse::Unsettled`] where the
    /// last request is still unsettled, unmade or in hand.
    pub fn said(
        &mut self,
        utterance: &Addressed<Utterance>,
        said: &mut impl FnMut(Said),
    ) -> Result<(), Misuse> {
        if self.requests.back().is_some_and(|last| last.state.open()) {
            return Err(Misuse::Unsettled);
        }
        self.requests.push_back(Request {
            utterance: *utterance,
            state: State::Unsettled,
        });
        said(Said::Ask(*utterance));
        Ok(())
    }

    /// The audio of the unsettled utterance at `utterance` could not be
    /// lent, so no request left: it becomes unmade, is asked of nobody,
    /// expects no answer, and goes silently when its utterance is withdrawn
    /// or settled. Says nothing. [`Misuse::NotUnsettled`] where the request
    /// at that address is not the unsettled one.
    pub fn unmade(&mut self, utterance: &Address) -> Result<(), Misuse> {
        let last = self.open(utterance, |state| state == State::Unsettled)?;
        last.state = State::Unmade;
        Ok(())
    }

    /// Capture withdrew the utterance at `utterance`. An unsettled request
    /// becomes forgone and [`Said::Forgo`] is said; an unmade one is removed
    /// with nothing said. [`Misuse::NotUnsettled`] otherwise.
    pub fn withdrawn(
        &mut self,
        utterance: &Address,
        said: &mut impl FnMut(Said),
    ) -> Result<(), Misuse> {
        let last = self.open(utterance, |state| {
            matches!(state, State::Unsettled | State::Unmade)
        })?;
        match last.state {
            State::Unsettled => {
                last.state = State::Forgone;
                said(Said::Forgo(*utterance));
            }
            _ => {
                self.requests.pop_back();
            }
        }
        Ok(())
    }

    /// Capture settled the utterance at `utterance`. An unsettled request
    /// becomes settled, with nothing said; an unmade one is removed with
    /// nothing said; one in hand is removed and [`Said::Ready`] is said.
    /// [`Misuse::NotUnsettled`] otherwise.
    pub fn settled(
        &mut self,
        utterance: &Address,
        said: &mut impl FnMut(Said),
    ) -> Result<(), Misuse> {
        let last = self.open(utterance, State::open)?;
        match last.state {
            State::Unsettled => last.state = State::Settled,
            State::InHand => {
                let ready = last.utterance;
                self.requests.pop_back();
                said(Said::Ready(ready));
            }
            _ => {
                self.requests.pop_back();
            }
        }
        Ok(())
    }

    /// A transcript or a failure came for the request at `utterance`. It
    /// answers the oldest request of that address that was lent and has no
    /// answer yet: forgone, unsettled or settled. Every request ahead of it
    /// is forgone; each is removed and said [`Said::Unanswered`], in the
    /// order asked. Then a forgone request is removed and said
    /// [`Said::Stale`], an unsettled one becomes in hand and
    /// [`Said::InHand`] is said, and a settled one is removed and
    /// [`Said::Ready`] is said.
    ///
    /// [`Misuse::NotAsked`] where no such request has the address, an unmade
    /// one and one already in hand included; [`Misuse::OutOfOrder`] where a
    /// request ahead of it is not forgone.
    pub fn answered(
        &mut self,
        utterance: &Address,
        said: &mut impl FnMut(Said),
    ) -> Result<(), Misuse> {
        let at = self
            .requests
            .iter()
            .position(|r| r.state.awaits() && r.utterance.address == *utterance)
            .ok_or(Misuse::NotAsked)?;
        if self
            .requests
            .iter()
            .take(at)
            .any(|r| r.state != State::Forgone)
        {
            return Err(Misuse::OutOfOrder);
        }
        for passed in self.requests.drain(..at) {
            said(Said::Unanswered(passed.utterance.address));
        }
        let answered = self
            .requests
            .front_mut()
            .expect("the request answered is outstanding");
        match answered.state {
            State::Forgone => {
                let address = answered.utterance.address;
                self.requests.pop_front();
                said(Said::Stale(address));
            }
            State::Unsettled => {
                answered.state = State::InHand;
                said(Said::InHand(answered.utterance));
            }
            State::Settled => {
                let ready = answered.utterance;
                self.requests.pop_front();
                said(Said::Ready(ready));
            }
            State::Unmade | State::InHand => unreachable!("an answer finds a request lent"),
        }
        Ok(())
    }

    /// Whether a transcript is wanted and not yet decided on: a request is
    /// unsettled, in hand or settled. Forgone and unmade requests do not
    /// count.
    pub fn pending(&self) -> bool {
        self.requests
            .iter()
            .any(|r| matches!(r.state, State::Unsettled | State::InHand | State::Settled))
    }

    /// The utterance of each request outstanding, in the order asked, under
    /// the address it was said with.
    pub fn outstanding(&self) -> impl Iterator<Item = &Addressed<Utterance>> {
        self.requests.iter().map(|r| &r.utterance)
    }

    /// The last request, where its address is `utterance` and its state is
    /// one `allowed` takes; [`Misuse::NotUnsettled`] otherwise.
    fn open(
        &mut self,
        utterance: &Address,
        allowed: impl FnOnce(State) -> bool,
    ) -> Result<&mut Request, Misuse> {
        match self.requests.back_mut() {
            Some(last) if last.utterance.address == *utterance && allowed(last.state) => Ok(last),
            _ => Err(Misuse::NotUnsettled),
        }
    }
}

#[cfg(test)]
mod tests;
