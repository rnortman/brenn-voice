//! Barge: whether a wake granted while the device is replying cuts the reply.
//!
//! One state value, [`Barge`], with no I/O. It holds the floor: no reply in
//! progress, or one owner's, with which configured words' phrases that
//! reply's own texts have said. Glue tells it what each reply asks to be said
//! ([`Barge::saying`]) and when the reply is no longer in progress
//! ([`Barge::over`]), and hands it each request the arbiter granted
//! ([`Barge::granted`]). It says, for a grant over a reply in progress, one
//! [`Said`]: [`Said::Cut`], or [`Said::Spared`] with the reason. A grant with
//! no reply in progress says nothing. Its state is `Clone`, and a clone
//! continues exactly as the original.
//!
//! The rule is the wake's: a granted request, of an address or of a command
//! alike, cuts the reply in progress, once per reply, unless the reply's own
//! texts have said the granted word's phrase (the device hearing itself) or a
//! prior says no person is present. It acts on a grant, never on a claim or a
//! request the arbiter has not ruled on.
//!
//! The rule is the same whatever the device does with sound heard over its
//! own playback. Where it is deaf to that sound, the wake policy drops every
//! claim whose word ended while the device sounded, so a grant over a reply
//! in progress is of a word that ended while the device was silent: between
//! two segments, or while the next is being made. Such a grant cuts.
//!
//! A reply here is whatever one owner asked to be said, a turn's answer or
//! speech nobody asked for, such as an announcement. `O` is whatever owns
//! it; Barge compares owners for equality only and names them in what it
//! says.
//!
//! **Saved state.** [`Barge::save`] appends the floor to bytes in
//! `brenn_stage`'s saved layout and [`Barge::restore`] reads it into a state
//! built from the same phrases, which then continues exactly as the saved
//! one would. The owner is written and read by functions the caller hands
//! in.
//!
//! Not a `brenn_stage` stage: it reads no frame and consumes no span. It does
//! no I/O, reads no clock and holds no reference to whatever plays or keeps
//! the turn; it says messages and glue carries them. [`Barge::saying`]
//! allocates, so it is not in the constrained tier.
//!
//! # Clocks
//!
//! Barge reads no index and no time, compares no two addresses and holds
//! none. A message's address is the grant's, unchanged: the request's stream,
//! the epoch of its clock and the span of the claim its source kept. An
//! owner, a phrase, a text and a [`Talker`] prior are on no clock. Nothing is
//! assumed of the order of grants beyond the order they are handed in.

use std::fmt;

use brenn_stage::{Addressed, MessageSink, saved};
use wake_arbiter::Sourced;

#[cfg(test)]
mod tests;

/// [`Barge`]'s mark in saved bytes.
const BARGE_MARK: u32 = u32::from_le_bytes(*b"brg1");

/// The word a person says for one wake word that may be granted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Phrase<'a> {
    /// The wake word: the name its scorer claims it by.
    pub word: &'a str,
    /// What a person says for it, as text (`hey jarvis` for `hey_jarvis`).
    pub phrase: &'a str,
}

/// Whether `phrase` holds a letter or a digit, as [`Config::new`] requires
/// of every phrase.
pub fn holds_a_word(phrase: &str) -> bool {
    phrase.chars().any(char::is_alphanumeric)
}

/// Each grantable word's phrase, normalised. Made by [`Config::new`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// `(word, normalised phrase)`, in the order given.
    words: Vec<(String, String)>,
}

/// Why [`Config::new`] refused. `index` is the offending entry's in the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvalidConfig {
    /// No word.
    NoWords,
    /// A word named by an earlier entry too.
    DuplicateWord { index: usize },
    /// A phrase with no letter or digit: it would match every text, and no
    /// grant would ever cut a reply.
    NoWordInPhrase { index: usize },
}

impl fmt::Display for InvalidConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoWords => write!(f, "no wake word has a phrase"),
            Self::DuplicateWord { index } => {
                write!(f, "phrase {index} names a word an earlier one names")
            }
            Self::NoWordInPhrase { index } => {
                write!(f, "phrase {index} holds no letter or digit")
            }
        }
    }
}

impl std::error::Error for InvalidConfig {}

