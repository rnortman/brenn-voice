//! The wake scoring's sections of a settings statement: `[wake]`, every
//! `[[word]]`, `[deciding]` and `[listening]`, read by [`read`] into a
//! [`WakeConfig`] and the word's phrase, and `[transcription]`, read by
//! [`read_transcribing`] into [`TranscribeArgs`].
//!
//! A word's table holds every property of the word: its `name` and
//! `threshold`, which the scoring takes; its `meaning`, `route` and
//! `level_floor_db`, which the deciding takes; and its `phrase`, which a turn
//! takes and this package reads as a string. Each is read and checked
//! whichever sections are stated beside it. `[wake]` holds the scoring's gain
//! and microphone, `[deciding]` the saying's length and the source,
//! `[listening]` its three figures.
//!
//! Every key of a stated section is required but a word's `route`, which is
//! required beside `meaning = "address"` and refused beside
//! `meaning = "command"`; a key the section does not have is refused by the
//! statement, naming its path. The sections are stated in a chain: `[wake]`
//! and the one `[[word]]` together, `[deciding]` only with them,
//! `[listening]` only with `[deciding]`, `[transcription]` only with
//! `[listening]`.
//!
//! **Clocks.** `deciding.saying_frames`, `listening.wake_tail_frames` and
//! `listening.command_wait_frames` are frames of the captured stream's
//! clock; a gain, a threshold, a level floor, a microphone, a source, a URL
//! and a name are on no clock.

use ::settings::{Section, Statement, quoted};
use aec_beams_front_end::holds_user_information;
use utterance_capture::Figures;

/// How the wake scoring is configured: what `[wake]` and the word's table
/// could state. The scoring and the front end refuse what they cannot run
/// when they are built.
#[derive(Debug, Clone, PartialEq)]
pub struct WakeArgs {
    /// The word's label: not empty.
    pub word: String,
    /// Inside (0, 1). On no clock.
    pub threshold: f32,
    /// Finite decibels whose factor, [`WakeArgs::gain`], is finite and
    /// above zero.
    pub gain_db: f64,
    /// The array microphone the single-microphone detector scores.
    pub mic: usize,
}

impl WakeArgs {
    /// The factor `10^(gain_db / 20)`.
    pub fn gain(&self) -> f64 {
        gain_factor(self.gain_db)
    }
}

/// The factor of `db` decibels, `10^(db / 20)`. On no clock.
pub fn gain_factor(db: f64) -> f64 {
    10_f64.powf(db / 20.0)
}

/// `text`, the value of `flag`, read as a detection threshold: a number
/// inside (0, 1). `Err` names `flag` and the value. On no clock.
pub fn parse_threshold(text: &str, flag: &str) -> Result<f32, String> {
    text.parse::<f32>()
        .ok()
        .and_then(|t| checked_threshold(t, flag).ok())
        .ok_or_else(|| format!("{flag} {text:?} is not a number inside (0, 1)"))
}

/// `t`, the value of `name`, if it is inside (0, 1). `Err` names `name` and
/// the value. On no clock.
fn checked_threshold(t: f32, name: &str) -> Result<f32, String> {
    if t > 0.0 && t < 1.0 {
        Ok(t)
    } else {
        Err(format!("{name} {t} is not a number inside (0, 1)"))
    }
}

/// `text`, the value of `flag`, read as a gain in decibels: finite, and its
/// [`gain_factor`] finite and above zero. `Err` names `flag` and the value.
/// On no clock.
pub fn parse_gain_db(text: &str, flag: &str) -> Result<f64, String> {
    match text.parse::<f64>() {
        Ok(db) if db.is_finite() => checked_gain_db(db, flag),
        _ => Err(format!(
            "{flag} {text:?} is not a finite number of decibels"
        )),
    }
}

/// `db`, the value of `name`, if its [`gain_factor`] is finite and above
/// zero. `Err` names `name`, the value and its factor. On no clock.
pub(crate) fn checked_gain_db(db: f64, name: &str) -> Result<f64, String> {
    let gain = gain_factor(db);
    if gain.is_finite() && gain > 0.0 {
        Ok(db)
    } else {
        Err(format!(
            "{name} {db}: a factor of {gain} is not finite and above zero"
        ))
    }
}

