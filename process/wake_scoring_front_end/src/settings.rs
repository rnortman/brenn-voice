//! The wake scoring's sections of a settings statement: `[wake]`, every
//! `[[word]]`, `[deciding]` and `[listening]`, read by [`read`] into a
//! [`WakeConfig`], and `[transcription]`, read by [`read_transcribing`] into
//! [`TranscribeArgs`].
//!
//! A word's table holds every property of the word: its `name`, its
//! `model`, the path of the head it is scored by, and its `threshold`, which
//! the scoring takes; its `meaning`, `route`, `channel`
//! and `level_floor_db`, which the deciding takes; and its `phrase`, which a
//! turn and a transcriber take, checked as a [`Phrase`]. A command's
//! `channel` is read as a string this package does not use. Each is read and
//! checked whichever sections are stated beside it. `[wake]` holds the
//! scoring's gain and microphone, `[deciding]` the saying's length and the
//! source, `[listening]` its four figures, `[transcription]` the service's
//! `url` and `model`, the `language`, which goes with every request, and
//! `wake_phrase`, the parts the phrase of the wake word that opened an
//! utterance is sent as.
//!
//! Every key of a stated section is required but `language`, which is
//! optional; a word's `route`, which is required beside
//! `meaning = "address"` and refused beside `meaning = "command"`; and its
//! `channel`, required beside `"command"` and refused beside `"address"`.
//! A key the section does not have is refused by
//! the statement, naming its path. The sections are stated in a chain:
//! `[wake]` and one `[[word]]` or more together, `[deciding]` only with them,
//! `[listening]` only with `[deciding]`, `[transcription]` only with
//! `[listening]`.
//!
//! **Clocks.** `deciding.saying_frames`, `listening.wake_tail_frames`,
//! `listening.command_wait_frames` and `listening.end_silence_frames` are
//! frames of the captured stream's clock; a gain, a threshold, a level floor, a microphone, a source, a
//! phrase, a language, a URL and a name are on no clock.

use std::path::Path;

use ::settings::{Section, Statement, quoted};
use aec_beams_front_end::holds_user_information;
use openai_transcription::{PhraseAs, check_language};
use transcript::{Phrase, PhraseError};
use utterance_capture::Figures;

/// How the wake scoring is configured: what `[wake]` and the words' tables
/// could state. The scoring and the front end refuse what they cannot run
/// when they are built.
#[derive(Debug, Clone, PartialEq)]
pub struct WakeArgs {
    /// One word or more, in the order stated: word `i` is scored by the
    /// models' head `i`.
    pub words: Vec<WordArgs>,
    /// Finite decibels whose factor, [`WakeArgs::gain`], is finite and
    /// above zero.
    pub gain_db: f64,
    /// The array microphone the single-microphone detector scores.
    pub mic: usize,
}

/// One `[[word]]`: every property of one word. The scoring, the policy and a
/// turn refuse what they cannot take when they are built.
#[derive(Debug, Clone, PartialEq)]
pub struct WordArgs {
    /// Not empty. The word's name on every line it is stated on.
    pub name: String,
    /// Not empty: the path of the word's head, an ONNX file, as stated. A
    /// relative path is relative to the process's working directory. Nothing
    /// here opens it.
    pub model: String,
    /// Inside (0, 1). On no clock.
    pub threshold: f32,
    pub meaning: MeaningArg,
    /// Finite decibels of the mean square against full scale whose floor,
    /// [`WordArgs::level_floor`], is finite; `None` for no floor. On no
    /// clock.
    pub level_floor_db: Option<f64>,
    /// What a person says for the word, as stated: text [`Phrase::new`]
    /// takes.
    pub phrase: String,
}

impl WordArgs {
    /// The floor as a mean square, `10^(db / 10)`, at full scale 1; `None`
    /// for no floor.
    pub fn level_floor(&self) -> Option<f32> {
        self.level_floor_db.map(level_floor)
    }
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

/// What a word means when acted on: its table's `meaning`, with its
/// `channel` beside `"command"` and its `route` beside `"address"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MeaningArg {
    /// `"command"`, and the bus channel the granted command is published on,
    /// not empty. The link's table refuses a channel it cannot carry.
    Command(String),
    /// `"address"`, and the route, not empty.
    Address(String),
}

