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
//! - capture withdrew it with its answer held: the answer is dropped,
//!   [`Said::Dropped`];
//! - capture settled it ([`Requests::settled`]): nothing is said; where its
//!   answer is held the request is due;
//! - an answer came ([`Requests::answered`]): forgone requests ahead of it
//!   are [`Said::Unanswered`], and the answered one is [`Said::Stale`] where
//!   it was forgone, held and [`Said::InHand`] where its utterance is not
//!   yet settled, and held and due, with nothing said, where it is;
//! - a decision is asked for ([`Requests::due`]): the oldest request due is
//!   removed, [`Said::Ready`] is said, and its utterance and answer are
//!   handed back.
//!
//! An answer that comes before its utterance is settled is held, cloned
//! from what [`Requests::answered`] was lent, until capture settles or
//! withdraws the utterance: speculation saves the service's answer time and
//! does not end the wait. Decisions are taken in the order capture said the
//! utterances, at most once each.
//!
//! # Requests
//!
//! Each request outstanding is an utterance and one of six states:
//! unsettled, unmade, in hand, settled, forgone, due. In hand and due hold
//! the answer. At most one is unsettled, unmade or in hand, and it is the
//! last: capture says one utterance at a time. Every request ahead of one
//! in hand or due is due. An unmade request is one whose audio could not be
//! lent, so that it never left: it is asked of nobody and expects no
//! answer. A request lent and then forgone is forgone, whether or not
//! whoever transcribes began it. A due request has its answer and its
//! utterance's settling and waits only to be taken.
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
//! stream and epoch is taken as it is. Nothing here is on the host's clock,
//! and an answer is on no clock. Glue hands the addresses of capture's
//! messages under the epoch each was said in. [`Requests::due`] is asked by
//! whoever has a reading of the host's clock to decide with; the requests
//! are handed none.
//!
//! # Saved state
//!
//! [`Requests::save`] and [`Requests::restore`] carry the requests
//! outstanding, each with its address, its utterance, its state and the
//! answer it holds, under `brenn_stage::saved`'s rules. A restore takes an
//! address of any stream; its holder checks the streams through
//! [`Requests::outstanding`].

use std::collections::VecDeque;
use std::fmt;

use brenn_stage::{Address, Addressed};
use transcript::{Failure, Transcript};
use utterance_capture::Utterance;

mod saving;

/// What answered a request: the transcript, or why there is none.
pub type Answer = Result<Transcript, Failure>;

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
    /// The answer came before this utterance settled: it is held until
    /// capture settles or withdraws the utterance.
    InHand(Addressed<Utterance>),
    /// The answer held for this utterance, since withdrawn: dropped.
    Dropped(Address),
    /// For the gate: decide on this utterance with the answer handed back
    /// beside this.
    Ready(Addressed<Utterance>),
}

/// Why an operation was refused. A refusal changes nothing and says nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Misuse {
    /// An utterance said while the last request is still unsettled, unmade
    /// or in hand: capture says one utterance at a time.
    Unsettled,
    /// A lend's failure naming no request that is unsettled, or a
    /// withdrawal or a settling naming none that is unsettled, unmade or in
    /// hand.
    NotUnsettled,
    /// An answer naming no request that was lent and has no answer yet.
    NotAsked,
    /// An answer to a request with one ahead of it that is neither forgone
    /// nor due.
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
    /// Answered before its utterance settled; the answer is held.
    InHand,
    /// Lent, its utterance settled, no answer yet.
    Settled,
    /// Lent, its utterance withdrawn, no answer yet.
    Forgone,
    /// Answered and settled; the answer is held until it is taken.
    Due,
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

    /// Whether the request holds its answer.
    fn holds(self) -> bool {
        matches!(self, State::InHand | State::Due)
    }
}

/// A request: its utterance, its state, and the answer it holds, present
/// exactly where the state is in hand or due.
#[derive(Clone, Debug, PartialEq)]
struct Request {
    utterance: Addressed<Utterance>,
    state: State,
    answer: Option<Answer>,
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
            answer: None,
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
    /// with nothing said; one in hand is removed, its answer dropped, and
    /// [`Said::Dropped`] is said, with no [`Said::Forgo`]: it was answered,
    /// and whoever transcribes has nothing left to skip.
    /// [`Misuse::NotUnsettled`] otherwise.
    pub fn withdrawn(
        &mut self,
        utterance: &Address,
        said: &mut impl FnMut(Said),
    ) -> Result<(), Misuse> {
        let last = self.open(utterance, State::open)?;
        match last.state {
            State::Unsettled => {
                last.state = State::Forgone;
                said(Said::Forgo(*utterance));
            }
            State::InHand => {
                self.requests.pop_back();
                said(Said::Dropped(*utterance));
            }
            _ => {
                self.requests.pop_back();
            }
        }
        Ok(())
    }