/// What a word means when acted on: its table's `meaning`, with its `route`
/// beside `"address"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MeaningArg {
    /// `"command"`.
    Command,
    /// `"address"`, and the route, not empty.
    Address(String),
}

/// How the claims of the one word scored are decided: what `[deciding]` and
/// the word's table could state. The policy refuses what it cannot take when
/// it is built.
#[derive(Debug, Clone, PartialEq)]
pub struct DecideArgs {
    pub meaning: MeaningArg,
    /// Above zero: frames of the captured stream's clock.
    pub saying_frames: u64,
    /// Finite decibels of the mean square against full scale whose floor,
    /// [`DecideArgs::level_floor`], is finite; `None` for no floor. On no
    /// clock.
    pub level_floor_db: Option<f64>,
    /// This process's source. On no clock.
    pub source: u32,
}

impl DecideArgs {
    /// The floor as a mean square, `10^(db / 10)`, at full scale 1; `None`
    /// for no floor.
    pub fn level_floor(&self) -> Option<f32> {
        self.level_floor_db.map(level_floor)
    }
}

/// The mean square of `db` decibels against full scale, `10^(db / 10)`. On
/// no clock.
fn level_floor(db: f64) -> f32 {
    10_f64.powf(db / 10.0) as f32
}

/// `db`, the value of `name`, if its [`level_floor`] is finite. `Err` names
/// `name`, the value and its floor. On no clock.
fn checked_level_floor(db: f64, name: &str) -> Result<f64, String> {
    let floor = level_floor(db);
    if floor.is_finite() {
        Ok(db)
    } else {
        Err(format!("{name} {db}: a floor of {floor} is not finite"))
    }
}

/// The wake scoring's configuration, the deciding of its claims behind it
/// and the listening behind that: what `[wake]`, the word, `[deciding]` and
/// `[listening]` state.
#[derive(Debug, Clone, PartialEq)]
pub struct WakeConfig {
    pub scoring: WakeArgs,
    /// The deciding of the scoring's claims; `None` decides nothing.
    pub deciding: Option<DecideArgs>,
    /// The listening after each granted address; `None` listens to nothing.
    pub listening: Option<ListenArgs>,
}

/// How the listening is configured: what `[listening]` could state. The
/// rule refuses what it cannot take when the consumer is built.
///
/// **Clocks.** `wake_tail_frames` and `command_wait_frames` are frames of
/// the captured stream's clock; the gain is on no clock.
#[derive(Debug, Clone, PartialEq)]
pub struct ListenArgs {
    /// Finite decibels whose factor, [`ListenArgs::gain`], is finite and
    /// above zero.
    pub gain_db: f64,
    /// Above zero.
    pub wake_tail_frames: u64,
    /// Above zero.
    pub command_wait_frames: u64,
}

impl ListenArgs {
    /// The factor `10^(gain_db / 20)`.
    pub fn gain(&self) -> f64 {
        gain_factor(self.gain_db)
    }

    /// The rule's figures: [`Figures::PORTED`] with the two `[listening]`
    /// states.
    pub fn figures(&self) -> Figures {
        Figures {
            wake_tail_frames: self.wake_tail_frames,
            command_wait_frames: self.command_wait_frames,
            ..Figures::PORTED
        }
    }
}

/// How the transcribing is configured: what `[transcription]` could state.
/// The transcriber its caller builds from it refuses what it cannot take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscribeArgs {
    /// The service's base URL, as given.
    pub url: String,
    /// The model, as the service names it.
    pub model: String,
}

/// What [`read`] takes: the wake scoring's configuration and the one word's
/// phrase, which the scoring does not use.
#[derive(Debug, Clone, PartialEq)]
pub struct WakeRead {
    pub config: WakeConfig,
    /// What a person says for the word, as stated. Its reader checks what
    /// it must hold.
    pub phrase: String,
}

/// One `[[word]]` table read.
struct Word {
    name: String,
    threshold: f32,
    meaning: MeaningArg,
    level_floor_db: Option<f64>,
    phrase: String,
}

