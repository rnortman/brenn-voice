//! Barge: whether something heard while the device is replying cuts the
//! reply. Two rules: the wake's and the speech's.
//!
//! One state value, [`Barge`], with no I/O. It holds the floor: no reply in
//! progress, or one owner's, with which configured words' phrases that
//! reply's own texts have said. Glue tells it what each reply asks to be said
//! ([`Barge::saying`]) and when the reply is no longer in progress
//! ([`Barge::over`]), hands it each request the arbiter granted
//! ([`Barge::granted`]), and for the speech rule, the playback statement
//! ([`Barge::playback`]), where a talker over a reply is heard
//! ([`Barge::hears`]), the reply's own `<barge/>` mark ([`Barge::mark`]) and
//! each speech probability scored there ([`Barge::speech`]). It says, for a
//! grant or a sustained run of speech over a reply in progress, one
//! [`Said`]: [`Said::Cut`], or [`Said::Spared`] with the reason. Its state is
//! `Clone`, and a clone continues exactly as the original.
//!
//! **The wake's rule.** A granted request, of an address or of a command
//! alike, cuts the reply in progress, once per reply, unless the reply's own
//! texts have said the granted word's phrase (the device hearing itself) or a
//! prior says no person is present. It acts on a grant, never on a claim or a
//! request the arbiter has not ruled on. It is the same whatever the device
//! does with sound heard over its own playback. Where it is deaf to that
//! sound, the wake policy drops every claim whose word ended while the device
//! sounded, so a grant over a reply in progress is of a word that ended while
//! the device was silent: between two segments, or while the next is being
//! made. Such a grant cuts.
//!
//! **The speech's rule.** Each reply has one value, [`BargeSpeech`]: what
//! sustained speech over it does. It is the reply's own mark where one was
//! told for its owner, and otherwise the configured [`Speech::unmarked`].
//! While a reply's value is [`BargeSpeech::Cut`], the own-playback mode is
//! `Wake` and an ear was told for the reply's owner, [`Barge::ear`] says
//! where speech is wanted. Probabilities at or above [`Sustain::threshold`],
//! consecutive, over each of whose spans the device plays, form a run; a run
//! of [`Sustain::frames`] cuts the reply, once per reply, unless a prior says
//! no person is present. Under `Mute` no reply's value can be `Cut`: the
//! configuration and a mark asking it are refused.
//!
//! **The mark.** A mark governs its owner's reply from when it is told until
//! that reply's floor closes, by [`Barge::over`] or by a cut, and no other
//! reply. It needs no reply in progress: one told before its owner's first
//! [`Barge::saying`] governs once that floor opens. A later mark for the same
//! owner replaces it. [`Barge::hears`] for another owner forgets it. Nothing
//! else forgets it, and nothing carries it to another owner.
//!
//! A reply here is whatever one owner asked to be said, a turn's answer or
//! speech nobody asked for, such as an announcement. `O` is whatever owns
//! it; Barge compares owners for equality only and names them in what it
//! says. `E` is the ear: whatever its caller needs to hear a talker over an
//! owner's reply. Barge reads nothing of it, clones it, and names it in what
//! it says.
//!
//! **Saved state.** [`Barge::save`] appends the floor, the ear, the mark, the
//! run in progress and the playback statement to bytes in `brenn_stage`'s
//! saved layout, and [`Barge::restore`] reads them into a state built from
//! the same phrases, which then continues exactly as the saved one would.
//! The owner and the ear are written and read by functions the caller hands
//! in.
//!
//! Not a `brenn_stage` stage: it consumes no span. It does no I/O, reads no
//! clock and holds no reference to whatever plays or keeps the turn; it says
//! messages and glue carries them. [`Barge::saying`] allocates, so it is not
//! in the constrained tier.
//!
//! # Clocks
//!
//! The wake's rule reads no index and no time. What it says is under the
//! grant's address, unchanged: the request's stream, the epoch of its clock
//! and the span of the claim its source kept. Nothing is assumed of the order
//! of grants beyond the order they are handed in.
//!
//! The speech's rule reads indices of one clock. Every probability and every
//! playback block handed to one state is of streams on one clock, in one
//! epoch, each in order: the blocks are the reference stream's and the
//! probabilities the stream the ear names, and the caller holds that the two
//! share a clock, with its table of clocks. A block that does not continue
//! the last is refused; a probability whose span does not start where the
//! last counted one ended begins a run of its own. Glue tells a
//! discontinuity or a new epoch with [`Barge::lost`]. The run's start and the
//! statement's frames are indices of that clock, and [`Sustain::frames`] is
//! frames of it, a duration only at its nominal rate, which Barge does not
//! read. A frame the statement does not hold is answered as played over, and
//! so is a pause of at most the tail between two active stretches: both are
//! [`own_playback::Sounding`]'s rules. What the speech's rule says is under
//! the run's address: the probability's stream and the epoch it is handed
//! with, and the span from the run's start to the end of the probability
//! that completed it. An owner, a phrase, a text, a mark, an ear and a
//! [`Talker`] prior are on no clock.

