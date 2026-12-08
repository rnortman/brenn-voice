//! Wake hints: which configured word's phrase, if any, goes to the
//! transcriber with an utterance.
//!
//! [`WakeHints`] is one state value. It is told every wake claim of the
//! configured words ([`WakeHints::claimed`]), and answers for an utterance
//! ([`WakeHints::hint`]) the [`Hint`] its audio is believed to open with, or
//! none. A phrase tells a decoder what words the audio opens with, and is
//! true only of audio that holds one wake word's saying.
//!
//! # The rule
//!
//! An utterance is answered with a hint when all of these hold, and with
//! none otherwise:
//!
//! 1. Its opening is [`Opening::Grant`] and its span starts at or before the
//!    opening's `wake_end`: an utterance of a grant's first window. A listen
//!    window's, a barge's and a window given back after a decline fail it.
//! 2. Exactly one word's latest saying, on the opening's stream and in the
//!    utterance's epoch, holds the opening's `wake_end`: its first claim is
//!    at or before it and its last at or after. That word is the opening
//!    word.
//! 3. No other word was claimed within the contest distance of that saying
//!    while it was the word's latest: the saying is not contested.
//! 4. No other word's latest saying lies within the window of the opening's
//!    `wake_end`, before or after.
//!
//! The hint is the opening word's name and its phrase, as configured.
//!
//! A word's *saying* is its claims' `wake_end`s from a first to a last no
//! more than `saying_frames` after it, on any channel. The *window* is
//! `min(saying_frames, wake_tail_frames + release_frames −
//! claim_lag_frames)`, the subtraction saturating
//! ([`Figures::window_frames`]): `saying_frames`, bounded by the frames after
//! an opening's `wake_end` up to which every claim is in hand when capture
//! says the window's first utterance, which it does no sooner than
//! `wake_tail_frames + release_frames` after that `wake_end`, while a claim is
//! said `claim_lag_frames` after its own. A claim beyond the window is taken
//! as another sound, whenever it is handed in. The *contest distance* is
//! `max(window, ⌈saying_frames / 2⌉)`.
//!
//! A claim counts whatever the wake policy later does with it: a head over
//! its threshold on the opening sound is a second word activated, whether or
//! not the policy acts on it. A command word counts like any other.
//!
//! # What it holds
//!
//! For every [`Figures`] value, under the assumption below:
//!
//! 1. *Never another word's phrase.* [`WakeHints::hint`] never answers with a
//!    word other than the one whose claim the opening's `wake_end` is.
//! 2. *No phrase on a sound two words fired on.* For an utterance of a
//!    grant's first window, no phrase is answered where a second word's claim
//!    with a `wake_end` within the window of the opening's `wake_end` was
//!    handed in before the question.
//!
//! The assumption: claims of one stream are handed in by their `wake_end`s to
//! within the window. A claim is never handed in after one whose `wake_end`
//! is more than the window later. (The first property needs it only to
//! within the contest distance, which is never the smaller.)
//!
//! The first holds because a second word's saying that holds the opening's
//! `wake_end` is at most `saying_frames` long, so one of its ends is within
//! half of `saying_frames` of it, hence within the contest distance; whichever
//! of that end and the opening word's claim was handed in later met the
//! other's entry in its contest step, and marked the second word's entry.
//! A mark stays until its entry is replaced. The second holds because when
//! the later of the two claims is handed in, the other word's latest saying
//! reaches to within the window of it, and the contest step marks the entry
//! that holds, or will hold, the opening's claim; where that entry is
//! replaced before the question, no entry of the opening word holds the
//! opening, and by the first property no other word is answered with.
//!
//! A scorer that says a call's claims channel by channel, chunk by chunk
//! within a channel, and is shown at most one chunk a call, hands them in
//! `wake_end` order exactly. Shown `n` chunks a call, it hands them out of
//! order by at most `n − 1` chunks. A caller that shows longer blocks under
//! figures whose window is below that breaks the assumption, and neither
//! property is then held.
//!
//! # Known limits
//!
//! All on the side of no hint:
//!
//! - the opening word claimed again, more than `saying_frames` after its
//!   saying's first claim, before the utterance is asked about: its entry is
//!   replaced, no entry holds the opening, and none is answered, though the
//!   first saying may have been one word's alone;
//! - an entry keeps its first and last claim and not those between, and a
//!   claim is tested against another word's entry, not against the opening's
//!   `wake_end`: a second word's claim within the contest distance of some
//!   claim of the opening word's saying, and not of the kept claim,
//!   withholds the hint too;
//! - where the window is below half of `saying_frames`, a second word's claim
//!   beyond the window of the opening word's saying and within half of
//!   `saying_frames` of it, in hand at the question, withholds the hint,
//!   though rule 4 would take it as another sound. Handed in after the
//!   question, it cannot: the answer in that band is the opening word's
//!   phrase or none, by when the question is asked, and never another
//!   word's.
//!
//! # Clocks
//!
//! A claim's `wake_end`, an entry's first and last, and an utterance's span
//! and opening `wake_end` are indices of one stream's clock in one epoch; the
//! four figures, the window and the contest distance are frames of that
//! clock. An entry of another stream or epoch than the utterance's is not
//! counted, and a claim contests no entry of another stream or epoch than its
//! own. The opening's stream, the one its claim was scored on, is compared
//! with each entry's; the state compares no clocks, and its caller holds the
//! opening's stream and the utterance's on one clock. One state is for the
//! claims of one stream: handed claims of two, it keeps each word's latest
//! saying whatever its stream, and may then answer none for, or count one
//! word too few on, the stream overwritten. Where frames are missing it
//! does nothing: a loss inside an epoch leaves indices going on, and a new
//! epoch's first claim of a word replaces that word's entry. It reads no
//! frame and no clock.
//!
//! # Allocation
//!
//! [`WakeHints::new`] allocates the names, the phrases and one entry a word,
//! and [`WakeHints::restore`] the entries it reads; [`WakeHints::claimed`]
//! and [`WakeHints::hint`] allocate nothing, and [`WakeHints::save`] nothing
//! beyond what `brenn_stage::saved` states.
//!
//! # Saved state
//!
//! [`WakeHints::save`] and [`WakeHints::restore`] carry each word's entry,
//! by position, under `brenn_stage::saved`'s rules. No name and no figure is
//! saved: the caller answers for restoring into a state built with the same
//! words in the same order and the same figures.