/// `[wake]`, every `[[word]]`, `[deciding]` and `[listening]`, read: `None`
/// when none of the four is stated. `Err`, in this order: a section stated
/// out of the chain, a refusal inside a word's table, a count of words but
/// one, then the key at fault in `[wake]`, `[deciding]` and `[listening]`.
/// The scoring and the policy refuse what they cannot take when they are
/// built.
pub fn read(statement: &mut Statement) -> Result<Option<WakeRead>, String> {
    let wake = statement.holds("wake");
    let word = statement.holds("word");
    let deciding = statement.holds("deciding");
    let listening = statement.holds("listening");
    if !(wake || word || deciding || listening) {
        return Ok(None);
    }
    if wake && !word {
        return Err("[wake] is given without [[word]]".to_owned());
    }
    if word && !wake {
        return Err("[[word]] is given without [wake]".to_owned());
    }
    if deciding && !wake {
        return Err("[deciding] is given without [wake]".to_owned());
    }
    if listening && !deciding {
        return Err("[listening] is given without [deciding]".to_owned());
    }
    let mut words = statement.sections("word", read_word)?;
    if words.len() != 1 {
        return Err(format!(
            "[[word]]: {} words are stated and one is scored",
            words.len()
        ));
    }
    let word = words.pop().expect("one word");
    let (gain_db, mic) = statement.section("wake", |wake| {
        let path = wake.name("gain_db");
        let gain_db = checked_gain_db(wake.finite("gain_db")?, &path)?;
        Ok((gain_db, wake.count("mic")?))
    })?;
    let deciding = statement.optional_section("deciding", |deciding| {
        Ok((
            above_zero(deciding, "saying_frames")?,
            deciding.count("source")?,
        ))
    })?;
    let listening = statement.optional_section("listening", read_listening)?;
    Ok(Some(WakeRead {
        config: WakeConfig {
            scoring: WakeArgs {
                word: word.name,
                threshold: word.threshold,
                gain_db,
                mic,
            },
            deciding: deciding.map(|(saying_frames, source)| DecideArgs {
                meaning: word.meaning,
                saying_frames,
                level_floor_db: word.level_floor_db,
                source,
            }),
            listening,
        },
        phrase: word.phrase,
    }))
}

/// `[transcription]`, read: `None` when it is not stated. `listening` is
/// whether `[listening]` was. `Err` names `[transcription]` stated without
/// `[listening]`, or the key at fault: a URL whose authority holds user
/// information is refused. The transcriber its caller builds refuses what it
/// cannot take.
pub fn read_transcribing(
    statement: &mut Statement,
    listening: bool,
) -> Result<Option<TranscribeArgs>, String> {
    if statement.holds("transcription") && !listening {
        return Err("[transcription] is given without [listening]".to_owned());
    }
    statement.optional_section("transcription", |transcription| {
        let url = transcription.text("url")?;
        if holds_user_information(&url) {
            return Err(format!(
                "{} holds user information, which is not taken",
                transcription.name("url")
            ));
        }
        Ok(TranscribeArgs {
            url,
            model: transcription.text("model")?,
        })
    })
}

/// One `[[word]]`: `name`, not empty; `threshold`, inside (0, 1); `meaning`
/// and `route`; `level_floor_db`, `"none"` or decibels whose floor is
/// finite; `phrase`, a string.
fn read_word(word: &mut Section) -> Result<Word, String> {
    let name = word.text("name")?;
    if name.is_empty() {
        return Err(format!("{} is empty", word.name("name")));
    }
    let threshold = checked_threshold(word.finite("threshold")?, &word.name("threshold"))?;
    let meaning = read_meaning(word)?;
    let level_floor_db = word
        .finite_or_none("level_floor_db")?
        .map(|db| checked_level_floor(db, &word.name("level_floor_db")))
        .transpose()?;
    Ok(Word {
        name,
        threshold,
        meaning,
        level_floor_db,
        phrase: word.text("phrase")?,
    })
}

/// A word's `meaning`, `"command"` or `"address"`, with its `route`: not
/// empty and required beside `"address"`, refused beside `"command"`.
fn read_meaning(word: &mut Section) -> Result<MeaningArg, String> {
    let meaning = word.text("meaning")?;
    let route = word.optional_text("route")?;
    let (meaning_path, route_path) = (word.name("meaning"), word.name("route"));
    match (meaning.as_str(), route) {
        ("command", None) => Ok(MeaningArg::Command),
        ("command", Some(_)) => Err(format!(
            "{route_path} is not taken with {meaning_path} \"command\""
        )),
        ("address", None) => Err(format!(
            "{route_path} is required with {meaning_path} \"address\""
        )),
        ("address", Some(route)) if route.is_empty() => Err(format!("{route_path} is empty")),
        ("address", Some(route)) => Ok(MeaningArg::Address(route)),
        _ => Err(format!(
            "{meaning_path} {} is not command or address",
            quoted(&meaning)
        )),
    }
}