use std::fmt;

use brain_codec::{BargeMark, BargeSpeech};
use brenn_stage::{Address, Addressed, Message, MessageSink, Span, SpanError, saved};
use own_playback::{Behind, Mode, Playing, Rule, Sounding};
use speech_probability::SpeechProbability;
use wake_arbiter::Sourced;

#[cfg(test)]
mod tests;

/// [`Barge`]'s mark in saved bytes.
const BARGE_MARK: u32 = u32::from_le_bytes(*b"brg2");

/// Runs of the playback statement a state keeps.
const RUNS: usize = 16;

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

/// The speech rule's two figures.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sustain {
    /// P(speech) at or above which a probability counts: finite, inside
    /// `(0, 1)`.
    pub threshold: f32,
    /// The length of a run of counted probabilities that cuts, in frames of
    /// the clock of the stream speech is scored on, which is the reference
    /// stream's: above zero.
    pub frames: u64,
}

impl Sustain {
    /// The legacy host's figures: 0.60, over eight 512-frame chunks.
    pub const PORTED: Sustain = Sustain {
        threshold: 0.60,
        frames: 4_096,
    };
}

/// The speech rule's configuration.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Speech {
    /// What sustained speech does over a reply that carries no mark.
    pub unmarked: BargeSpeech,
    /// The rule's figures.
    pub sustain: Sustain,
}

/// Why [`Barge::new`] refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvalidSpeech {
    /// A threshold not finite or not inside `(0, 1)`.
    Threshold,
    /// A sustain of no frames.
    ZeroFrames,
    /// `Cut` configured under an own-playback mode of `Mute`, which reads
    /// speech over the device's own playback as silence.
    Deaf,
}

impl fmt::Display for InvalidSpeech {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Threshold => write!(f, "a speech threshold not inside (0, 1)"),
            Self::ZeroFrames => write!(f, "a speech sustain of no frames"),
            Self::Deaf => write!(
                f,
                "speech cuts a reply only where the device hears over its own playback, and the mode is mute"
            ),
        }
    }
}

impl std::error::Error for InvalidSpeech {}

/// A prior from outside the repository on whether a person is there to be
/// the talker. On no clock: it holds for the grant or the probability it is
/// handed with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Talker {
    /// Whether a person is present.
    pub present: bool,
}

/// Why something over a reply in progress cut nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spared {
    /// The reply's own texts have said the granted word's phrase: the grant
    /// may be the device hearing itself. The wake's rule's alone.
    SaysWord,
    /// The prior says no person is present.
    Nobody,
}

/// What cut or was spared.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum By<'r, E> {
    /// A grant, whole.
    Wake(Sourced<'r>),
    /// A sustained run of speech, heard at this ear.
    Speech(E),
}

/// What Barge says, each under the full address of what it is about: a
/// grant's, or a run of speech's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Said<'r, O, E> {
    /// `by` interrupts `owner`'s reply.
    Cut {
        /// Whose reply is cut.
        owner: O,
        /// What cut it.
        by: By<'r, E>,
    },
    /// `by`, over `owner`'s reply in progress, cut nothing.
    Spared {
        /// Whose reply was in progress.
        owner: O,
        /// What was heard.
        by: By<'r, E>,
        /// Why it cut nothing.
        why: Spared,
    },
}