use std::fmt;

use brenn_stage::{Addressed, EpochId, StreamKey};
use transcript::{Phrase, PhraseBuf};
use utterance_capture::{Opening, Utterance};
use wake_claim::WakeClaim;

mod saving;

#[cfg(test)]
mod tests;

/// A configured word and its phrase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Word<'a> {
    /// The word's name: the name its claims carry.
    pub name: &'a str,
    /// What a person says to say the word.
    pub phrase: Phrase<'a>,
}

/// The figures the rule is derived from, each in frames of the clock of the
/// stream the claims are scored on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Figures {
    /// The wake policy's window of one saying: how far apart claims of one
    /// sound can lie.
    pub saying_frames: u64,
    /// Utterance capture's frames after a word's end before a run of speech
    /// ending is more than the word alone.
    pub wake_tail_frames: u64,
    /// Utterance capture's frames of quiet after which a run of speech ends.
    pub release_frames: u64,
    /// The most frames from a claim's `wake_end` to the end of its
    /// envelope's span, which is when its scorer says it.
    pub claim_lag_frames: u64,
}

impl Figures {
    /// The figures of a policy whose window of a saying is `saying_frames`,
    /// of capture's `capture`, and of a scorer whose claims are said
    /// `claim_lag_frames` after their `wake_end`, all frames of the clock of
    /// the stream the claims are scored on.
    pub fn new(
        saying_frames: u64,
        capture: &utterance_capture::Figures,
        claim_lag_frames: u64,
    ) -> Figures {
        Figures {
            saying_frames,
            wake_tail_frames: capture.wake_tail_frames,
            release_frames: capture.release_frames,
            claim_lag_frames,
        }
    }

