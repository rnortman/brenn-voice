use brenn_stage::{Address, EpochId, Span, StreamKey};
use own_playback::{Figures, PORTED_TAIL_FRAMES};
use wake_arbiter::SourceId;
use wake_claim::{Direction, WakeClaim};
use wake_policy::{Meaning, WakeRequest};

use super::*;

/// The ear, in these tests: a channel number.
type Ear = u8;

fn rule(mode: Mode) -> Rule {
    Rule::new(Figures {
        mode,
        tail_frames: PORTED_TAIL_FRAMES,
    })
    .unwrap()
}

fn speech_of(unmarked: BargeSpeech) -> Speech {
    Speech {
        unmarked,
        sustain: Sustain::PORTED,
    }
}

fn barge_of(mode: Mode, unmarked: BargeSpeech) -> Barge<u32, Ear> {
    Barge::new(config(), rule(mode), speech_of(unmarked)).unwrap()
}

const JARVIS: Phrase<'static> = Phrase {
    word: "hey_jarvis",
    phrase: "hey jarvis",
};
const REACHY: Phrase<'static> = Phrase {
    word: "hey_reachy",
    phrase: "Hey, Reachy!",
};

fn config() -> Config {
    Config::new(&[JARVIS, REACHY]).unwrap()
}

fn barge() -> Barge<u32, Ear> {
    barge_of(Mode::Wake, BargeSpeech::Off)
}

fn grant_of(word: &'static str, meaning: Meaning<'static>, wake_end: u64) -> Sourced<'static> {
    Sourced {
        source: SourceId(2),
        request: Addressed {
            address: Address {
                stream: StreamKey(4),
                epoch: EpochId(0x5eed),
                span: Span::new(wake_end - 1_000, wake_end).unwrap(),
            },
            body: WakeRequest {
                claim: WakeClaim {
                    word,
                    channel: 1,
                    score: 0.9,
                    level: 1e-4,
                    direction: Direction::FixedBeam { angle: 0.5 },
                    wake_end,
                },
                meaning,
                claims: 3,
            },
        },
    }
}

