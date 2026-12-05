use brenn_stage::{Address, EpochId, Span, StreamKey};
use wake_arbiter::SourceId;
use wake_claim::{Direction, WakeClaim};
use wake_policy::{Meaning, WakeRequest};

use super::*;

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

fn barge() -> Barge<u32> {
    Barge::new(config())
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

type Heard = Vec<Addressed<Said<'static, u32>>>;

fn granted(barge: &mut Barge<u32>, grant: Sourced<'static>, prior: Option<Talker>) -> Heard {
    let mut said = Vec::new();
    barge.granted(&grant, prior, &mut |m| said.push(m)).unwrap();
    said
}

fn cut(owner: u32, by: Sourced<'static>) -> Addressed<Said<'static, u32>> {
    Addressed {
        address: by.request.address,
        body: Said::Cut { owner, by },
    }
}

fn spared(owner: u32, by: Sourced<'static>, why: Spared) -> Addressed<Said<'static, u32>> {
    Addressed {
        address: by.request.address,
        body: Said::Spared { owner, by, why },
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

    let mut idle = Barge::<u32>::new(config());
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

fn saved_bytes(barge: &Barge<u32>) -> Vec<u8> {
    let mut bytes = Vec::new();
    barge.save(&mut saved::Put::new(&mut bytes), save_owner);
    bytes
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
        let mut take = saved::Take::new(&bytes);
        restored.restore(&mut take, restore_owner).unwrap();
        take.finish().unwrap();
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
    let refused = |into: &mut Barge<u32>, bytes: &[u8]| {
        let before = into.clone();
        let mut take = saved::Take::new(bytes);
        let refusal = into.restore(&mut take, restore_owner).unwrap_err();
        assert_eq!(take.left(), bytes.len());
        assert_eq!(*into, before);
        refusal
    };

    let mut one_word = Barge::<u32>::new(Config::new(&[JARVIS]).unwrap());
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
        fresh.restore(&mut take, |_| Err(saved::Refused::Value { what: "owner" })),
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
    let swapped = Barge::<u32>::new(Config::new(&[REACHY, JARVIS]).unwrap());
    assert_eq!(
        swapped.words().collect::<Vec<_>>(),
        [REACHY.word, JARVIS.word]
    );
}