impl Config {
    /// The phrases of `phrases`, each normalised: lowercased, every run of
    /// characters that are not letters or digits made one space, and a space
    /// at each end. Refuses no word, a word named twice, and a phrase with no
    /// letter or digit.
    pub fn new(phrases: &[Phrase<'_>]) -> Result<Self, InvalidConfig> {
        if phrases.is_empty() {
            return Err(InvalidConfig::NoWords);
        }
        let mut words: Vec<(String, String)> = Vec::with_capacity(phrases.len());
        for (index, phrase) in phrases.iter().enumerate() {
            if words.iter().any(|(word, _)| word == phrase.word) {
                return Err(InvalidConfig::DuplicateWord { index });
            }
            if !holds_a_word(phrase.phrase) {
                return Err(InvalidConfig::NoWordInPhrase { index });
            }
            words.push((phrase.word.to_owned(), normalise_words(phrase.phrase)));
        }
        Ok(Self { words })
    }

    /// Whether `word` has a phrase.
    pub fn knows(&self, word: &str) -> bool {
        self.index_of(word).is_some()
    }

    fn index_of(&self, word: &str) -> Option<usize> {
        self.words.iter().position(|(known, _)| known == word)
    }
}

/// A prior from outside the repository on whether a person is there to be
/// the talker. On no clock: it holds for the grant it is handed with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Talker {
    /// Whether a person is present.
    pub present: bool,
}

/// Why a grant over a reply in progress cut nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spared {
    /// The reply's own texts have said the granted word's phrase: the grant
    /// may be the device hearing itself.
    SaysWord,
    /// The prior says no person is present.
    Nobody,
}

/// What Barge says, each under the full address of the grant it is about.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Said<'r, O> {
    /// The grant `by` interrupts `owner`'s reply.
    Cut {
        /// Whose reply is cut.
        owner: O,
        /// The grant that cut it, whole.
        by: Sourced<'r>,
    },
    /// The grant `by`, over `owner`'s reply in progress, cut nothing.
    Spared {
        /// Whose reply was in progress.
        owner: O,
        /// The grant, whole.
        by: Sourced<'r>,
        /// Why it cut nothing.
        why: Spared,
    },
}

/// [`Barge::granted`] was handed a grant of a word the configuration has no
/// phrase for. Nothing changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnknownWord;

impl fmt::Display for UnknownWord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a grant of a word with no phrase")
    }
}

impl std::error::Error for UnknownWord {}

/// One owner's reply in progress.
#[derive(Clone, Debug, PartialEq)]
struct Floor<O> {
    owner: O,
    /// For each configured word, in order, whether the reply's texts have
    /// said its phrase.
    says: Vec<bool>,
}

/// The state: the configuration and the floor.
#[derive(Clone, Debug, PartialEq)]
pub struct Barge<O> {
    config: Config,
    floor: Option<Floor<O>>,
}

impl<O: Clone + PartialEq> Barge<O> {
    /// No reply in progress.
    pub fn new(config: Config) -> Self {
        Self {
            config,
            floor: None,
        }
    }

    /// The configured words' names, in the order of the configuration: the
    /// order a floor's phrases said are numbered by, and saved by
    /// [`Barge::save`] in. On no clock.
    pub fn words(&self) -> impl ExactSizeIterator<Item = &str> {
        self.config.words.iter().map(|(word, _)| word.as_str())
    }

    /// Something was asked to be said for `owner`; `text` is its words, `None`
    /// for a sound with no text. With no reply in progress, or another
    /// owner's, the floor becomes `owner`'s, with no phrase said and not yet
    /// cut. A text that says a word's phrase, by whole words after the same
    /// normalising as [`Config::new`]'s, marks that word for the rest of
    /// `owner`'s reply. Allocates.
    pub fn saying(&mut self, owner: &O, text: Option<&str>) {
        let fresh = !matches!(&self.floor, Some(floor) if floor.owner == *owner);
        if fresh {
            self.floor = Some(Floor {
                owner: owner.clone(),
                says: vec![false; self.config.words.len()],
            });
        }
        let (Some(text), Some(floor)) = (text, self.floor.as_mut()) else {
            return;
        };
        let words = normalise_words(text);
        for ((_, phrase), says) in self.config.words.iter().zip(floor.says.iter_mut()) {
            if words.contains(phrase.as_str()) {
                *says = true;
            }
        }
    }