fn grant(word: &'static str, wake_end: u64) -> Sourced<'static> {
    grant_of(word, Meaning::Address { route: "assistant" }, wake_end)
}

type Heard = Vec<Addressed<Said<'static, u32, Ear>>>;

fn granted(barge: &mut Barge<u32, Ear>, grant: Sourced<'static>, prior: Option<Talker>) -> Heard {
    let mut said = Vec::new();
    barge.granted(&grant, prior, &mut |m| said.push(m)).unwrap();
    said
}

fn cut(owner: u32, by: Sourced<'static>) -> Addressed<Said<'static, u32, Ear>> {
    Addressed {
        address: by.request.address,
        body: Said::Cut {
            owner,
            by: By::Wake(by),
        },
    }
}

fn spared(owner: u32, by: Sourced<'static>, why: Spared) -> Addressed<Said<'static, u32, Ear>> {
    Addressed {
        address: by.request.address,
        body: Said::Spared {
            owner,
            by: By::Wake(by),
            why,
        },
    }
}

/// A grant while a reply is in progress cuts it, under the grant's address,
/// naming the reply's owner.
#[test]
fn a_wake_over_an_interruptible_reply_cuts_it() {
    let mut barge = barge();
    barge.saying(&7, Some("The weather today is mild."));

    let by = grant("hey_jarvis", 4_096);
    assert_eq!(granted(&mut barge, by, None), vec![cut(7, by)]);
}

/// The reply says the wake phrase itself: a grant over it is the device
/// hearing its own words, and cuts nothing.
#[test]
fn a_wake_over_a_reply_that_says_the_phrase_cuts_nothing() {
    let mut barge = barge();
    barge.saying(&7, Some("Say hey Jarvis whenever you need me."));

    let by = grant("hey_jarvis", 4_096);
    assert_eq!(
        granted(&mut barge, by, None),
        vec![spared(7, by, Spared::SaysWord)]
    );
    let other = grant("hey_reachy", 5_120);
    assert_eq!(
        granted(&mut barge, other, None),
        vec![cut(7, other)],
        "the mark is the word's whose phrase was said, and no other's"
    );
}

/// One cut per reply, and nothing cut with no reply in progress.
#[test]
fn a_wake_cuts_once_per_reply_and_never_into_silence() {
    let mut barge = barge();
    barge.saying(&7, Some("A long answer."));

    let first = grant("hey_jarvis", 1_024);
    assert_eq!(granted(&mut barge, first, None), vec![cut(7, first)]);
    assert!(
        granted(&mut barge, grant("hey_jarvis", 2_048), None).is_empty(),
        "one cut per reply"
    );

    barge.saying(&8, Some("Another answer."));
    barge.over(&8);
    assert!(
        granted(&mut barge, grant("hey_jarvis", 3_072), None).is_empty(),
        "no reply in progress, nothing to cut"
    );
}

/// Another owner's first saying is a fresh floor: a latch that fired on the
/// last reply never suppresses the cut on the next, and a mark never carries
/// across.
#[test]
fn a_turn_less_report_is_always_a_fresh_floor() {
    let mut barge = barge();
    barge.saying(&7, Some("Hey Jarvis is my name."));
    let spare = grant("hey_jarvis", 1_024);
    assert_eq!(
        granted(&mut barge, spare, None),
        vec![spared(7, spare, Spared::SaysWord)]
    );

    barge.saying(&8, Some("Something else."));
    let first = grant("hey_jarvis", 2_048);
    assert_eq!(
        granted(&mut barge, first, None),
        vec![cut(8, first)],
        "the next reply says nothing the last one said"
    );

    barge.saying(&9, None);
    let second = grant("hey_jarvis", 3_072);
    assert_eq!(
        granted(&mut barge, second, None),
        vec![cut(9, second)],
        "the next reply is its own to cut"
    );
}

/// Once any text of a reply has said the phrase, the reply stays marked for
/// every later text of its owner, until another owner's reply takes over.
#[test]
fn a_turn_that_says_the_phrase_stays_marked_across_its_clips() {
    let mut barge = barge();
    barge.saying(&42, Some("First part."));
    let unmarked = grant("hey_jarvis", 1_024);
    let mut probe = barge.clone();
    assert_eq!(granted(&mut probe, unmarked, None), vec![cut(42, unmarked)]);

    barge.saying(&42, Some("You can say hey jarvis."));
    barge.saying(&42, Some("Third part."));
    let marked = grant("hey_jarvis", 2_048);
    assert_eq!(
        granted(&mut barge.clone(), marked, None),
        vec![spared(42, marked, Spared::SaysWord)]
    );

    barge.saying(&43, Some("A new turn."));
    assert_eq!(granted(&mut barge, marked, None), vec![cut(43, marked)]);
}

/// A reply's texts need not be asked one straight after the other; the mark
/// belongs to the owner's reply, so it holds for a text asked after a pause,
/// up to the reply's end.
#[test]
fn a_turn_stays_marked_across_a_silence_between_its_clips() {
    let mut barge = barge();
    barge.saying(&42, Some("Hey Jarvis, I said."));
    let early = grant("hey_jarvis", 1_024);
    assert_eq!(
        granted(&mut barge, early, None),
        vec![spared(42, early, Spared::SaysWord)]
    );
    barge.saying(&42, Some("And then more."));
    let late = grant("hey_jarvis", 90_000);
    assert_eq!(
        granted(&mut barge, late, None),
        vec![spared(42, late, Spared::SaysWord)]
    );

    barge.over(&42);
    barge.saying(&42, Some("And then more."));
    let after = grant("hey_jarvis", 120_000);
    assert_eq!(
        granted(&mut barge, after, None),
        vec![cut(42, after)],
        "a reply over is a reply over, even of the same owner"
    );
}

/// Words, not characters: casing, punctuation and spacing differ freely
/// between a configured phrase and the text to be said, and none of that is
/// audible. The boundary is a whole word.
#[test]
fn a_reply_says_the_phrase_by_its_words() {
    for (text, says) in [
        ("Hey Reachy, I am listening.", true),
        ("hey reachy", true),
        ("You said \"hey — reachy\"?", true),
        ("HEY  REACHY.", true),
        ("Hey, reaching for it.", false),
        ("They hey reachyness", false),
        ("Reachy, hey.", false),
        ("Nothing of the sort.", false),
    ] {
        let mut barge = barge();
        barge.saying(&1, Some(text));
        let by = grant("hey_reachy", 4_096);
        let expected = if says {
            spared(1, by, Spared::SaysWord)
        } else {
            cut(1, by)
        };
        assert_eq!(granted(&mut barge, by, None), vec![expected], "{text:?}");
    }
}

/// Only a text's words are known: a sound with no text marks nothing, and
/// leaves the wake free to cut.
#[test]
fn only_a_text_body_against_a_configured_phrase_is_marked() {
    let mut barge = barge();
    barge.saying(&1, None);
    let by = grant("hey_jarvis", 4_096);
    assert_eq!(granted(&mut barge.clone(), by, None), vec![cut(1, by)]);

    barge.saying(&1, Some("Hey Jarvis, yes."));
    assert_eq!(
        granted(&mut barge, by, None),
        vec![spared(1, by, Spared::SaysWord)]
    );
}

#[test]
fn a_prior_of_nobody_present_spares_and_leaves_the_floor_open() {
    let mut barge = barge();
    barge.saying(&7, Some("Hey Jarvis is said here."));
    let by = grant("hey_jarvis", 4_096);
    assert_eq!(
        granted(&mut barge, by, Some(Talker { present: false })),
        vec![spared(7, by, Spared::Nobody)],
        "nobody there is said before the reply's own words"
    );

    let other = grant("hey_reachy", 5_120);
    assert_eq!(
        granted(&mut barge, other, Some(Talker { present: false })),
        vec![spared(7, other, Spared::Nobody)]
    );
    assert_eq!(
        granted(&mut barge, other, Some(Talker { present: true })),
        vec![cut(7, other)],
        "a sparing does not close the floor, and a person present cuts"
    );
}

#[test]
fn a_commands_grant_cuts_as_an_address_does() {
    let mut barge = barge();
    barge.saying(&7, Some("Playing the news."));
    let by = grant_of("hey_jarvis", Meaning::Command, 4_096);
    assert_eq!(granted(&mut barge, by, None), vec![cut(7, by)]);
}

#[test]
fn a_grant_of_a_word_with_no_phrase_is_refused_and_changes_nothing() {
    let mut barge = barge();
    barge.saying(&7, Some("A reply."));
    let before = barge.clone();
    let mut said: Heard = Vec::new();
    assert_eq!(
        barge.granted(&grant("alexa", 4_096), None, &mut |m| said.push(m)),
        Err(UnknownWord)
    );
    assert!(said.is_empty());
    assert_eq!(barge, before);

    let mut idle = super::tests::barge();
    assert_eq!(
        idle.granted(&grant("alexa", 4_096), None, &mut |m| said.push(m)),
        Err(UnknownWord),
        "refused with no reply in progress too"
    );
}

#[test]
fn over_of_another_owner_changes_nothing() {
    let mut barge = barge();
    barge.saying(&7, Some("A reply."));
    barge.over(&8);
    let by = grant("hey_jarvis", 4_096);
    assert_eq!(granted(&mut barge, by, None), vec![cut(7, by)]);
}

#[test]
fn config_refuses_no_words_a_word_twice_and_a_phrase_with_no_word() {
    assert_eq!(Config::new(&[]), Err(InvalidConfig::NoWords));
    assert_eq!(
        Config::new(&[
            JARVIS,
            Phrase {
                word: "hey_jarvis",
                phrase: "jarvis"
            }
        ]),
        Err(InvalidConfig::DuplicateWord { index: 1 })
    );
    for phrase in ["", "---", " , ! "] {
        assert_eq!(
            Config::new(&[
                REACHY,
                Phrase {
                    word: "hey_jarvis",
                    phrase
                }
            ]),
            Err(InvalidConfig::NoWordInPhrase { index: 1 }),
            "{phrase:?}"
        );
        assert!(!holds_a_word(phrase), "{phrase:?}");
    }
    assert!(holds_a_word("hey jarvis"));
    let config = config();
    assert!(config.knows("hey_jarvis"));
    assert!(config.knows("hey_reachy"));
    assert!(!config.knows("alexa"));
}

#[test]
fn a_clone_continues_as_the_original() {
    let mut barge = barge();
    barge.saying(&7, Some("Hey Reachy, here."));
    let mut clone = barge.clone();
    for step in [
        grant("hey_reachy", 1_024),
        grant("hey_jarvis", 2_048),
        grant("hey_jarvis", 3_072),
    ] {
        assert_eq!(
            granted(&mut barge, step, None),
            granted(&mut clone, step, None)
        );
    }
    barge.saying(&8, Some("x"));
    clone.saying(&8, Some("x"));
    assert_eq!(barge, clone);
}

fn save_owner(owner: &u32, put: &mut saved::Put<'_>) {
    put.u32(*owner);
}

fn restore_owner(take: &mut saved::Take<'_>) -> Result<u32, saved::Refused> {
    take.u32()
}

fn save_ear(ear: &Ear, put: &mut saved::Put<'_>) {
    put.u8(*ear);
}

fn restore_ear(take: &mut saved::Take<'_>) -> Result<Ear, saved::Refused> {
    take.u8()
}

fn saved_bytes(barge: &Barge<u32, Ear>) -> Vec<u8> {
    let mut bytes = Vec::new();
    barge.save(&mut saved::Put::new(&mut bytes), save_owner, save_ear);
    bytes
}

fn restore_into(into: &mut Barge<u32, Ear>, bytes: &[u8]) -> Result<(), saved::Refused> {
    let mut take = saved::Take::new(bytes);
    into.restore(&mut take, restore_owner, restore_ear)?;
    take.finish()
}

/// Restores `bytes` into `into`, which must refuse them, consuming nothing
/// and changing nothing; the refusal.
fn refused_into(into: &mut Barge<u32, Ear>, bytes: &[u8]) -> saved::Refused {
    let before = into.clone();
    let mut take = saved::Take::new(bytes);
    let refusal = into
        .restore(&mut take, restore_owner, restore_ear)
        .unwrap_err();
    assert_eq!(take.left(), bytes.len());
    assert_eq!(*into, before);
    refusal
}

/// Owner 7's reply, which has said Jarvis's phrase, saved; the restored
/// state spares Jarvis, cuts at Reachy and then hears nothing more.
#[test]
fn a_restored_floor_continues_as_the_saved_one() {
    for floor in [true, false] {
        let mut original = barge();
        if floor {
            original.saying(&7, Some("Say hey Jarvis."));
        }
        let bytes = saved_bytes(&original);
        let mut restored = barge();
        restore_into(&mut restored, &bytes).unwrap();
        assert_eq!(restored, original);
        assert_eq!(saved_bytes(&restored), bytes);

        for barge in [&mut original, &mut restored] {
            barge.saying(&7, Some("More words."));
        }
        for by in [
            grant("hey_jarvis", 2_048),
            grant("hey_reachy", 3_072),
            grant("hey_reachy", 4_096),
        ] {
            assert_eq!(
                granted(&mut restored, by, None),
                granted(&mut original, by, None)
            );
        }
    }
}

#[test]
fn a_floor_refused_changes_nothing() {
    let mut saying = barge();
    saying.saying(&7, Some("Say hey Jarvis."));
    let bytes = saved_bytes(&saying);
    let refused = |into: &mut Barge<u32, Ear>, bytes: &[u8]| refused_into(into, bytes);

    let mut one_word = Barge::<u32, Ear>::new(
        Config::new(&[JARVIS]).unwrap(),
        rule(Mode::Wake),
        speech_of(BargeSpeech::Off),
    )
    .unwrap();
    one_word.saying(&3, None);
    assert_eq!(
        refused(&mut one_word, &bytes),
        saved::Refused::Value { what: "words" }
    );
    // With no reply in progress the count is refused too.
    assert_eq!(
        refused(&mut one_word, &saved_bytes(&barge())),
        saved::Refused::Value { what: "words" }
    );
    let by = grant("hey_jarvis", 1_024);
    assert_eq!(granted(&mut one_word, by, None), vec![cut(3, by)]);

    let mut fresh = barge();
    let mut wrong = bytes.clone();
    wrong[0] ^= 1;
    assert!(matches!(
        refused(&mut fresh, &wrong),
        saved::Refused::Mark { .. }
    ));
    assert!(matches!(
        refused(&mut fresh, &bytes[..bytes.len() - 1]),
        saved::Refused::Short { .. }
    ));
    let mut take = saved::Take::new(&bytes);
    assert_eq!(
        fresh.restore(
            &mut take,
            |_| Err(saved::Refused::Value { what: "owner" }),
            restore_ear
        ),
        Err(saved::Refused::Value { what: "owner" })
    );
    assert_eq!(fresh, barge());
}

#[test]
fn the_words_are_given_in_the_configuration_s_order() {
    assert_eq!(
        barge().words().collect::<Vec<_>>(),
        [JARVIS.word, REACHY.word]
    );
    let swapped = Barge::<u32, Ear>::new(
        Config::new(&[REACHY, JARVIS]).unwrap(),
        rule(Mode::Wake),
        speech_of(BargeSpeech::Off),
    )
    .unwrap();
    assert_eq!(
        swapped.words().collect::<Vec<_>>(),
        [REACHY.word, JARVIS.word]
    );
}

// The speech rule.

/// The reference stream the playback statement is of.
const REFERENCE: StreamKey = StreamKey(1);
/// The stream speech is scored on, on the reference's clock.
const BEAMS: StreamKey = StreamKey(2);
const EPOCH: EpochId = EpochId(0xe90c);
/// One speech probability's frames.
const CHUNK: u64 = 512;
/// The ear every test hears at.
const EAR: Ear = 3;

/// States frames `start..end` of the reference as playing or not.
fn play(barge: &mut Barge<u32, Ear>, start: u64, end: u64, active: bool) {
    barge
        .playback(Message {
            stream: REFERENCE,
            span: Span::new(start, end).unwrap(),
            body: Playing { active },
        })
        .unwrap();
}

fn probability(start: u64, p: f32) -> Addressed<SpeechProbability> {
    Addressed {
        address: Address {
            stream: BEAMS,
            epoch: EPOCH,
            span: Span::new(start, start + CHUNK).unwrap(),
        },
        body: SpeechProbability { p },
    }
}

/// `chunks` probabilities of `p`, one after the other from `from`, each with
/// `prior`; everything said.
fn speak(
    barge: &mut Barge<u32, Ear>,
    from: u64,
    chunks: u64,
    p: f32,
    prior: Option<Talker>,
) -> Heard {
    let mut said = Vec::new();
    for i in 0..chunks {
        barge
            .speech(&probability(from + i * CHUNK, p), prior, &mut |m| {
                said.push(m)
            })
            .unwrap();
    }
    said
}

/// Speech at 0.9, with no prior.
fn talk(barge: &mut Barge<u32, Ear>, from: u64, chunks: u64) -> Heard {
    speak(barge, from, chunks, 0.9, None)
}

/// The number of probabilities [`Sustain::PORTED`] takes.
const SUSTAIN_CHUNKS: u64 = Sustain::PORTED.frames / CHUNK;

fn speech_cut(owner: u32, start: u64, end: u64) -> Addressed<Said<'static, u32, Ear>> {
    Addressed {
        address: Address {
            stream: BEAMS,
            epoch: EPOCH,
            span: Span::new(start, end).unwrap(),
        },
        body: Said::Cut {
            owner,
            by: By::Speech(EAR),
        },
    }
}

/// Owner `owner`'s reply in progress, under `unmarked`, heard at [`EAR`],
/// the reference playing over frames `0..60_000`.
fn replying(owner: u32, unmarked: BargeSpeech) -> Barge<u32, Ear> {
    let mut barge = barge_of(Mode::Wake, unmarked);
    barge.saying(&owner, Some("A long answer."));
    barge.hears(&owner, EAR);
    play(&mut barge, 0, 60_000, true);
    barge
}

fn marked(barge: &mut Barge<u32, Ear>, owner: u32, speech: BargeSpeech) -> Vec<Marked<u32>> {
    let mut said = Vec::new();
    barge.mark(&owner, &BargeMark { speech }, &mut |m| said.push(m));
    said
}

/// The probability that completes the sustain cuts, under the run's address
/// and naming the ear; more speech cuts nothing; the next reply is cut on its
/// own.
#[test]
fn sustained_speech_over_a_reply_cuts_it_once_per_reply() {
    let mut barge = replying(7, BargeSpeech::Cut);
    assert_eq!(barge.ear(), Some(&EAR));
    assert!(talk(&mut barge, 1_024, SUSTAIN_CHUNKS - 1).is_empty());
    let end = 1_024 + SUSTAIN_CHUNKS * CHUNK;
    assert_eq!(
        talk(&mut barge, end - CHUNK, 1),
        vec![speech_cut(7, 1_024, end)]
    );
    assert_eq!(barge.ear(), None, "the floor closed with the cut");
    assert!(
        talk(&mut barge, end, 2 * SUSTAIN_CHUNKS).is_empty(),
        "one cut per reply"
    );

    barge.saying(&8, Some("The next answer."));
    barge.hears(&8, EAR);
    let from = end + 2 * SUSTAIN_CHUNKS * CHUNK;
    assert_eq!(
        talk(&mut barge, from, SUSTAIN_CHUNKS),
        vec![speech_cut(8, from, from + SUSTAIN_CHUNKS * CHUNK)]
    );
}

#[test]
fn short_bursts_and_speech_into_silence_cut_nothing() {
    let mut barge = replying(7, BargeSpeech::Cut);
    let burst = SUSTAIN_CHUNKS - 2;
    assert!(talk(&mut barge, 0, burst).is_empty());
    assert!(speak(&mut barge, burst * CHUNK, 1, 0.2, None).is_empty());
    assert!(
        talk(&mut barge, (burst + 1) * CHUNK, burst).is_empty(),
        "one low probability between two bursts forgets the first"
    );

    barge.over(&7);
    assert_eq!(barge.ear(), None);
    assert!(
        talk(&mut barge, 2 * burst * CHUNK + CHUNK, 3 * SUSTAIN_CHUNKS).is_empty(),
        "no reply in progress, nothing to cut"
    );
}

/// A probability exactly at the threshold counts; one just below it does
/// not.
#[test]
fn a_probability_at_the_threshold_counts_and_one_below_it_does_not() {
    let at = Sustain::PORTED.threshold;
    let below = f32::from_bits(at.to_bits() - 1);

    let mut barge = replying(7, BargeSpeech::Cut);
    assert_eq!(
        speak(&mut barge, 0, SUSTAIN_CHUNKS, at, None),
        vec![speech_cut(7, 0, SUSTAIN_CHUNKS * CHUNK)]
    );

    let mut barge = replying(7, BargeSpeech::Cut);
    assert!(talk(&mut barge, 0, SUSTAIN_CHUNKS - 1).is_empty());
    let last = (SUSTAIN_CHUNKS - 1) * CHUNK;
    assert!(speak(&mut barge, last, 1, below, None).is_empty());
}

/// The configuration `off` and no mark.
#[test]
fn under_off_and_no_mark_sustained_speech_cuts_nothing() {
    let mut barge = replying(7, BargeSpeech::Off);
    assert_eq!(barge.speech_over(), Some(BargeSpeech::Off));
    assert_eq!(barge.ear(), None);
    assert!(talk(&mut barge, 0, 3 * SUSTAIN_CHUNKS).is_empty());
}

/// With `cut` configured and no reply in progress, speech says nothing.
#[test]
fn speech_with_no_reply_in_progress_says_nothing() {
    let mut barge = barge_of(Mode::Wake, BargeSpeech::Cut);
    barge.hears(&7, EAR);
    play(&mut barge, 0, 60_000, true);
    assert_eq!(barge.speech_over(), None);
    assert_eq!(barge.ear(), None);
    assert!(talk(&mut barge, 0, 3 * SUSTAIN_CHUNKS).is_empty());
}

/// A probability counts only where the device plays in its span: not after
/// the last active block, not in a pause longer than the tail; a pause of at
/// most the tail is played over, and a run crosses it.
#[test]
fn speech_counts_only_where_the_device_plays() {
    // After the last active block: the run dies at the first probability
    // past it, and nothing after counts.
    let mut barge = barge_of(Mode::Wake, BargeSpeech::Cut);
    barge.saying(&7, None);
    barge.hears(&7, EAR);
    play(&mut barge, 0, 2_048, true);
    play(&mut barge, 2_048, 60_000, false);
    assert!(talk(&mut barge, 0, 3 * SUSTAIN_CHUNKS).is_empty());

    // A pause longer than the tail between two active stretches.
    let gap_end = 4_096 + PORTED_TAIL_FRAMES + 1_024;
    let mut barge = barge_of(Mode::Wake, BargeSpeech::Cut);
    barge.saying(&7, None);
    barge.hears(&7, EAR);
    play(&mut barge, 0, 4_096, true);
    play(&mut barge, 4_096, gap_end, false);
    play(&mut barge, gap_end, 60_000, true);
    assert!(
        talk(&mut barge, 1_024, (gap_end - 1_024) / CHUNK).is_empty(),
        "the run is forgotten in the pause"
    );
    assert_eq!(
        talk(&mut barge, gap_end, SUSTAIN_CHUNKS),
        vec![speech_cut(7, gap_end, gap_end + SUSTAIN_CHUNKS * CHUNK)],
        "speech over the next stretch sustains itself"
    );

    // A pause of at most the tail: one run across it.
    let mut barge = barge_of(Mode::Wake, BargeSpeech::Cut);
    barge.saying(&7, None);
    barge.hears(&7, EAR);
    play(&mut barge, 0, 2_560, true);
    play(&mut barge, 2_560, 2_560 + PORTED_TAIL_FRAMES, false);
    play(&mut barge, 2_560 + PORTED_TAIL_FRAMES, 60_000, true);
    assert_eq!(
        talk(&mut barge, 1_024, 3 * SUSTAIN_CHUNKS),
        vec![speech_cut(7, 1_024, 1_024 + SUSTAIN_CHUNKS * CHUNK)]
    );
}

/// Speech that began before the play counts from the play's start only.
#[test]
fn speech_before_a_play_does_not_count_towards_a_cut_during_it() {
    let mut barge = barge_of(Mode::Wake, BargeSpeech::Cut);
    barge.saying(&7, None);
    barge.hears(&7, EAR);
    play(&mut barge, 0, 4_096, false);
    play(&mut barge, 4_096, 60_000, true);
    assert_eq!(
        talk(&mut barge, 0, 4 * SUSTAIN_CHUNKS),
        vec![speech_cut(7, 4_096, 4_096 + SUSTAIN_CHUNKS * CHUNK)]
    );
}

/// A probability whose span does not start where the run's last ended
/// begins a run of its own.
#[test]
fn a_gap_between_two_probabilities_forgets_the_run() {
    let mut barge = replying(7, BargeSpeech::Cut);
    assert!(talk(&mut barge, 0, SUSTAIN_CHUNKS / 2).is_empty());
    let from = (SUSTAIN_CHUNKS / 2 + 1) * CHUNK;
    assert!(talk(&mut barge, from, SUSTAIN_CHUNKS - 1).is_empty());
    let end = from + SUSTAIN_CHUNKS * CHUNK;
    assert_eq!(
        talk(&mut barge, end - CHUNK, 1),
        vec![speech_cut(7, from, end)]
    );
}

/// A run in progress dies with a discontinuity, and speech after it begins a
/// run of its own. The statement is forgotten too; the floor, the ear and the
/// mark stand.
#[test]
fn lost_forgets_the_run_and_the_statement_and_keeps_the_floor_ear_and_mark() {
    let mut barge = replying(7, BargeSpeech::Off);
    assert_eq!(marked(&mut barge, 7, BargeSpeech::Cut).len(), 1);
    assert!(talk(&mut barge, 0, SUSTAIN_CHUNKS - 1).is_empty());
    barge.lost();
    assert_eq!(barge.ear(), Some(&EAR));
    assert_eq!(barge.speech_over(), Some(BargeSpeech::Cut));
    let mut said: Heard = Vec::new();
    let from = SUSTAIN_CHUNKS * CHUNK;
    assert_eq!(
        barge.speech(&probability(from, 0.9), None, &mut |m| said.push(m)),
        Err(SpeechError::PlaybackBehind(Behind {
            through: None,
            end: from + CHUNK
        })),
        "the statement was forgotten"
    );
    play(&mut barge, from, 60_000, true);
    assert!(talk(&mut barge, from, SUSTAIN_CHUNKS - 1).is_empty());
    let end = from + SUSTAIN_CHUNKS * CHUNK;
    assert_eq!(
        talk(&mut barge, end - CHUNK, 1),
        vec![speech_cut(7, from, end)]
    );
}

#[test]
fn a_floor_with_no_ear_or_another_owner_s_ear_cuts_nothing() {
    let mut barge = barge_of(Mode::Wake, BargeSpeech::Cut);
    barge.saying(&7, None);
    play(&mut barge, 0, 60_000, true);
    assert_eq!(barge.ear(), None, "no ear");
    assert!(talk(&mut barge, 0, 2 * SUSTAIN_CHUNKS).is_empty());

    barge.hears(&8, EAR);
    assert_eq!(barge.ear(), None, "another owner's ear");
    assert!(talk(&mut barge, 2 * SUSTAIN_CHUNKS * CHUNK, 2 * SUSTAIN_CHUNKS).is_empty());

    barge.hears(&7, EAR);
    assert_eq!(barge.ear(), Some(&EAR));
}

#[test]
fn a_prior_of_nobody_present_spares_the_reply_and_says_so() {
    let mut barge = replying(7, BargeSpeech::Cut);
    let nobody = Some(Talker { present: false });
    let end = SUSTAIN_CHUNKS * CHUNK;
    assert_eq!(
        speak(&mut barge, 0, SUSTAIN_CHUNKS, 0.9, nobody),
        vec![Addressed {
            address: Address {
                stream: BEAMS,
                epoch: EPOCH,
                span: Span::new(0, end).unwrap(),
            },
            body: Said::Spared {
                owner: 7,
                by: By::Speech(EAR),
                why: Spared::Nobody,
            },
        }]
    );
    assert_eq!(barge.ear(), Some(&EAR), "a sparing closes no floor");
    let present = Some(Talker { present: true });
    assert!(
        speak(&mut barge, end, SUSTAIN_CHUNKS - 1, 0.9, present).is_empty(),
        "the run was forgotten with the sparing"
    );
    let cut_end = end + SUSTAIN_CHUNKS * CHUNK;
    assert_eq!(
        speak(&mut barge, cut_end - CHUNK, 1, 0.9, present),
        vec![speech_cut(7, end, cut_end)]
    );
}

#[test]
fn a_mark_is_set_naming_its_owner_and_cut_is_refused_under_mute() {
    let mut barge = replying(7, BargeSpeech::Off);
    assert_eq!(
        marked(&mut barge, 7, BargeSpeech::Cut),
        vec![Marked::Set {
            owner: 7,
            speech: BargeSpeech::Cut
        }]
    );
    assert_eq!(
        marked(&mut barge, 7, BargeSpeech::Cut),
        vec![Marked::Set {
            owner: 7,
            speech: BargeSpeech::Cut
        }],
        "a mark of the value held says set"
    );

    let mut deaf = barge_of(Mode::Mute, BargeSpeech::Off);
    deaf.saying(&7, None);
    deaf.hears(&7, EAR);
    let before = deaf.clone();
    assert_eq!(
        marked(&mut deaf, 7, BargeSpeech::Cut),
        vec![Marked::Refused {
            owner: 7,
            asked: BargeSpeech::Cut,
            why: Refusal::Deaf
        }]
    );
    assert_eq!(deaf, before, "a refused mark changes nothing");
    assert_eq!(deaf.speech_over(), Some(BargeSpeech::Off));
    assert_eq!(
        marked(&mut deaf, 7, BargeSpeech::Off),
        vec![Marked::Set {
            owner: 7,
            speech: BargeSpeech::Off
        }]
    );
}

/// A mark governs the reply that carries it and no other, whichever way the
/// configuration points.
#[test]
fn a_mark_governs_its_own_reply_and_not_the_next() {
    let mut barge = replying(7, BargeSpeech::Off);
    marked(&mut barge, 7, BargeSpeech::Cut);
    assert_eq!(barge.speech_over(), Some(BargeSpeech::Cut));
    let end = SUSTAIN_CHUNKS * CHUNK;
    assert_eq!(
        talk(&mut barge, 0, SUSTAIN_CHUNKS),
        vec![speech_cut(7, 0, end)]
    );
    barge.saying(&8, None);
    barge.hears(&8, EAR);
    assert_eq!(barge.speech_over(), Some(BargeSpeech::Off));
    assert!(talk(&mut barge, end, 3 * SUSTAIN_CHUNKS).is_empty());

    let mut barge = replying(7, BargeSpeech::Cut);
    marked(&mut barge, 7, BargeSpeech::Off);
    assert_eq!(barge.ear(), None);
    assert!(talk(&mut barge, 0, 3 * SUSTAIN_CHUNKS).is_empty());
    barge.over(&7);
    barge.saying(&8, None);
    barge.hears(&8, EAR);
    let from = 3 * SUSTAIN_CHUNKS * CHUNK;
    assert_eq!(
        talk(&mut barge, from, SUSTAIN_CHUNKS),
        vec![speech_cut(8, from, from + SUSTAIN_CHUNKS * CHUNK)]
    );
}

/// A mark told before its owner's first saying waits for the floor; a later
/// mark replaces it, and `off` forgets a run; saying again leaves it.
#[test]
fn a_mark_waits_for_its_floor_and_a_later_one_replaces_it() {
    let mut barge = barge_of(Mode::Wake, BargeSpeech::Off);
    barge.hears(&7, EAR);
    play(&mut barge, 0, 60_000, true);
    marked(&mut barge, 7, BargeSpeech::Cut);
    assert_eq!(barge.speech_over(), None, "no reply in progress yet");
    barge.saying(&7, Some("First segment."));
    assert_eq!(barge.speech_over(), Some(BargeSpeech::Cut));
    assert_eq!(barge.ear(), Some(&EAR));

    assert!(talk(&mut barge, 0, SUSTAIN_CHUNKS - 1).is_empty());
    marked(&mut barge, 7, BargeSpeech::Off);
    assert_eq!(barge.ear(), None);
    marked(&mut barge, 7, BargeSpeech::Cut);
    let from = (SUSTAIN_CHUNKS - 1) * CHUNK;
    assert!(
        talk(&mut barge, from, SUSTAIN_CHUNKS - 1).is_empty(),
        "the run was forgotten with the mark of off"
    );

    barge.saying(&7, Some("A second segment, unmarked."));
    assert_eq!(
        barge.speech_over(),
        Some(BargeSpeech::Cut),
        "an unmarked segment leaves the mark"
    );
    let end = from + SUSTAIN_CHUNKS * CHUNK;
    assert_eq!(
        talk(&mut barge, end - CHUNK, 1),
        vec![speech_cut(7, from, end)]
    );
}

/// The mark is forgotten at `over`, at a cut and at `hears` for another
/// owner, and a mark held for one owner does not govern another's floor.
#[test]
fn a_mark_is_forgotten_with_its_reply() {
    let mut barge = replying(7, BargeSpeech::Off);
    marked(&mut barge, 7, BargeSpeech::Cut);
    barge.over(&7);
    barge.saying(&7, None);
    barge.hears(&7, EAR);
    assert_eq!(barge.speech_over(), Some(BargeSpeech::Off), "over");

    marked(&mut barge, 7, BargeSpeech::Cut);
    let by = grant("hey_jarvis", 1_024);
    assert_eq!(granted(&mut barge, by, None), vec![cut(7, by)]);
    barge.saying(&7, None);
    assert_eq!(barge.ear(), None, "a grant's cut forgets the ear");
    barge.hears(&7, EAR);
    assert_eq!(barge.speech_over(), Some(BargeSpeech::Off), "a wake's cut");

    marked(&mut barge, 7, BargeSpeech::Cut);
    talk(&mut barge, 0, SUSTAIN_CHUNKS);
    barge.saying(&7, None);
    barge.hears(&7, EAR);
    assert_eq!(
        barge.speech_over(),
        Some(BargeSpeech::Off),
        "a speech's cut"
    );

    marked(&mut barge, 7, BargeSpeech::Cut);
    barge.hears(&8, EAR);
    barge.hears(&7, EAR);
    assert_eq!(barge.speech_over(), Some(BargeSpeech::Off), "hears for 8");

    marked(&mut barge, 9, BargeSpeech::Cut);
    assert_eq!(
        barge.speech_over(),
        Some(BargeSpeech::Off),
        "another owner's mark"
    );
}

#[test]
fn new_refuses_each_invalid_figure_and_cut_under_mute() {
    for threshold in [0.0, 1.0, -0.1, 1.5, f32::NAN, f32::INFINITY] {
        let speech = Speech {
            unmarked: BargeSpeech::Off,
            sustain: Sustain {
                threshold,
                frames: 4_096,
            },
        };
        assert_eq!(
            Barge::<u32, Ear>::new(config(), rule(Mode::Wake), speech).unwrap_err(),
            InvalidSpeech::Threshold,
            "{threshold}"
        );
    }
    let speech = Speech {
        unmarked: BargeSpeech::Off,
        sustain: Sustain {
            threshold: 0.6,
            frames: 0,
        },
    };
    assert_eq!(
        Barge::<u32, Ear>::new(config(), rule(Mode::Wake), speech).unwrap_err(),
        InvalidSpeech::ZeroFrames
    );
    assert_eq!(
        Barge::<u32, Ear>::new(config(), rule(Mode::Mute), speech_of(BargeSpeech::Cut))
            .unwrap_err(),
        InvalidSpeech::Deaf
    );
    assert!(
        Barge::<u32, Ear>::new(config(), rule(Mode::Mute), speech_of(BargeSpeech::Off)).is_ok()
    );
}

#[test]
fn a_probability_past_the_statement_or_not_a_probability_is_refused() {
    let mut barge = replying(7, BargeSpeech::Cut);
    talk(&mut barge, 0, 2);
    let before = barge.clone();
    let mut said: Heard = Vec::new();
    for p in [f32::NAN, -0.1, 1.5, f32::INFINITY] {
        assert_eq!(
            barge.speech(&probability(1_024, p), None, &mut |m| said.push(m)),
            Err(SpeechError::Probability)
        );
    }
    assert_eq!(
        barge.speech(&probability(59_904, 0.9), None, &mut |m| said.push(m)),
        Err(SpeechError::PlaybackBehind(Behind {
            through: Some(60_000),
            end: 60_416
        }))
    );
    assert!(said.is_empty());
    assert_eq!(barge, before);
}

/// A state saved mid-run, or with a mark held before its floor or during it,
/// continues exactly.
#[test]
fn a_restored_speech_state_continues_as_the_saved_one() {
    let mut mid_run = replying(7, BargeSpeech::Off);
    marked(&mut mid_run, 7, BargeSpeech::Cut);
    talk(&mut mid_run, 0, SUSTAIN_CHUNKS - 1);

    let mut before_floor = barge();
    before_floor.hears(&7, EAR);
    play(&mut before_floor, 0, 60_000, true);
    marked(&mut before_floor, 7, BargeSpeech::Cut);

    for mut original in [mid_run, before_floor] {
        let bytes = saved_bytes(&original);
        let mut restored = barge();
        restore_into(&mut restored, &bytes).unwrap();
        assert_eq!(restored, original);
        assert_eq!(saved_bytes(&restored), bytes);
        for barge in [&mut original, &mut restored] {
            barge.saying(&7, None);
            play(barge, 60_000, 70_000, true);
        }
        let from = (SUSTAIN_CHUNKS - 1) * CHUNK;
        let heard = talk(&mut original, from, 2 * SUSTAIN_CHUNKS);
        assert!(!heard.is_empty());
        assert_eq!(talk(&mut restored, from, 2 * SUSTAIN_CHUNKS), heard);
    }
}

#[test]
fn a_saved_mark_of_cut_is_refused_under_mute() {
    let mut original = replying(7, BargeSpeech::Off);
    marked(&mut original, 7, BargeSpeech::Cut);
    let bytes = saved_bytes(&original);
    let mut deaf = barge_of(Mode::Mute, BargeSpeech::Off);
    assert_eq!(
        refused_into(&mut deaf, &bytes),
        saved::Refused::Value { what: "barge mark" }
    );

    marked(&mut original, 7, BargeSpeech::Off);
    restore_into(&mut deaf, &saved_bytes(&original)).unwrap();
    assert_eq!(deaf.speech_over(), Some(BargeSpeech::Off));
}

/// A saved run whose end comes before its start, and an ear the caller's
/// function refuses, are refused, changing nothing.
#[test]
fn a_saved_run_backwards_or_an_ear_refused_changes_nothing() {
    let mut mid_run = replying(7, BargeSpeech::Cut);
    talk(&mut mid_run, 1_024, SUSTAIN_CHUNKS - 1);
    let bytes = saved_bytes(&mid_run);

    // The run's two frames, as saved; swapped, it ends before it starts.
    let (start, end) = (1_024u64, 1_024 + (SUSTAIN_CHUNKS - 1) * CHUNK);
    let run = [start.to_le_bytes(), end.to_le_bytes()].concat();
    let at: Vec<usize> = (0..=bytes.len() - run.len())
        .filter(|&i| bytes[i..i + run.len()] == run[..])
        .collect();
    assert_eq!(at.len(), 1, "the run is saved once");
    let mut backwards = bytes.clone();
    backwards[at[0]..at[0] + run.len()]
        .copy_from_slice(&[end.to_le_bytes(), start.to_le_bytes()].concat());
    let mut fresh = barge_of(Mode::Wake, BargeSpeech::Cut);
    assert_eq!(
        refused_into(&mut fresh, &backwards),
        saved::Refused::Value { what: "speech run" }
    );

    let mut take = saved::Take::new(&bytes);
    assert_eq!(
        fresh.restore(&mut take, restore_owner, |_| Err(saved::Refused::Value {
            what: "ear"
        })),
        Err(saved::Refused::Value { what: "ear" })
    );
    assert_eq!(take.left(), bytes.len());
    assert_eq!(fresh, barge_of(Mode::Wake, BargeSpeech::Cut));
}