    /// The window: `min(saying_frames, wake_tail_frames + release_frames −
    /// claim_lag_frames)`, the sum and the subtraction saturating.
    pub fn window_frames(&self) -> u64 {
        let in_hand = self
            .wake_tail_frames
            .saturating_add(self.release_frames)
            .saturating_sub(self.claim_lag_frames);
        self.saying_frames.min(in_hand)
    }

    /// The contest distance: `max(window, ⌈saying_frames / 2⌉)`.
    fn contest_frames(&self) -> u64 {
        self.window_frames().max(self.saying_frames.div_ceil(2))
    }
}

/// Why [`WakeHints::new`] refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalid {
    /// The word at `index` has an empty name.
    EmptyName { index: usize },
    /// The word at `index` names a word an earlier one names.
    DuplicateName { index: usize },
}

impl fmt::Display for Invalid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Invalid::EmptyName { index } => write!(f, "word {index} has an empty name"),
            Invalid::DuplicateName { index } => {
                write!(f, "word {index} names a word an earlier one names")
            }
        }
    }
}

impl std::error::Error for Invalid {}

/// A claim of a word the state was not built with. Refused, changing
/// nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnknownWord;

impl fmt::Display for UnknownWord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a claim of a word the wake hints were not built with")
    }
}

impl std::error::Error for UnknownWord {}

/// What goes to the transcriber with an utterance: the word that opened it
/// and that word's phrase. On no clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hint<'a> {
    /// The word's name.
    pub word: &'a str,
    /// Its phrase, as configured.
    pub phrase: Phrase<'a>,
}

/// One word's latest saying: its first and last claims' `wake_end`s, of one
/// stream in one epoch, `first <= last <= first + saying_frames`, and whether
/// another word was claimed within the contest distance of it while it was
/// the word's latest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    stream: StreamKey,
    epoch: EpochId,
    first: u64,
    last: u64,
    contested: bool,
}

impl Entry {
    /// Whether the entry is of `stream` in `epoch`.
    fn of(&self, stream: StreamKey, epoch: EpochId) -> bool {
        self.stream == stream && self.epoch == epoch
    }

    /// Whether `at` is within `reach` of the entry, saturating.
    fn near(&self, at: u64, reach: u64) -> bool {
        self.first <= at.saturating_add(reach) && self.last.saturating_add(reach) >= at
    }
}

/// The configured words and each one's latest saying. See the [crate
/// documentation](crate).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WakeHints {
    /// `(name, phrase)`, in the order given.
    words: Vec<(String, PhraseBuf)>,
    /// Each word's latest saying, by position.
    entries: Vec<Option<Entry>>,
    figures: Figures,
}