/// `[listening]`: `gain_db`, decibels whose factor is finite and above
/// zero, then `wake_tail_frames` and `command_wait_frames`, each above zero.
fn read_listening(listening: &mut Section) -> Result<ListenArgs, String> {
    let path = listening.name("gain_db");
    Ok(ListenArgs {
        gain_db: checked_gain_db(listening.finite("gain_db")?, &path)?,
        wake_tail_frames: above_zero(listening, "wake_tail_frames")?,
        command_wait_frames: above_zero(listening, "command_wait_frames")?,
    })
}

/// `key` of `section`, a count above zero.
fn above_zero(section: &mut Section, key: &str) -> Result<u64, String> {
    match section.count(key)? {
        0 => Err(format!("{} 0 is not above zero", section.name(key))),
        n => Ok(n),
    }
}

#[cfg(test)]
mod tests {
    use statement_text::{added, cut, restated, without};

    use super::*;

    /// A word that is an address, with every section of the chain.
    const WAKE: &str = r#"
[wake]
gain_db = 20
mic = 0

[[word]]
name = "hey_jarvis"
phrase = "hey jarvis"
threshold = 0.5
meaning = "address"
route = "assistant"
level_floor_db = -55

[deciding]
saying_frames = 9600
source = 3

[listening]
gain_db = -6
wake_tail_frames = 8000
command_wait_frames = 32000

[transcription]
url = "http://127.0.0.1:8000"
model = "Systran/faster-whisper-small"
"#;

    /// What a process that takes the wake sections and `[transcription]`
    /// reads out of `text`, every section taken.
    fn wake(text: &str) -> Result<(Option<WakeRead>, Option<TranscribeArgs>), String> {
        let mut statement = Statement::parse(text)?;
        let read = read(&mut statement)?;
        let listening = read.as_ref().is_some_and(|r| r.config.listening.is_some());
        let transcribing = read_transcribing(&mut statement, listening)?;
        statement.finish()?;
        Ok((read, transcribing))
    }

    fn config(text: &str) -> WakeConfig {
        wake(text).unwrap().0.unwrap().config
    }

    fn with(header: &str, key: &str, value: &str) -> Result<WakeConfig, String> {
        Ok(wake(&restated(WAKE, header, key, value))?.0.unwrap().config)
    }

    #[test]
    fn the_sections_are_read() {
        let (read, transcribing) = wake(WAKE).unwrap();
        let read = read.unwrap();
        assert_eq!(
            read,
            WakeRead {
                config: WakeConfig {
                    scoring: WakeArgs {
                        word: "hey_jarvis".to_owned(),
                        threshold: 0.5,
                        gain_db: 20.0,
                        mic: 0,
                    },
                    deciding: Some(DecideArgs {
                        meaning: MeaningArg::Address("assistant".to_owned()),
                        saying_frames: 9_600,
                        level_floor_db: Some(-55.0),
                        source: 3,
                    }),
                    listening: Some(ListenArgs {
                        gain_db: -6.0,
                        wake_tail_frames: 8_000,
                        command_wait_frames: 32_000,
                    }),
                },
                phrase: "hey jarvis".to_owned(),
            }
        );
        assert_eq!(
            transcribing,
            Some(TranscribeArgs {
                url: "http://127.0.0.1:8000".to_owned(),
                model: "Systran/faster-whisper-small".to_owned(),
            })
        );
        let whole = read.config;
        assert!((whole.scoring.gain() - 10.0).abs() < 1e-12);
        let deciding = whole.deciding.unwrap();
        assert_eq!(deciding.level_floor(), Some(10_f64.powf(-5.5) as f32));
        let listening = whole.listening.unwrap();
        assert!((listening.gain() - gain_factor(-6.0)).abs() < 1e-12);
        assert_eq!(
            listening.figures(),
            Figures {
                command_wait_frames: 32_000,
                ..Figures::PORTED
            }
        );
        assert_eq!(with("[wake]", "gain_db", "0").unwrap().scoring.gain(), 1.0);
        let quiet = with("[wake]", "gain_db", "-6.5").unwrap();
        assert_eq!(quiet.scoring.gain_db, -6.5);
        assert_eq!(with("[wake]", "mic", "3").unwrap().scoring.mic, 3);
        let command = config(&restated(
            &without(WAKE, "[[word]]", "route"),
            "[[word]]",
            "meaning",
            "\"command\"",
        ));
        assert_eq!(command.deciding.unwrap().meaning, MeaningArg::Command);
        let none = with("[[word]]", "level_floor_db", "\"none\"").unwrap();
        let none = none.deciding.unwrap();
        assert_eq!((none.level_floor_db, none.level_floor()), (None, None));
        let zero = with("[[word]]", "level_floor_db", "0").unwrap();
        assert_eq!(zero.deciding.unwrap().level_floor(), Some(1.0));
        let colon = with("[[word]]", "route", "\"a:b\"").unwrap();
        assert_eq!(
            colon.deciding.unwrap().meaning,
            MeaningArg::Address("a:b".to_owned())
        );
        let one = with("[deciding]", "saying_frames", "1").unwrap();
        assert_eq!(one.deciding.unwrap().saying_frames, 1);
        let tail = with("[listening]", "wake_tail_frames", "1").unwrap();
        assert_eq!(tail.listening.unwrap().figures().wake_tail_frames, 1);
    }