/// Why a mark was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// `Cut` asked under an own-playback mode of `Mute`.
    Deaf,
}

/// What Barge says of a mark it was told. On no clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Marked<O> {
    /// `owner`'s reply is governed by `speech` from now.
    Set {
        /// Whose reply.
        owner: O,
        /// Its value from now.
        speech: BargeSpeech,
    },
    /// The mark was refused and nothing changed.
    Refused {
        /// Whose reply carried it.
        owner: O,
        /// The value it asked.
        asked: BargeSpeech,
        /// Why it was refused.
        why: Refusal,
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

/// Why [`Barge::speech`] refused. A refusal changes nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpeechError {
    /// A probability that is not finite or not in `[0, 1]`.
    Probability,
    /// A probability whose span ends past the playback statement's end, or
    /// with no block handed since the state was made or told
    /// [`Barge::lost`].
    PlaybackBehind(Behind),
}

impl fmt::Display for SpeechError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Probability => write!(
                f,
                "a speech probability that is not finite or not in [0, 1]"
            ),
            Self::PlaybackBehind(behind) => write!(f, "a speech probability that {behind}"),
        }
    }
}

impl std::error::Error for SpeechError {}

/// One owner's reply in progress.
#[derive(Clone, Debug, PartialEq)]
struct Floor<O> {
    owner: O,
    /// For each configured word, in order, whether the reply's texts have
    /// said its phrase.
    says: Vec<bool>,
}

/// A run of counted probabilities: frames `start..end` of the scored
/// stream's clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Run {
    start: u64,
    end: u64,
}

/// The state: the configuration, the floor, the ear, the mark, the run in
/// progress and the playback statement.
#[derive(Clone, Debug, PartialEq)]
pub struct Barge<O, E> {
    config: Config,
    own: Rule,
    speech: Speech,
    floor: Option<Floor<O>>,
    /// Where a talker over this owner's reply is heard.
    ear: Option<(O, E)>,
    /// This owner's reply carries a mark of this value.
    mark: Option<(O, BargeSpeech)>,
    run: Option<Run>,
    sounding: Sounding<RUNS>,
}

impl<O: Clone + PartialEq, E: Clone> Barge<O, E> {
    /// No reply in progress, no ear, no mark and nothing stated. Refuses a
    /// threshold not finite or not inside `(0, 1)`, a sustain of no frames,
    /// and `unmarked` of `Cut` under a rule whose mode is `Mute`.
    pub fn new(config: Config, own: Rule, speech: Speech) -> Result<Self, InvalidSpeech> {
        let threshold = speech.sustain.threshold;
        if !(threshold.is_finite() && threshold > 0.0 && threshold < 1.0) {
            return Err(InvalidSpeech::Threshold);
        }
        if speech.sustain.frames == 0 {
            return Err(InvalidSpeech::ZeroFrames);
        }
        if speech.unmarked == BargeSpeech::Cut && own.mode() == Mode::Mute {
            return Err(InvalidSpeech::Deaf);
        }
        Ok(Self {
            config,
            own,
            speech,
            floor: None,
            ear: None,
            mark: None,
            run: None,
            sounding: Sounding::new(),
        })
    }

    /// The configured words' names, in the order of the configuration: the
    /// order a floor's phrases said are numbered by, and saved by
    /// [`Barge::save`] in. On no clock.
    pub fn words(&self) -> impl ExactSizeIterator<Item = &str> {
        self.config.words.iter().map(|(word, _)| word.as_str())
    }