/// How the claims of the words scored are decided: what `[deciding]` could
/// state; each word's meaning and floor are its own, at [`WordArgs`]. The
/// policy refuses what it cannot take when it is built.
#[derive(Debug, Clone, PartialEq)]
pub struct DecideArgs {
    /// Above zero: frames of the captured stream's clock.
    pub saying_frames: u64,
    /// This process's source. On no clock.
    pub source: u32,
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
/// and the listening behind that: what `[wake]`, the words, `[deciding]` and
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
/// **Clocks.** `wake_tail_frames`, `command_wait_frames` and
/// `end_silence_frames` are frames of the captured stream's clock; the gain
/// is on no clock.
#[derive(Debug, Clone, PartialEq)]
pub struct ListenArgs {
    /// Finite decibels whose factor, [`ListenArgs::gain`], is finite and
    /// above zero.
    pub gain_db: f64,
    /// Above zero.
    pub wake_tail_frames: u64,
    /// Above zero.
    pub command_wait_frames: u64,
    /// Frames of the captured stream's clock from the end of an utterance's
    /// speech to its cut; above [`Figures::PORTED`]'s `release_frames`.
    pub end_silence_frames: u64,
}

impl ListenArgs {
    /// The factor `10^(gain_db / 20)`.
    pub fn gain(&self) -> f64 {
        gain_factor(self.gain_db)
    }

    /// The rule's figures: [`Figures::PORTED`] with the two waits
    /// `[listening]` states, and `continuation_frames` of `end_silence_frames`
    /// less `release_frames`, zero where it is not above it, which the rule
    /// refuses.
    pub fn figures(&self) -> Figures {
        Figures {
            wake_tail_frames: self.wake_tail_frames,
            command_wait_frames: self.command_wait_frames,
            continuation_frames: self
                .end_silence_frames
                .saturating_sub(Figures::PORTED.release_frames),
            ..Figures::PORTED
        }
    }
}

/// How the transcribing is configured: what `[transcription]` could state,
/// its `url`, `model`, `language` and `wake_phrase`. The transcriber its
/// caller builds from it refuses what it cannot take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscribeArgs {
    /// The service's base URL, as given.
    pub url: String,
    /// The model, as the service names it.
    pub model: String,
    /// The language spoken, as given, or `None` where not stated. It goes
    /// with every request, whatever kind of utterance it carries.
    pub language: Option<String>,
    /// The parts the phrase of the wake word that opened an utterance is
    /// sent as: `"prompt"`, `"hotwords"`, `"both"` or `"none"`.
    pub wake_phrase: PhraseAs,
}

/// `[wake]`, every `[[word]]`, `[deciding]` and `[listening]`, read: `None`
/// when none of the four is stated. `Err`, in this order: a section stated
/// out of the chain, a refusal inside a word's table, no word, then the key
/// at fault in `[wake]`, `[deciding]` and `[listening]`. The scoring and the
/// policy refuse what they cannot take when they are built, a name stated
/// twice among them.
pub fn read(statement: &mut Statement) -> Result<Option<WakeConfig>, String> {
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
    let words = statement.sections("word", read_word)?;
    if words.is_empty() {
        return Err("[[word]] states no word: one or more is scored".to_owned());
    }
    let (gain_db, mic) = statement.section("wake", |wake| {
        let path = wake.name("gain_db");
        let gain_db = checked_gain_db(wake.finite("gain_db")?, &path)?;
        Ok((gain_db, wake.count("mic")?))
    })?;
    let deciding = statement.optional_section("deciding", |deciding| {
        Ok((
            deciding.count_above_zero("saying_frames")?,
            deciding.count("source")?,
        ))
    })?;
    let listening = statement.optional_section("listening", read_listening)?;
    Ok(Some(WakeConfig {
        scoring: WakeArgs {
            words,
            gain_db,
            mic,
        },
        deciding: deciding.map(|(saying_frames, source)| DecideArgs {
            saying_frames,
            source,
        }),
        listening,
    }))
}