impl WakeHints {
    /// A state for `words`, in the order given, under `figures`. Refuses an
    /// empty name and a name stated twice. Checks nothing of the figures: a
    /// window of zero counts only a second word ending where the opening
    /// word ends.
    pub fn new(words: &[Word<'_>], figures: Figures) -> Result<WakeHints, Invalid> {
        let mut owned: Vec<(String, PhraseBuf)> = Vec::with_capacity(words.len());
        for (index, word) in words.iter().enumerate() {
            if word.name.is_empty() {
                return Err(Invalid::EmptyName { index });
            }
            if owned.iter().any(|(name, _)| name == word.name) {
                return Err(Invalid::DuplicateName { index });
            }
            owned.push((word.name.to_owned(), word.phrase.into()));
        }
        Ok(WakeHints {
            entries: vec![None; owned.len()],
            words: owned,
            figures,
        })
    }

    /// The window of the rule, in frames: [`Figures::window_frames`].
    pub fn window_frames(&self) -> u64 {
        self.figures.window_frames()
    }

    /// Takes a claim of a configured word. Refuses a word the state was not
    /// built with, changing nothing.
    ///
    /// With `e` the claim's `wake_end` and `S` `saying_frames`: the word's
    /// entry, where it has none or one of another stream or epoch, becomes
    /// `e` alone; where `e` is within `S` of the entry's first claim, either
    /// side, it widens to hold `e` if it is then at most `S` long; where `e`
    /// is more than `S` after it, the entry becomes `e` alone; where `e` is
    /// more than `S` before it, nothing changes. Then every other word's
    /// entry of the claim's stream and epoch within the contest distance of
    /// `e` is marked contested, and where there is one so is the claim's
    /// word's own entry, unless `e` was more than `S` before its first. A
    /// mark is never cleared; it goes when its entry is replaced.
    ///
    /// **Clocks:** the claim's `wake_end` is an index of its envelope's
    /// stream's clock in its epoch; nothing else of the envelope is read.
    /// Claims are taken in any order of their indices; what it holds under
    /// which orders is the crate documentation's.
    pub fn claimed(&mut self, claim: &Addressed<WakeClaim<'_>>) -> Result<(), UnknownWord> {
        // TODO(wake-hint-claim-order-unchecked): a claim is taken in any order of
        // its `wake_end`; one handed in further out of order than the crate
        // documentation's assumption allows is not refused, and what that
        // documentation holds is then not held.
        let index = self
            .words
            .iter()
            .position(|(name, _)| name == claim.body.word)
            .ok_or(UnknownWord)?;
        let stream = claim.address.stream;
        let epoch = claim.address.epoch;
        let e = claim.body.wake_end;
        let saying = self.figures.saying_frames;
        let alone = Entry {
            stream,
            epoch,
            first: e,
            last: e,
            contested: false,
        };
        let mut before_held = false;
        let own = &mut self.entries[index];
        match own {
            Some(entry) if entry.of(stream, epoch) => {
                if e > entry.first.saturating_add(saying) {
                    *entry = alone;
                } else if e < entry.first.saturating_sub(saying) {
                    before_held = true;
                } else {
                    let first = entry.first.min(e);
                    let last = entry.last.max(e);
                    if last - first <= saying {
                        entry.first = first;
                        entry.last = last;
                    }
                }
            }
            _ => *own = Some(alone),
        }

        let contest = self.figures.contest_frames();
        let mut met = false;
        for (other, entry) in self.entries.iter_mut().enumerate() {
            if other == index {
                continue;
            }
            if let Some(entry) = entry
                && entry.of(stream, epoch)
                && entry.near(e, contest)
            {
                entry.contested = true;
                met = true;
            }
        }
        if met
            && !before_held
            && let Some(entry) = &mut self.entries[index]
        {
            entry.contested = true;
        }
        Ok(())
    }

    /// The hint for `utterance`, by the rule of the crate documentation, or
    /// `None`. Changes nothing.
    ///
    /// **Clocks:** the utterance's span and its opening's `wake_end` are
    /// indices of the opening's stream's clock in the utterance's epoch;
    /// entries of another stream or epoch are not counted. Its caller holds
    /// the utterance's stream and the opening's on one clock.
    pub fn hint(&self, utterance: &Addressed<Utterance>) -> Option<Hint<'_>> {
        let Opening::Grant {
            stream, wake_end, ..
        } = utterance.body.opening
        else {
            return None;
        };
        if utterance.address.span.start() > wake_end {
            return None;
        }
        let epoch = utterance.address.epoch;
        let window = self.figures.window_frames();
        let mut holder = None;
        for (index, entry) in self.entries.iter().enumerate() {
            let Some(entry) = entry.filter(|entry| entry.of(stream, epoch)) else {
                continue;
            };
            if entry.first <= wake_end && wake_end <= entry.last {
                if holder.is_some() {
                    return None;
                }
                holder = Some((index, entry));
            }
        }
        let (index, entry) = holder?;
        if entry.contested {
            return None;
        }
        let near = self.entries.iter().enumerate().any(|(other, entry)| {
            other != index
                && entry
                    .is_some_and(|entry| entry.of(stream, epoch) && entry.near(wake_end, window))
        });
        if near {
            return None;
        }
        let (word, phrase) = &self.words[index];
        Some(Hint {
            word,
            phrase: phrase.as_phrase(),
        })
    }
}