    /// Capture settled the utterance at `utterance`. An unsettled request
    /// becomes settled; an unmade one is removed; one in hand becomes due.
    /// Says nothing: a due request's [`Said::Ready`] is said when
    /// [`Requests::due`] takes it. [`Misuse::NotUnsettled`] otherwise.
    pub fn settled(&mut self, utterance: &Address) -> Result<(), Misuse> {
        let last = self.open(utterance, State::open)?;
        match last.state {
            State::Unsettled => last.state = State::Settled,
            State::InHand => last.state = State::Due,
            _ => {
                self.requests.pop_back();
            }
        }
        Ok(())
    }

    /// `answer` came for the request at `utterance`. It answers the oldest
    /// request of that address that was lent and has no answer yet:
    /// forgone, unsettled or settled. Every request ahead of it is forgone
    /// or due; the forgone are removed and said [`Said::Unanswered`], in the
    /// order asked, and the due are left where they are. Then a forgone
    /// request is removed and said [`Said::Stale`], its answer not kept; an
    /// unsettled one becomes in hand, holding a clone of the answer, and
    /// [`Said::InHand`] is said; a settled one becomes due, holding a clone
    /// of the answer, with nothing said.
    ///
    /// [`Misuse::NotAsked`] where no such request has the address, an unmade
    /// one and one already answered included; [`Misuse::OutOfOrder`] where a
    /// request ahead of it is neither forgone nor due.
    pub fn answered(
        &mut self,
        utterance: &Address,
        answer: Result<&Transcript, &Failure>,
        said: &mut impl FnMut(Said),
    ) -> Result<(), Misuse> {
        let mut at = self
            .requests
            .iter()
            .position(|r| r.state.awaits() && r.utterance.address == *utterance)
            .ok_or(Misuse::NotAsked)?;
        if self
            .requests
            .iter()
            .take(at)
            .any(|r| !matches!(r.state, State::Forgone | State::Due))
        {
            return Err(Misuse::OutOfOrder);
        }
        let mut i = 0;
        while i < at {
            if self.requests[i].state == State::Forgone {
                let passed = self.requests.remove(i).expect("a request ahead");
                said(Said::Unanswered(passed.utterance.address));
                at -= 1;
            } else {
                i += 1;
            }
        }
        let held = || Some(answer.cloned().map_err(Failure::clone));
        let answered = &mut self.requests[at];
        match answered.state {
            State::Forgone => {
                let address = answered.utterance.address;
                self.requests.remove(at);
                said(Said::Stale(address));
            }
            State::Unsettled => {
                answered.state = State::InHand;
                answered.answer = held();
                said(Said::InHand(answered.utterance));
            }
            State::Settled => {
                answered.state = State::Due;
                answered.answer = held();
            }
            State::Unmade | State::InHand | State::Due => {
                unreachable!("an answer finds a request lent and unanswered")
            }
        }
        Ok(())
    }

    /// The oldest request whose decision is due, removed, with its answer;
    /// [`Said::Ready`] is said of it. `None`, saying and changing nothing,
    /// where the first request outstanding is not due. A due request is
    /// never behind one that is not, so taking from the front takes every
    /// due request in the order capture said the utterances.
    pub fn due(&mut self, said: &mut impl FnMut(Said)) -> Option<(Addressed<Utterance>, Answer)> {
        if !self.has_due() {
            return None;
        }
        let taken = self.requests.pop_front().expect("the first request");
        said(Said::Ready(taken.utterance));
        Some((
            taken.utterance,
            taken.answer.expect("a due request holds its answer"),
        ))
    }

    /// Whether [`Requests::due`] would take a request: the first request
    /// outstanding is due.
    pub fn has_due(&self) -> bool {
        self.requests
            .front()
            .is_some_and(|first| first.state == State::Due)
    }

    /// Whether a transcript is wanted and not yet decided on: a request is
    /// unsettled, in hand, settled or due. Forgone and unmade requests do
    /// not count.
    pub fn pending(&self) -> bool {
        self.requests.iter().any(|r| {
            matches!(
                r.state,
                State::Unsettled | State::InHand | State::Settled | State::Due
            )
        })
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