/// `[transcription]`, read: `None` when it is not stated. `url` and `model`
/// are required strings; `language` is an optional string, with no default;
/// `wake_phrase` is required, one of `"prompt"`, `"hotwords"`, `"both"` and
/// `"none"`. `listening` is whether `[listening]` was. `Err` names
/// `[transcription]` stated without `[listening]`, or the key at fault: a URL
/// whose authority holds user information is refused, and so is a `language`
/// of nothing but white space and a `wake_phrase` of another string. The
/// transcriber its caller builds refuses what it cannot take.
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
        let model = transcription.text("model")?;
        let language = transcription.optional_text("language")?;
        if let Some(language) = &language {
            check_language(language)
                .map_err(|e| format!("{}: {e}", transcription.name("language")))?;
        }
        let wake_phrase = transcription.text("wake_phrase")?;
        let wake_phrase = match wake_phrase.as_str() {
            "prompt" => PhraseAs::Prompt,
            "hotwords" => PhraseAs::Hotwords,
            "both" => PhraseAs::Both,
            "none" => PhraseAs::Unsent,
            _ => {
                return Err(format!(
                    "{} {} is not prompt, hotwords, both or none",
                    transcription.name("wake_phrase"),
                    quoted(&wake_phrase)
                ));
            }
        };
        Ok(TranscribeArgs {
            url,
            model,
            language,
            wake_phrase,
        })
    })
}

/// The value `wake_phrase` states for `phrase_as`, as a settings file states
/// it. On no clock.
pub fn wake_phrase_value(phrase_as: PhraseAs) -> &'static str {
    match phrase_as {
        PhraseAs::Prompt => "prompt",
        PhraseAs::Hotwords => "hotwords",
        PhraseAs::Both => "both",
        PhraseAs::Unsent => "none",
    }
}

/// The paths of `words`' heads, as stated and unopened: path `i` is word
/// `i`'s `model`.
pub fn model_paths(words: &[WordArgs]) -> Vec<&Path> {
    words.iter().map(|word| Path::new(&word.model)).collect()
}

/// Each of `words`' name and `model`, as stated: entry `i` is word `i`'s.
pub fn names_and_models(words: &[WordArgs]) -> Vec<(&str, &str)> {
    words
        .iter()
        .map(|word| (word.name.as_str(), word.model.as_str()))
        .collect()
}

/// The key of the `model` of the word at `index` in the order stated,
/// `word[<index>].model`, as every refusal of this reader names it.
pub fn model_key(index: usize) -> String {
    format!("word[{index}].model")
}

/// One `[[word]]`: `name`, not empty; `model`, not empty; `threshold`,
/// inside (0, 1); `meaning`
/// with `route` or `channel`; `level_floor_db`, `"none"` or decibels whose
/// floor is finite; `phrase`, a string [`Phrase::new`] takes.
fn read_word(word: &mut Section) -> Result<WordArgs, String> {
    let name = word.text("name")?;
    if name.is_empty() {
        return Err(format!("{} is empty", word.name("name")));
    }
    let model = word.text("model")?;
    if model.is_empty() {
        return Err(format!("{} is empty", word.name("model")));
    }
    let threshold = checked_threshold(word.finite("threshold")?, &word.name("threshold"))?;
    let meaning = read_meaning(word)?;
    let level_floor_db = word
        .finite_or_none("level_floor_db")?
        .map(|db| checked_level_floor(db, &word.name("level_floor_db")))
        .transpose()?;
    let phrase = word.text("phrase")?;
    match Phrase::new(&phrase) {
        Ok(_) => {}
        Err(error @ PhraseError::NoWord) => {
            return Err(format!(
                "{} {} {error}",
                word.name("phrase"),
                quoted(&phrase)
            ));
        }
        Err(error @ PhraseError::TooLong { .. }) => {
            return Err(format!("{} {error}", word.name("phrase")));
        }
    }
    Ok(WordArgs {
        name,
        model,
        threshold,
        meaning,
        level_floor_db,
        phrase,
    })
}