    #[test]
    fn a_value_it_cannot_read_is_refused() {
        for (header, key, value, why) in [
            ("[[word]]", "name", "\"\"", "word[0].name is empty"),
            (
                "[[word]]",
                "threshold",
                "0",
                "word[0].threshold 0 is not a number inside (0, 1)",
            ),
            (
                "[[word]]",
                "threshold",
                "1.0",
                "word[0].threshold 1 is not a number inside (0, 1)",
            ),
            (
                "[[word]]",
                "threshold",
                "nan",
                "word[0].threshold nan is not a finite number",
            ),
            (
                "[[word]]",
                "meaning",
                "\"Command\"",
                "word[0].meaning \"Command\" is not command or address",
            ),
            (
                "[[word]]",
                "meaning",
                "\"\"",
                "word[0].meaning \"\" is not command or address",
            ),
            ("[[word]]", "route", "\"\"", "word[0].route is empty"),
            (
                "[[word]]",
                "level_floor_db",
                "nan",
                "word[0].level_floor_db nan is not \"none\" or a finite number",
            ),
            (
                "[[word]]",
                "level_floor_db",
                "-inf",
                "word[0].level_floor_db -inf is not \"none\" or a finite number",
            ),
            (
                "[[word]]",
                "level_floor_db",
                "\"None\"",
                "word[0].level_floor_db \"None\" is not \"none\" or a finite number",
            ),
            (
                "[[word]]",
                "level_floor_db",
                "400",
                "word[0].level_floor_db 400: a floor of inf is not finite",
            ),
            (
                "[[word]]",
                "phrase",
                "7",
                "word[0].phrase 7 is not a string",
            ),
            (
                "[wake]",
                "gain_db",
                "inf",
                "wake.gain_db inf is not a finite number",
            ),
            (
                "[wake]",
                "gain_db",
                "\"loud\"",
                "wake.gain_db \"loud\" is not a finite number",
            ),
            (
                "[wake]",
                "gain_db",
                "7000",
                "wake.gain_db 7000: a factor of inf is not finite and above zero",
            ),
            (
                "[wake]",
                "gain_db",
                "-7000",
                "wake.gain_db -7000: a factor of 0 is not finite and above zero",
            ),
            (
                "[wake]",
                "mic",
                "-1",
                "wake.mic -1 is not a whole number that fits usize",
            ),
            (
                "[deciding]",
                "saying_frames",
                "0",
                "deciding.saying_frames 0 is not above zero",
            ),
            (
                "[deciding]",
                "saying_frames",
                "-1",
                "deciding.saying_frames -1 is not a whole number that fits u64",
            ),
            (
                "[deciding]",
                "source",
                "4294967296",
                "deciding.source 4294967296 is not a whole number that fits u32",
            ),
            (
                "[listening]",
                "gain_db",
                "nan",
                "listening.gain_db nan is not a finite number",
            ),
            (
                "[listening]",
                "gain_db",
                "7000",
                "listening.gain_db 7000: a factor of inf is not finite and above zero",
            ),
            (
                "[listening]",
                "wake_tail_frames",
                "0",
                "listening.wake_tail_frames 0 is not above zero",
            ),
            (
                "[listening]",
                "wake_tail_frames",
                "-1",
                "listening.wake_tail_frames -1 is not a whole number that fits u64",
            ),
            (
                "[listening]",
                "command_wait_frames",
                "0",
                "listening.command_wait_frames 0 is not above zero",
            ),
            (
                "[listening]",
                "command_wait_frames",
                "\"8 s\"",
                "listening.command_wait_frames \"8 s\" is not a whole number",
            ),
            (
                "[transcription]",
                "model",
                "1",
                "transcription.model 1 is not a string",
            ),
        ] {
            assert_eq!(
                with(header, key, value).unwrap_err(),
                why,
                "{header} {key} {value}"
            );
        }
    }