    /// `owner`'s reply is no longer in progress. Closes the floor when it is
    /// `owner`'s; otherwise changes nothing.
    pub fn over(&mut self, owner: &O) {
        if matches!(&self.floor, Some(floor) if floor.owner == *owner) {
            self.floor = None;
        }
    }

    /// A request the arbiter granted, of an address or of a command alike.
    /// With no reply in progress, says nothing. With one: [`Said::Spared`]
    /// with [`Spared::Nobody`] when `prior` says no person is present; else
    /// [`Said::Spared`] with [`Spared::SaysWord`] when the reply has said the
    /// granted word's phrase; else [`Said::Cut`], and the floor closes, so
    /// one reply is cut once. What is said is under the grant's address.
    ///
    /// Refuses, changing nothing and saying nothing, a grant of a word the
    /// configuration has no phrase for.
    // TODO(barge-speech-rule): speech over a reply in progress cuts nothing;
    // only a granted wake does.
    pub fn granted<'r>(
        &mut self,
        grant: &Sourced<'r>,
        prior: Option<Talker>,
        said: &mut impl MessageSink<Addressed<Said<'r, O>>>,
    ) -> Result<(), UnknownWord> {
        let word = self
            .config
            .index_of(grant.request.body.claim.word)
            .ok_or(UnknownWord)?;
        let Some(floor) = &self.floor else {
            return Ok(());
        };
        let spared = if prior.is_some_and(|talker| !talker.present) {
            Some(Spared::Nobody)
        } else if floor.says[word] {
            Some(Spared::SaysWord)
        } else {
            None
        };
        let body = match spared {
            Some(why) => Said::Spared {
                owner: floor.owner.clone(),
                by: *grant,
                why,
            },
            None => {
                let owner = floor.owner.clone();
                self.floor = None;
                Said::Cut { owner, by: *grant }
            }
        };
        said.emit(Addressed {
            address: grant.request.address,
            body,
        });
        Ok(())
    }

    /// Appends the floor to `put`: the count of configured words, whether a
    /// reply is in progress, its owner written by `save_owner`, since the
    /// owner's type is the caller's, and for each configured word whether the
    /// reply has said its phrase. The phrases are configuration and are not
    /// saved.
    ///
    /// Clocks: on no clock; Barge holds no index.
    pub fn save(&self, put: &mut saved::Put<'_>, save_owner: impl FnOnce(&O, &mut saved::Put<'_>)) {
        put.mark(BARGE_MARK);
        put.usize(self.config.words.len());
        put.option(self.floor.as_ref(), |put, floor| {
            save_owner(&floor.owner, put);
            for says in &floor.says {
                put.bool(*says);
            }
        });
    }

    /// Restores a floor [`Barge::save`] saved, its owner read by
    /// `restore_owner`. Refuses, changing nothing, another mark, a count of
    /// words other than the configuration's, whether or not a reply was in
    /// progress, an owner `restore_owner` refuses, and bytes that end early.
    /// Whether each word's phrase was said is restored by position in the
    /// configured words' order and no word is saved, so its caller answers for
    /// the floor having been saved under the same words in the same order.
    ///
    /// Clocks: on no clock; grants handed next are taken in the order handed,
    /// as before.
    pub fn restore(
        &mut self,
        take: &mut saved::Take<'_>,
        restore_owner: impl FnOnce(&mut saved::Take<'_>) -> Result<O, saved::Refused>,
    ) -> Result<(), saved::Refused> {
        let mut ahead = take.clone();
        ahead.mark(BARGE_MARK)?;
        let words = self.config.words.len();
        if ahead.usize("words")? != words {
            return Err(saved::Refused::Value { what: "words" });
        }
        let floor = ahead.option("floor", |take| {
            let owner = restore_owner(take)?;
            let says = (0..words)
                .map(|_| take.bool("word said"))
                .collect::<Result<Vec<bool>, _>>()?;
            Ok(Floor { owner, says })
        })?;
        *take = ahead;
        self.floor = floor;
        Ok(())
    }
}

/// `text` reduced to the words in it: lowercased, everything that is not a
/// letter or a digit a separator, runs of separators one space, and a space at
/// each end, so that a phrase is found in a text by whole words.
fn normalise_words(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push(' ');
    let mut gap = true;
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            out.extend(ch.to_lowercase());
            gap = false;
        } else if !gap {
            out.push(' ');
            gap = true;
        }
    }
    if !gap {
        out.push(' ');
    }
    out
}