/// A word's `meaning`, `"command"` or `"address"`: beside `"command"` its
/// `channel`, required and not empty, and no `route`; beside `"address"`
/// its `route`, required and not empty, and no `channel`.
fn read_meaning(word: &mut Section) -> Result<MeaningArg, String> {
    let meaning = word.text("meaning")?;
    let route = word.optional_text("route")?;
    let channel = word.optional_text("channel")?;
    let meaning_path = word.name("meaning");
    let (key, value, other) = match meaning.as_str() {
        "command" => ("channel", channel, ("route", route)),
        "address" => ("route", route, ("channel", channel)),
        _ => {
            return Err(format!(
                "{meaning_path} {} is not command or address",
                quoted(&meaning)
            ));
        }
    };
    let quoted_meaning = quoted(&meaning);
    if other.1.is_some() {
        return Err(format!(
            "{} is not taken with {meaning_path} {quoted_meaning}",
            word.name(other.0)
        ));
    }
    let path = word.name(key);
    match value {
        None => Err(format!(
            "{path} is required with {meaning_path} {quoted_meaning}"
        )),
        Some(value) if value.is_empty() => Err(format!("{path} is empty")),
        Some(value) if key == "channel" => Ok(MeaningArg::Command(value)),
        Some(value) => Ok(MeaningArg::Address(value)),
    }
}