    #[test]
    fn a_route_is_required_with_an_address_and_refused_with_a_command() {
        assert_eq!(
            wake(&without(WAKE, "[[word]]", "route")).unwrap_err(),
            "word[0].route is required with word[0].meaning \"address\""
        );
        assert_eq!(
            with("[[word]]", "meaning", "\"command\"").unwrap_err(),
            "word[0].route is not taken with word[0].meaning \"command\""
        );
    }

    #[test]
    fn the_sections_are_stated_in_a_chain() {
        assert_eq!(wake(""), Ok((None, None)));
        let scoring = cut(
            &cut(&cut(WAKE, "[transcription]"), "[listening]"),
            "[deciding]",
        );
        let read = config(&scoring);
        assert_eq!((read.deciding, read.listening), (None, None));
        let deciding = cut(&cut(WAKE, "[transcription]"), "[listening]");
        let read = config(&deciding);
        assert!(read.deciding.is_some());
        assert_eq!(read.listening, None);
        let listening = cut(WAKE, "[transcription]");
        let (read, transcribing) = wake(&listening).unwrap();
        assert!(read.unwrap().config.listening.is_some());
        assert_eq!(transcribing, None);
        for (text, why) in [
            (cut(WAKE, "[[word]]"), "[wake] is given without [[word]]"),
            (cut(WAKE, "[wake]"), "[[word]] is given without [wake]"),
            (
                cut(&cut(WAKE, "[wake]"), "[[word]]"),
                "[deciding] is given without [wake]",
            ),
            (
                cut(&cut(&cut(WAKE, "[wake]"), "[[word]]"), "[deciding]"),
                "[listening] is given without [deciding]",
            ),
            (
                cut(WAKE, "[deciding]"),
                "[listening] is given without [deciding]",
            ),
            (
                cut(&cut(WAKE, "[listening]"), "[deciding]"),
                "[transcription] is given without [listening]",
            ),
            (
                cut(WAKE, "[listening]"),
                "[transcription] is given without [listening]",
            ),
        ] {
            assert_eq!(wake(&text).unwrap_err(), why, "{text}");
        }
        let refused = restated(
            &cut(WAKE, "[transcription]"),
            "[listening]",
            "wake_tail_frames",
            "0",
        );
        assert_eq!(
            wake(&refused).unwrap_err(),
            "listening.wake_tail_frames 0 is not above zero"
        );
        assert_eq!(
            wake(&restated(&scoring, "[[word]]", "meaning", "\"Command\"")).unwrap_err(),
            "word[0].meaning \"Command\" is not command or address"
        );
        assert_eq!(
            wake(&without(&scoring, "[[word]]", "level_floor_db")).unwrap_err(),
            "word[0].level_floor_db is required"
        );
    }

    #[test]
    fn one_word_is_scored() {
        let none = cut(WAKE, "[[word]]").replace("[wake]\n", "word = []\n\n[wake]\n");
        assert_eq!(
            wake(&none).unwrap_err(),
            "[[word]]: 0 words are stated and one is scored"
        );
        let start = WAKE.find("\n[[word]]\n").unwrap() + 1;
        let end = WAKE.find("\n[deciding]").unwrap() + 1;
        let word = &WAKE[start..end];
        let second = word.replace("hey_jarvis", "alexa");
        let two = format!("{WAKE}\n{second}");
        assert_eq!(
            wake(&two).unwrap_err(),
            "[[word]]: 2 words are stated and one is scored"
        );
        let refused = format!("{WAKE}\n{}", second.replace("0.5", "2"));
        assert_eq!(
            wake(&refused).unwrap_err(),
            "word[1].threshold 2 is not a number inside (0, 1)"
        );
    }