    /// Something was asked to be said for `owner`; `text` is its words, `None`
    /// for a sound with no text. With no reply in progress, or another
    /// owner's, the floor becomes `owner`'s, with no phrase said, not yet cut
    /// and no run of speech in progress. A text that says a word's phrase, by
    /// whole words after the same normalising as [`Config::new`]'s, marks
    /// that word for the rest of `owner`'s reply. Allocates.
    pub fn saying(&mut self, owner: &O, text: Option<&str>) {
        let fresh = !matches!(&self.floor, Some(floor) if floor.owner == *owner);
        if fresh {
            self.floor = Some(Floor {
                owner: owner.clone(),
                says: vec![false; self.config.words.len()],
            });
            self.run = None;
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
    /// `owner`'s, and forgets the run in progress then; forgets the ear and
    /// the mark when they are `owner`'s, whether or not its floor was open.
    /// Otherwise changes nothing.
    pub fn over(&mut self, owner: &O) {
        if matches!(&self.floor, Some(floor) if floor.owner == *owner) {
            self.floor = None;
            self.run = None;
        }
        self.forget_owner(owner);
    }

    /// A talker over `owner`'s reply is heard at `ear`. Kept in place of any
    /// told before; a mark held for another owner is forgotten, and so is a
    /// run in progress. Forgotten when `owner`'s floor closes, by
    /// [`Barge::over`] or by a cut. On no clock.
    pub fn hears(&mut self, owner: &O, ear: E) {
        if self
            .mark
            .as_ref()
            .is_some_and(|(marked, _)| marked != owner)
        {
            self.mark = None;
        }
        self.ear = Some((owner.clone(), ear));
        self.run = None;
    }

    /// `owner`'s reply carries `mark`. Says once: [`Marked::Set`], and the
    /// mark held is `owner`'s with that value, in place of any held before;
    /// or, for `Cut` under `Mute`, [`Marked::Refused`] and nothing changes.
    /// A mark of `Off` forgets a run in progress. Needs no reply in progress:
    /// the mark waits for its owner's floor. On no clock.
    pub fn mark(&mut self, owner: &O, mark: &BargeMark, said: &mut impl MessageSink<Marked<O>>) {
        if mark.speech == BargeSpeech::Cut && self.own.mode() == Mode::Mute {
            said.emit(Marked::Refused {
                owner: owner.clone(),
                asked: mark.speech,
                why: Refusal::Deaf,
            });
            return;
        }
        self.mark = Some((owner.clone(), mark.speech));
        if mark.speech == BargeSpeech::Off {
            self.run = None;
        }
        said.emit(Marked::Set {
            owner: owner.clone(),
            speech: mark.speech,
        });
    }

    /// With a reply in progress, its value: the mark's where the mark held is
    /// the floor's owner's, and otherwise the configured `unmarked`. `None`
    /// with no reply in progress. On no clock.
    pub fn speech_over(&self) -> Option<BargeSpeech> {
        let floor = self.floor.as_ref()?;
        Some(match &self.mark {
            Some((owner, speech)) if *owner == floor.owner => *speech,
            _ => self.speech.unmarked,
        })
    }

    /// Where speech is wanted from now: `Some` while a reply is in progress
    /// whose value ([`Barge::speech_over`]) is `Cut`, the mode is `Wake`, and
    /// an ear was told for its owner. Glue scores speech there and hands every
    /// probability it scores to [`Barge::speech`]. On no clock.
    pub fn ear(&self) -> Option<&E> {
        let floor = self.floor.as_ref()?;
        if self.own.mode() != Mode::Wake || self.speech_over() != Some(BargeSpeech::Cut) {
            return None;
        }
        match &self.ear {
            Some((owner, ear)) if *owner == floor.owner => Some(ear),
            _ => None,
        }
    }

    /// Takes one block of the playback statement, stamped with the reference
    /// stream and the block's span, whether or not a reply is in progress.
    /// Refuses, changing nothing, a block that does not continue the last.
    /// Says nothing.
    pub fn playback(&mut self, block: Message<Playing>) -> Result<(), SpanError> {
        self.sounding.block(&self.own, block)
    }

    /// A discontinuity or a new epoch. The playback statement and a run in
    /// progress are forgotten; the floor, the ear and the mark stand, and the
    /// next block anchors the statement.
    pub fn lost(&mut self) {
        self.sounding.lost();
        self.run = None;
    }

    /// A request the arbiter granted, of an address or of a command alike.
    /// With no reply in progress, says nothing. With one: [`Said::Spared`]
    /// with [`Spared::Nobody`] when `prior` says no person is present; else
    /// [`Said::Spared`] with [`Spared::SaysWord`] when the reply has said the
    /// granted word's phrase; else [`Said::Cut`], and the floor closes, so
    /// one reply is cut once. What is said is under the grant's address, by
    /// [`By::Wake`].
    ///
    /// Refuses, changing nothing and saying nothing, a grant of a word the
    /// configuration has no phrase for.
    pub fn granted<'r>(
        &mut self,
        grant: &Sourced<'r>,
        prior: Option<Talker>,
        said: &mut impl MessageSink<Addressed<Said<'r, O, E>>>,
    ) -> Result<(), UnknownWord> {
        let word = self
            .config
            .index_of(grant.request.body.claim.word)
            .ok_or(UnknownWord)?;
        let Some(floor) = &self.floor else {
            return Ok(());
        };
        let by = By::Wake(*grant);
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
                by,
                why,
            },
            None => Said::Cut {
                owner: self.cut(),
                by,
            },
        };
        said.emit(Addressed {
            address: grant.request.address,
            body,
        });
        Ok(())
    }

    /// One speech probability scored at the ear, under its full address. In
    /// this order:
    ///
    /// 1. one not finite or outside `[0, 1]` is refused
    ///    ([`SpeechError::Probability`]);
    /// 2. where [`Barge::ear`] is `None`, nothing is said and a run in
    ///    progress is forgotten;
    /// 3. a span that ends past the playback statement's end, or with no
    ///    block handed, is refused ([`SpeechError::PlaybackBehind`]);
    /// 4. it counts when it is at or above the threshold and the device plays
    ///    in some frame of its span, by [`Sounding::plays_in`]. One that does
    ///    not count forgets the run. One that counts extends the run where its
    ///    span starts where the run's last ended, and otherwise begins a run
    ///    at its span;
    /// 5. when the run's length reaches the sustain: with a `prior` that says
    ///    nobody is present, [`Said::Spared`] with [`Spared::Nobody`] and the
    ///    run is forgotten; otherwise [`Said::Cut`], and the floor closes, so
    ///    one reply is cut once. Either is by [`By::Speech`] naming the ear,
    ///    under the run's address: the probability's stream and epoch, and
    ///    the span from the run's start to this span's end.
    ///
    /// A refusal changes nothing.
    pub fn speech<'r>(
        &mut self,
        probability: &Addressed<SpeechProbability>,
        prior: Option<Talker>,
        said: &mut impl MessageSink<Addressed<Said<'r, O, E>>>,
    ) -> Result<(), SpeechError> {
        let p = probability.body.p;
        if !(0.0..=1.0).contains(&p) {
            return Err(SpeechError::Probability);
        }
        let Some(ear) = self.ear().cloned() else {
            self.run = None;
            return Ok(());
        };
        let span = probability.address.span;
        self.sounding
            .reaches(span.end())
            .map_err(SpeechError::PlaybackBehind)?;
        if p < self.speech.sustain.threshold || !self.sounding.plays_in(span) {
            self.run = None;
            return Ok(());
        }
        let run = match self.run {
            Some(run) if run.end == span.start() => Run {
                start: run.start,
                end: span.end(),
            },
            _ => Run {
                start: span.start(),
                end: span.end(),
            },
        };
        if run.end - run.start < self.speech.sustain.frames {
            self.run = Some(run);
            return Ok(());
        }
        self.run = None;
        let address = Address {
            span: Span::new(run.start, run.end).expect("a run ends at or after its start"),
            ..probability.address
        };
        let by = By::Speech(ear);
        let body = if prior.is_some_and(|talker| !talker.present) {
            let owner = self
                .floor
                .as_ref()
                .expect("an ear needs a floor")
                .owner
                .clone();
            Said::Spared {
                owner,
                by,
                why: Spared::Nobody,
            }
        } else {
            Said::Cut {
                owner: self.cut(),
                by,
            }
        };
        said.emit(Addressed { address, body });
        Ok(())
    }

    /// Appends the state to `put`: the count of configured words; whether a
    /// reply is in progress, its owner and for each configured word whether
    /// the reply has said its phrase; the ear with its owner; the mark with
    /// its owner; the run in progress; and the playback statement. Owners are
    /// written by `save_owner` and the ear by `save_ear`, since their types
    /// are the caller's. The phrases, the own-playback rule and the speech
    /// rule's configuration are not saved.
    ///
    /// Clocks: the run's frames and the statement's are of the clock of the
    /// stream speech is scored on, in the epoch of the blocks and
    /// probabilities handed; the bytes name neither.
    pub fn save(
        &self,
        put: &mut saved::Put<'_>,
        save_owner: impl Fn(&O, &mut saved::Put<'_>),
        save_ear: impl FnOnce(&E, &mut saved::Put<'_>),
    ) {
        put.mark(BARGE_MARK);
        put.usize(self.config.words.len());
        put.option(self.floor.as_ref(), |put, floor| {
            save_owner(&floor.owner, put);
            for says in &floor.says {
                put.bool(*says);
            }
        });
        put.option(self.ear.as_ref(), |put, (owner, ear)| {
            save_owner(owner, put);
            save_ear(ear, put);
        });
        put.option(self.mark.as_ref(), |put, (owner, speech)| {
            save_owner(owner, put);
            speech.save(put);
        });
        put.option(self.run, |put, run| {
            put.u64(run.start);
            put.u64(run.end);
        });
        self.sounding.save(put);
    }

    /// Restores a state [`Barge::save`] saved, owners read by
    /// `restore_owner` and the ear by `restore_ear`. Refuses, changing
    /// nothing, another mark, a count of words other than the
    /// configuration's, an owner or an ear the functions refuse, a saved mark
    /// of `Cut` into a state built under `Mute`, a run that ends before it
    /// starts, a statement [`Sounding::restore`] refuses, and bytes that end
    /// early. Whether each word's phrase was said is restored by position in
    /// the configured words' order and no word is saved, so its caller
    /// answers for the floor having been saved under the same words in the
    /// same order.
    ///
    /// Clocks: its caller answers for handing it next the block of the same
    /// reference stream, in the same epoch, that starts where the saved
    /// statement was stated through, or for stating [`Barge::lost`] first;
    /// grants are taken in the order handed, as before.
    pub fn restore(
        &mut self,
        take: &mut saved::Take<'_>,
        restore_owner: impl Fn(&mut saved::Take<'_>) -> Result<O, saved::Refused>,
        restore_ear: impl FnOnce(&mut saved::Take<'_>) -> Result<E, saved::Refused>,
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
        let ear = ahead.option("ear", |take| {
            let owner = restore_owner(take)?;
            Ok((owner, restore_ear(take)?))
        })?;
        let mark = ahead.option("barge mark", |take| {
            let owner = restore_owner(take)?;
            Ok((owner, BargeSpeech::restore(take)?))
        })?;
        if mark
            .as_ref()
            .is_some_and(|(_, speech)| *speech == BargeSpeech::Cut && self.own.mode() == Mode::Mute)
        {
            return Err(saved::Refused::Value { what: "barge mark" });
        }
        let run = ahead.option("speech run", |take| {
            let start = take.u64()?;
            let end = take.u64()?;
            if end < start {
                return Err(saved::Refused::Value { what: "speech run" });
            }
            Ok(Run { start, end })
        })?;
        let mut sounding = Sounding::new();
        sounding.restore(&mut ahead)?;
        *take = ahead;
        self.floor = floor;
        self.ear = ear;
        self.mark = mark;
        self.run = run;
        self.sounding = sounding;
        Ok(())
    }

    /// Closes the floor for a cut and forgets what was its owner's: the ear,
    /// the mark and the run. Returns the owner.
    fn cut(&mut self) -> O {
        let owner = self.floor.take().expect("a cut needs a floor").owner;
        self.run = None;
        self.forget_owner(&owner);
        owner
    }

    fn forget_owner(&mut self, owner: &O) {
        if self.ear.as_ref().is_some_and(|(heard, _)| heard == owner) {
            self.ear = None;
        }
        if self
            .mark
            .as_ref()
            .is_some_and(|(marked, _)| marked == owner)
        {
            self.mark = None;
        }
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