/// `[listening]`: `gain_db`, decibels whose factor is finite and above
/// zero, then `wake_tail_frames` and `command_wait_frames`, each above zero,
/// then `end_silence_frames`, above [`Figures::PORTED`]'s `release_frames`.
fn read_listening(listening: &mut Section) -> Result<ListenArgs, String> {
    let path = listening.name("gain_db");
    let gain_db = checked_gain_db(listening.finite("gain_db")?, &path)?;
    let wake_tail_frames = listening.count_above_zero("wake_tail_frames")?;
    let command_wait_frames = listening.count_above_zero("command_wait_frames")?;
    let end_silence_frames: u64 = listening.count("end_silence_frames")?;
    let release_frames = Figures::PORTED.release_frames;
    if end_silence_frames <= release_frames {
        return Err(format!(
            "{} {end_silence_frames} is not above {release_frames}, the frames of quiet that \
             end a run of speech",
            listening.name("end_silence_frames")
        ));
    }
    Ok(ListenArgs {
        gain_db,
        wake_tail_frames,
        command_wait_frames,
        end_silence_frames,
    })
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
model = "heads/hey_jarvis_v0.1.onnx"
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
end_silence_frames = 19968

[transcription]
url = "http://127.0.0.1:8000"
model = "Systran/faster-whisper-small"
wake_phrase = "prompt"
"#;

    /// What a process that takes the wake sections and `[transcription]`
    /// reads out of `text`, every section taken.
    fn wake(text: &str) -> Result<(Option<WakeConfig>, Option<TranscribeArgs>), String> {
        let mut statement = Statement::parse(text)?;
        let read = read(&mut statement)?;
        let listening = read.as_ref().is_some_and(|r| r.listening.is_some());
        let transcribing = read_transcribing(&mut statement, listening)?;
        statement.finish()?;
        Ok((read, transcribing))
    }

    fn config(text: &str) -> WakeConfig {
        wake(text).unwrap().0.unwrap()
    }

    fn with(header: &str, key: &str, value: &str) -> Result<WakeConfig, String> {
        Ok(wake(&restated(WAKE, header, key, value))?.0.unwrap())
    }

    /// The one word's table of [`WAKE`], from its header to `[deciding]`.
    fn word_table() -> &'static str {
        let start = WAKE.find("\n[[word]]\n").unwrap() + 1;
        let end = WAKE.find("\n[deciding]").unwrap() + 1;
        &WAKE[start..end]
    }

    /// [`WAKE`] with `tables` after it, each a `[[word]]` table.
    fn and_words(tables: &[String]) -> String {
        format!("{WAKE}\n{}", tables.join("\n"))
    }

    /// A command word's table of `name` on `channel`.
    fn command_table(name: &str, channel: &str) -> String {
        word_table()
            .replace("hey_jarvis", name)
            .replace("\"address\"", "\"command\"")
            .replace("route = \"assistant\"", &format!("channel = \"{channel}\""))
    }

    #[test]
    fn the_sections_are_read() {
        let (read, transcribing) = wake(WAKE).unwrap();
        let read = read.unwrap();
        assert_eq!(
            read,
            WakeConfig {
                scoring: WakeArgs {
                    words: vec![WordArgs {
                        name: "hey_jarvis".to_owned(),
                        model: "heads/hey_jarvis_v0.1.onnx".to_owned(),
                        threshold: 0.5,
                        meaning: MeaningArg::Address("assistant".to_owned()),
                        level_floor_db: Some(-55.0),
                        phrase: "hey jarvis".to_owned(),
                    }],
                    gain_db: 20.0,
                    mic: 0,
                },
                deciding: Some(DecideArgs {
                    saying_frames: 9_600,
                    source: 3,
                }),
                listening: Some(ListenArgs {
                    gain_db: -6.0,
                    wake_tail_frames: 8_000,
                    command_wait_frames: 32_000,
                    end_silence_frames: 19_968,
                }),
            }
        );
        assert_eq!(
            transcribing,
            Some(TranscribeArgs {
                url: "http://127.0.0.1:8000".to_owned(),
                model: "Systran/faster-whisper-small".to_owned(),
                language: None,
                wake_phrase: PhraseAs::Prompt,
            })
        );
        let whole = read;
        assert!((whole.scoring.gain() - 10.0).abs() < 1e-12);
        assert_eq!(
            whole.scoring.words[0].level_floor(),
            Some(10_f64.powf(-5.5) as f32)
        );
        let listening = whole.listening.unwrap();
        assert!((listening.gain() - gain_factor(-6.0)).abs() < 1e-12);
        assert_eq!(
            listening.figures(),
            Figures {
                command_wait_frames: 32_000,
                ..Figures::PORTED
            }
        );
        assert_eq!(listening.figures().continuation_frames, 15_872);
        let least = with("[listening]", "end_silence_frames", "4097").unwrap();
        let least = least.listening.unwrap();
        assert_eq!(least.end_silence_frames, 4_097);
        assert_eq!(least.figures().continuation_frames, 1);
        assert_eq!(with("[wake]", "gain_db", "0").unwrap().scoring.gain(), 1.0);
        let quiet = with("[wake]", "gain_db", "-6.5").unwrap();
        assert_eq!(quiet.scoring.gain_db, -6.5);
        assert_eq!(with("[wake]", "mic", "3").unwrap().scoring.mic, 3);
        let command = config(&added(
            &restated(
                &without(WAKE, "[[word]]", "route"),
                "[[word]]",
                "meaning",
                "\"command\"",
            ),
            "[[word]]",
            "channel = \"pod.lights_off\"",
        ));
        assert_eq!(
            command.scoring.words[0].meaning,
            MeaningArg::Command("pod.lights_off".to_owned())
        );
        let none = with("[[word]]", "level_floor_db", "\"none\"").unwrap();
        let none = &none.scoring.words[0];
        assert_eq!((none.level_floor_db, none.level_floor()), (None, None));
        let zero = with("[[word]]", "level_floor_db", "0").unwrap();
        assert_eq!(zero.scoring.words[0].level_floor(), Some(1.0));
        let colon = with("[[word]]", "route", "\"a:b\"").unwrap();
        assert_eq!(
            colon.scoring.words[0].meaning,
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
            ("[[word]]", "model", "\"\"", "word[0].model is empty"),
            ("[[word]]", "model", "7", "word[0].model 7 is not a string"),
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
                "[[word]]",
                "phrase",
                "\"\"",
                "word[0].phrase \"\" holds no letter or digit",
            ),
            (
                "[[word]]",
                "phrase",
                "\" ,!\"",
                "word[0].phrase \" ,!\" holds no letter or digit",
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
                "[listening]",
                "end_silence_frames",
                "4096",
                "listening.end_silence_frames 4096 is not above 4096, the frames of quiet \
                 that end a run of speech",
            ),
            (
                "[listening]",
                "end_silence_frames",
                "0",
                "listening.end_silence_frames 0 is not above 4096, the frames of quiet that \
                 end a run of speech",
            ),
            (
                "[listening]",
                "end_silence_frames",
                "-1",
                "listening.end_silence_frames -1 is not a whole number that fits u64",
            ),
            (
                "[listening]",
                "end_silence_frames",
                "\"1.2 s\"",
                "listening.end_silence_frames \"1.2 s\" is not a whole number",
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
    fn a_route_goes_with_an_address_and_a_channel_with_a_command() {
        assert_eq!(
            wake(&without(WAKE, "[[word]]", "route")).unwrap_err(),
            "word[0].route is required with word[0].meaning \"address\""
        );
        assert_eq!(
            wake(&added(WAKE, "[[word]]", "channel = \"pod.c\"")).unwrap_err(),
            "word[0].channel is not taken with word[0].meaning \"address\""
        );
        assert_eq!(
            with("[[word]]", "meaning", "\"command\"").unwrap_err(),
            "word[0].route is not taken with word[0].meaning \"command\""
        );
        let command = command_table("alexa", "pod.c");
        assert_eq!(
            wake(&and_words(&[command.replace("channel = \"pod.c\"\n", "")])).unwrap_err(),
            "word[1].channel is required with word[1].meaning \"command\""
        );
        assert_eq!(
            wake(&and_words(&[command.replace("\"pod.c\"", "\"\"")])).unwrap_err(),
            "word[1].channel is empty"
        );
        assert_eq!(
            wake(&and_words(&[command.replace("\"pod.c\"", "7")])).unwrap_err(),
            "word[1].channel 7 is not a string"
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
        assert!(read.unwrap().listening.is_some());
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
    fn one_word_or_more_is_scored() {
        let none = cut(WAKE, "[[word]]").replace("[wake]\n", "word = []\n\n[wake]\n");
        assert_eq!(
            wake(&none).unwrap_err(),
            "[[word]] states no word: one or more is scored"
        );
        let second = word_table()
            .replace("hey_jarvis", "alexa")
            .replace("\"assistant\"", "\"other\"")
            .replace("0.5", "0.6");
        let three = config(&and_words(&[
            second.clone(),
            command_table("hey_mycroft", "pod.lights_off"),
        ]));
        let words = &three.scoring.words;
        assert_eq!(
            words.iter().map(|w| w.name.as_str()).collect::<Vec<_>>(),
            ["hey_jarvis", "alexa", "hey_mycroft"]
        );
        assert_eq!(words[1].threshold, 0.6);
        assert_eq!(words[1].meaning, MeaningArg::Address("other".to_owned()));
        assert_eq!(
            words[2].meaning,
            MeaningArg::Command("pod.lights_off".to_owned())
        );
        let refused = and_words(&[second.replace("0.6", "2")]);
        assert_eq!(
            wake(&refused).unwrap_err(),
            "word[1].threshold 2 is not a number inside (0, 1)"
        );
        let unknown = and_words(&[second, format!("{}wurd = 1\n", word_table())]);
        assert_eq!(
            wake(&unknown).unwrap_err(),
            "word[2].wurd is not a key this understands"
        );
    }

    #[test]
    fn each_word_s_model_is_its_path_and_named_by_its_key() {
        let named = restated(word_table(), "[[word]]", "name", "\"alexa\"");
        let second = restated(&named, "[[word]]", "model", "\"/heads/alexa.onnx\"");
        let two = config(&and_words(&[second]));
        let words = &two.scoring.words;
        assert_eq!(
            model_paths(words),
            [Path::new(&words[0].model), Path::new("/heads/alexa.onnx")]
        );
        assert_eq!(
            names_and_models(words),
            [
                (words[0].name.as_str(), words[0].model.as_str()),
                ("alexa", "/heads/alexa.onnx")
            ]
        );
        let empty = restated(&named, "[[word]]", "model", "\"\"");
        assert_eq!(
            wake(&and_words(&[empty])).unwrap_err(),
            format!("{} is empty", model_key(1))
        );
    }

    #[test]
    fn each_key_is_required() {
        for (header, key) in [
            ("[wake]", "gain_db"),
            ("[wake]", "mic"),
            ("[[word]]", "name"),
            ("[[word]]", "model"),
            ("[[word]]", "phrase"),
            ("[[word]]", "threshold"),
            ("[[word]]", "meaning"),
            ("[[word]]", "level_floor_db"),
            ("[deciding]", "saying_frames"),
            ("[deciding]", "source"),
            ("[listening]", "gain_db"),
            ("[listening]", "wake_tail_frames"),
            ("[listening]", "command_wait_frames"),
            ("[listening]", "end_silence_frames"),
            ("[transcription]", "url"),
            ("[transcription]", "model"),
            ("[transcription]", "wake_phrase"),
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

    /// What `[transcription]` reads as in [`WAKE`] with `lines` added to it.
    fn transcription_with(lines: &[&str]) -> Result<TranscribeArgs, String> {
        let text = lines.iter().fold(WAKE.to_owned(), |text, line| {
            added(&text, "[transcription]", line)
        });
        Ok(wake(&text)?.1.unwrap())
    }

    #[test]
    fn the_language_is_read_where_stated() {
        assert_eq!(transcription_with(&[]).unwrap().language, None);
        let en = transcription_with(&["language = \"en\""]).unwrap();
        assert_eq!(en.language.as_deref(), Some("en"));
        let long = format!("language = \"{}\"", "a".repeat(2_000));
        assert!(transcription_with(&[&long]).is_ok());
        for value in ["\"\"", "\" \\t \""] {
            assert_eq!(
                transcription_with(&[&format!("language = {value}")]).unwrap_err(),
                "transcription.language: the language is given and holds nothing but white space",
                "{value}"
            );
        }
        assert_eq!(
            transcription_with(&["language = 1"]).unwrap_err(),
            "transcription.language 1 is not a string"
        );
    }

    #[test]
    fn each_wake_phrase_reads_and_another_is_refused() {
        for (value, phrase_as) in [
            ("prompt", PhraseAs::Prompt),
            ("hotwords", PhraseAs::Hotwords),
            ("both", PhraseAs::Both),
            ("none", PhraseAs::Unsent),
        ] {
            let read = wake(&restated(
                WAKE,
                "[transcription]",
                "wake_phrase",
                &format!("\"{value}\""),
            ))
            .unwrap()
            .1
            .unwrap();
            assert_eq!(read.wake_phrase, phrase_as, "{value}");
            assert_eq!(wake_phrase_value(phrase_as), value);
        }
        for (value, why) in [
            (
                "\"Prompt\"",
                "transcription.wake_phrase \"Prompt\" is not prompt, hotwords, both or none",
            ),
            (
                "\"\"",
                "transcription.wake_phrase \"\" is not prompt, hotwords, both or none",
            ),
            ("1", "transcription.wake_phrase 1 is not a string"),
        ] {
            assert_eq!(
                wake(&restated(WAKE, "[transcription]", "wake_phrase", value)).unwrap_err(),
                why,
                "{value}"
            );
        }
    }

    #[test]
    fn prompt_and_hotwords_are_refused_as_keys_it_does_not_have() {
        for key in ["prompt", "hotwords"] {
            assert_eq!(
                transcription_with(&[&format!("{key} = \"Hey Jarvis,\"")]).unwrap_err(),
                format!("transcription.{key} is not a key this understands")
            );
        }
    }

    #[test]
    fn a_phrase_too_long_is_refused_naming_its_key() {
        let most = "a".repeat(1_024);
        let at_cap = with("[[word]]", "phrase", &format!("\"{most}\"")).unwrap();
        assert_eq!(at_cap.scoring.words[0].phrase, most);
        let over = "a".repeat(1_025);
        assert_eq!(
            with("[[word]]", "phrase", &format!("\"{over}\"")).unwrap_err(),
            "word[0].phrase is 1025 bytes, more than 1024"
        );
        let mute = word_table()
            .replace("hey_jarvis", "alexa")
            .replace("\"hey jarvis\"", "\"?\"");
        assert_eq!(
            wake(&and_words(&[mute])).unwrap_err(),
            "word[1].phrase \"?\" holds no letter or digit"
        );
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