    #[test]
    fn each_key_is_required() {
        for (header, key) in [
            ("[wake]", "gain_db"),
            ("[wake]", "mic"),
            ("[[word]]", "name"),
            ("[[word]]", "phrase"),
            ("[[word]]", "threshold"),
            ("[[word]]", "meaning"),
            ("[[word]]", "level_floor_db"),
            ("[deciding]", "saying_frames"),
            ("[deciding]", "source"),
            ("[listening]", "gain_db"),
            ("[listening]", "wake_tail_frames"),
            ("[listening]", "command_wait_frames"),
            ("[transcription]", "url"),
            ("[transcription]", "model"),
        ] {
            let section = header.trim_matches(['[', ']']);
            let path = if section == "word" {
                format!("word[0].{key}")
            } else {
                format!("{section}.{key}")
            };
            assert_eq!(
                wake(&without(WAKE, header, key)).unwrap_err(),
                format!("{path} is required")
            );
        }
    }

    #[test]
    fn a_key_a_section_does_not_have_is_refused() {
        for (header, path) in [
            ("[wake]", "wake"),
            ("[[word]]", "word[0]"),
            ("[deciding]", "deciding"),
            ("[listening]", "listening"),
            ("[transcription]", "transcription"),
        ] {
            let text = added(WAKE, header, "wurd = 1");
            assert_eq!(
                wake(&text).unwrap_err(),
                format!("{path}.wurd is not a key this understands")
            );
        }
    }

    #[test]
    fn a_transcription_url_whose_authority_holds_user_information_is_refused() {
        for url in [
            "http://owner:secret@127.0.0.1:9",
            "http://owner@127.0.0.1:9/v1",
        ] {
            let refused = wake(&restated(
                WAKE,
                "[transcription]",
                "url",
                &format!("{url:?}"),
            ));
            assert_eq!(
                refused.unwrap_err(),
                "transcription.url holds user information, which is not taken"
            );
        }
        let (_, at_in_path) = wake(&restated(
            WAKE,
            "[transcription]",
            "url",
            "\"http://127.0.0.1:9/a@b\"",
        ))
        .unwrap();
        assert_eq!(at_in_path.unwrap().url, "http://127.0.0.1:9/a@b");
    }

    #[test]
    fn the_shared_parses_name_the_flag_they_are_given() {
        for flag in ["--wake-threshold", "--threshold"] {
            assert_eq!(parse_threshold("0.25", flag), Ok(0.25));
            for t in ["0", "1", "-0.5", "1.5", "NaN", "inf", "half", ""] {
                assert_eq!(
                    parse_threshold(t, flag).unwrap_err(),
                    format!("{flag} {t:?} is not a number inside (0, 1)")
                );
            }
        }
        for flag in ["--wake-gain-db", "--gain-db"] {
            assert_eq!(parse_gain_db("-6.5", flag), Ok(-6.5));
            assert_eq!(parse_gain_db("0", flag), Ok(0.0));
            for db in ["inf", "-inf", "NaN", "loud", "1e400"] {
                assert_eq!(
                    parse_gain_db(db, flag).unwrap_err(),
                    format!("{flag} {db:?} is not a finite number of decibels")
                );
            }
            assert_eq!(
                parse_gain_db("7000", flag).unwrap_err(),
                format!("{flag} 7000: a factor of inf is not finite and above zero")
            );
            assert_eq!(
                parse_gain_db("-7000", flag).unwrap_err(),
                format!("{flag} -7000: a factor of 0 is not finite and above zero")
            );
        }
    }

    #[test]
    fn the_gain_factor_is_ten_to_the_twentieth_of_the_decibels() {
        assert_eq!(gain_factor(0.0), 1.0);
        assert!((gain_factor(20.0) - 10.0).abs() < 1e-12);
        assert!((gain_factor(-6.0) - 0.501_187_233_627_272_2).abs() < 1e-12);
        assert_eq!(gain_factor(7000.0), f64::INFINITY);
    }
}
