//! The contract document: what the brain is told to send back.
//!
//! It lives beside the reply reader on purpose. The instructions and the
//! parser can only diverge if someone edits one of them alone, and here that
//! is one library.

use crate::{BargeSpeech, Invalid, finite};

/// The channel names the contract document names for its reader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractChannels {
    /// Where utterances are published: where they arrive, from the reader's
    /// side.
    pub utterances: String,
    /// Where the reader publishes replies.
    pub replies: String,
    /// Where wake nudges are published, when they are published at all.
    pub wake: Option<String>,
    /// Where the reader publishes announcements, speech nobody asked for;
    /// `None` when the pod takes none, and the document then says nothing of
    /// them.
    pub announcements: Option<String>,
}

/// Whether the caller measures a level for its utterances.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContractLevels {
    /// Its utterances carry a `level` object where a measurement was taken,
    /// and its volume state is given that level.
    Carried,
    /// Nothing measures one: no utterance carries a `level` object and the
    /// volume state is given none.
    Absent,
}

/// The volume facts the contract document states: the operator's bounds, the
/// automatic policy a pod starts from, and whether its utterances carry a
/// measured level. Every number is decibels except the ambient reference,
/// which is dBFS.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContractVolume {
    min_db: f32,
    max_db: f32,
    auto: bool,
    k_ambient: f32,
    ambient_ref_dbfs: f32,
    auto_min_db: f32,
    auto_max_db: f32,
    levels: ContractLevels,
}

impl ContractVolume {
    /// The facts, or [`Invalid::NonFinite`] naming the first number that is
    /// not finite.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        min_db: f32,
        max_db: f32,
        auto: bool,
        k_ambient: f32,
        ambient_ref_dbfs: f32,
        auto_min_db: f32,
        auto_max_db: f32,
        levels: ContractLevels,
    ) -> Result<Self, Invalid> {
        finite("min_db", min_db)?;
        finite("max_db", max_db)?;
        finite("k_ambient", k_ambient)?;
        finite("ambient_ref_dbfs", ambient_ref_dbfs)?;
        finite("auto_min_db", auto_min_db)?;
        finite("auto_max_db", auto_max_db)?;
        Ok(Self {
            min_db,
            max_db,
            auto,
            k_ambient,
            ambient_ref_dbfs,
            auto_min_db,
            auto_max_db,
            levels,
        })
    }
}

/// The barge facts the contract document states: what the pod is configured
/// to do with sustained speech over a reply that carries no `<barge/>`
/// marker, and whether it is deaf to speech over its own playback, in which
/// case a marker asking for `cut` is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContractBarge {
    pub speech: BargeSpeech,
    pub deaf: bool,
}

/// What the contract document may tell its reader to ask for. All are
/// deployment facts, so the document states the ones the caller holds rather
/// than an example of them.
#[derive(Debug, Clone, PartialEq)]
pub struct ContractTerms {
    /// Pose names the reader may name. Empty renders as `(none)`.
    pub poses: Vec<String>,
    /// Motion names the reader may name. Empty renders as `(none)`.
    pub motions: Vec<String>,
    /// How long a promised continuation is waited for, in whole seconds as the
    /// caller states them. The document promises it; the caller keeps it equal
    /// to the wait it enforces, on whatever clock it enforces it.
    pub continued_wait_s: u64,
    /// How long a message lives that carries no `<lifetime/>` marker, in
    /// whole seconds as the caller states them; the caller keeps it equal to
    /// the lifetime it enforces, by [`crate::lifetime_seconds`].
    pub lifetime_s: u64,
    /// The most a `<lifetime/>` marker is honoured for, in whole seconds as
    /// the caller states them; the caller keeps it equal to the limit it
    /// enforces, by [`crate::lifetime_seconds`].
    pub most_lifetime_s: u64,
    /// Whether the caller sends the `dropped`, `missed` and `restarted`
    /// reports; the document describes them only where it does.
    pub reports: bool,
    /// The volume facts; `None` when the caller has no volume state, and the
    /// document then has no volume section.
    pub volume: Option<ContractVolume>,
    /// The barge facts; `None` when the caller takes no `<barge/>` marker,
    /// and the document then has no barge section.
    pub barge: Option<ContractBarge>,
}

/// The contract document, written at the language model that answers on the
/// bus, not at a human reading reference documentation. It is prompt-style:
/// direct imperatives, the exact markers to emit, and a worked example. The
/// channel names, the movement vocabulary, the continuation wait, the
/// lifetimes, the volume facts and whether the reports are sent are its
/// dynamic content.
///
/// `terms.continued_wait_s`, `terms.lifetime_s` and `terms.most_lifetime_s`
/// are durations in whole seconds as the caller states them, written as
/// promises; nothing here measures them or reads a clock. A lifetime is told
/// to the brain as counted from a message's publish, or its release for one
/// it scheduled, on the bus server's wall clock.
pub fn contract(channels: &ContractChannels, terms: &ContractTerms) -> String {
    let wake_section = match &channels.wake {
        Some(wake) => format!(
            "\n\
             A `{{\"type\": \"wake\", \"pod\": \"...\"}}` notice may arrive on `{wake}`: a wake\n\
             word just fired on that pod and a command may follow within a few seconds. Nothing\n\
             has been asked yet. Do not reply to it. It exists so you can start warming up.\n"
        ),
        None => String::new(),
    };
    let continued_s = terms.continued_wait_s;
    let lifetime_s = terms.lifetime_s;
    let most_lifetime_s = terms.most_lifetime_s;
    let markers = format!(
        "\
# The markers

  <reply to=\"N\"/>        first thing in a reply; N is the utterance id you answer.
  <continued/>           at the end of a partial reply when another message
                         follows. The pod waits about {continued_s} seconds for it and
                         the robot stays attentive; a continuation you never send
                         simply ends the turn.
  <listen/>              at the end of a reply, to keep the microphone open so the
                         person can keep talking without the wake word.
  <pose name=\"P\" speed=\"S\"/>      move the head to pose P and stay there for the
                                  rest of the reply. S is optional, 1.0 is the
                                  pose's own pace, 0.25–2.0.
  <motion name=\"M\" speed=\"S\"/>    play motion M over the current pose, once. A
                                  second motion replaces one still playing. S as
                                  above.
  <lifetime s=\"N\"/>      how long this message stays worth acting on, in
                         whole seconds from when you publish it (from its
                         release, for one you scheduled). Without it a
                         message lives {lifetime_s} seconds; the pod honours
                         at most {most_lifetime_s}. A message that reaches
                         the pod older than that is not spoken.

Poses you may name: {poses}.
Motions you may name: {motions}.
",
        poses = name_list(&terms.poses),
        motions = name_list(&terms.motions),
    );
    let volume = terms
        .volume
        .as_ref()
        .map(|volume| volume_section(volume, channels.announcements.is_some(), terms.reports))
        .unwrap_or_default();
    let barge = terms.barge.as_ref().map(barge_section).unwrap_or_default();
    let announcements = channels
        .announcements
        .as_deref()
        .map(|channel| {
            announcements_section(
                channel,
                &channels.replies,
                terms.barge.is_some(),
                terms.reports,
            )
        })
        .unwrap_or_default();
    let reports = if terms.reports {
        reports_section(&channels.replies, channels.announcements.as_deref())
    } else {
        String::new()
    };
    format!(
        "{INTRO}\n\
         Utterances from the pods arrive on the channel `{utterances}`.\n\
         Publish every reply on the channel `{replies}`.\n\
         {wake_section}{ARRIVES}{reports}{BODY}\n{markers}\n{volume}{barge}{announcements}{TAIL}",
        utterances = channels.utterances,
        replies = channels.replies,
    )
}

/// The `# Talking over a reply` section: the marker, what each value does,
/// that it governs the reply that carries it and no other, what the pod is
/// configured with, what an utterance by way of it means, and, where the pod
/// is deaf, that `cut` is refused.
fn barge_section(b: &ContractBarge) -> String {
    let deaf = if b.deaf {
        "\nThis pod does not listen while it speaks: a marker asking for `cut` is\n\
         refused, and only the wake word stops a reply.\n"
    } else {
        ""
    };
    format!(
        "\
# Talking over a reply

  <barge speech=\"cut\"/>    a person who talks over this reply stops it without the
                           wake word. What they said arrives as an utterance whose
                           `via` is `barge`, with `interrupted` saying how much of
                           the reply was heard.
  <barge speech=\"off\"/>    only the wake word stops this reply.

A marker governs the reply that carries it and no other: from the message that
carries it to the end of that reply, its continuation messages included, unless
a later one carries another marker, which then governs from there.

This pod is configured with `{configured}`, and a reply with no marker gets that.
So send a marker on each reply that should differ, as you send `<listen/>` on
each reply that wants the microphone kept open; a reply sent without one falls
back to the configuration.

An utterance whose `via` is `barge` came with no wake word. It may not have been
meant for the pod: someone in the room may have been talking to someone else.
{deaf}
",
        configured = b.speech.name(),
    )
}

/// The `# Announcements` section: where speech nobody asked for is
/// published, how it is written, when it is spoken and what can befall it,
/// and that a reply for no pending turn is dropped; where the caller takes
/// `<barge/>` (`barge`), that it does nothing there; where it sends the
/// reports (`reports`), which drops a `dropped` message tells.
fn announcements_section(channel: &str, replies: &str, barge: bool, reports: bool) -> String {
    let barge = if barge {
        " `<barge/>` does nothing there either: only the wake word cuts an\n\
         announcement."
    } else {
        ""
    };
    let reports = if reports {
        " When one is not spoken because it was too old, possibly\n\
         replayed or one too many, a `dropped` message says so; nothing is sent back\n\
         for one cut off or lost at the loudspeaker."
    } else {
        ""
    };
    format!(
        "\
# Announcements

To say something nobody asked for (a timer that ran out, a reminder, dinner),
publish it on the channel `{channel}`, never on `{replies}`. A message published
on `{replies}` when no turn is pending is dropped and never spoken.

Write an announcement as you write a reply: plain speech. Do not start it with
`<reply/>`: it answers no utterance. `<volume/>` works in it as in a reply, and
so does `<listen/>`: once the announcement has been spoken to its end, the pod
keeps the microphone open so the person can answer without the wake word, and
what they say arrives as an utterance like any other. It listens where it last
heard the wake word, so it does not listen before it has heard one, nor when
someone is already talking to it. `<continued/>` does nothing there: an
announcement is one message.{barge}

The pod speaks an announcement once nobody is talking to it or being answered
by it, so it may wait. A few may wait; one more beyond those is dropped, and one
that waits past its lifetime is dropped. One published while the pod is not
connected is spoken when the pod is back if it is still within its lifetime. A
person can cut it off with the wake word.{reports}

",
    )
}

/// The part of `# What arrives` that states the `dropped`, `missed` and
/// `restarted` reports, each of which is never to be answered on `replies`,
/// and that a reply published again is spoken only while its turn waits;
/// where the caller takes announcements (`announcements`), that what is still
/// worth saying of a reply can be published there.
fn reports_section(replies: &str, announcements: Option<&str>) -> String {
    let announced = announcements
        .map(|channel| {
            format!(
                "\nWhat of such a reply is still worth saying can be published on `{channel}`,\n\
                 as an announcement."
            )
        })
        .unwrap_or_default();
    format!(
        "
`{{\"type\": \"dropped\", ...}}` — the pod did not act on a message you published:
it did not speak it, nor do what its markers ask, though it applied the
message's volume settings all the same. Fields:

  pod          which pod.
  room         which room that pod is in.
  kind         `reply` or `announcement`.
  channel      the channel you published the message on.
  message_id   the id the bus gave the message when you published it.
  published    when you published it: a UTC time with milliseconds, such as
               `2026-12-07T23:41:05.123Z`.
  reason       `expired`: the pod could not act on it in time, and did not.
               `replayed`: the pod had just started and cannot tell whether it
               said this before it restarted; `age_ms` against `lifetime_s`
               says whether it is still worth saying.
               `backlogged`: too many announcements were waiting.
  age_ms       how old the message was, in milliseconds, when the pod gave up
               acting on it.
  lifetime_s   the message's lifetime, in seconds.
  text         the message as you published it, markers and all. Present with
               `cut` true when it was too long to send back whole and is cut
               short.

Publish the message again if it is still worth saying. Never reply to this
message on `{replies}`. A reply is spoken only while the turn it names is
waiting for it, and no turn the pod had before it restarted is. A reply
published again after its turn stopped waiting is dropped, and no `dropped`
message comes for it.{announced}

`{{\"type\": \"missed\", ...}}` — messages you published may never have reached the
pod. Carries `pod`, `room`, `kind`, `channel` as above, and:

  cause        `beyond_retained`: the pod was away longer than the bus keeps
               messages for it. `epoch_changed`: the bus started the channel
               afresh. `window_full`: when the pod came back, the bus handed it
               as many messages as it hands at most, none of which the pod had
               read. `overflow`: see below.
  after        the publish time of the last message the pod read on the
               channel, as `published` is written; absent where it has read
               none since it started.
  before       the publish time of the oldest message the bus then handed it;
               absent where it handed none.
  lost         for `overflow` only: how many messages the bus dropped.

For every cause but `overflow`, messages published on that channel between
`after` and `before` may never have reached the pod, and no `dropped` message
comes for them: across such a stretch, the absence of a `dropped` message is
no proof that a message was spoken.

For `overflow`, the pod was connected, and the bus dropped messages on that
channel before the pod took them. `lost` is how many, by the bus's count. They
are the `lost` messages that came onto the channel directly ahead of the one
published at `before`, and all of them came after the one published at
`after`; a message you scheduled comes onto the channel at its release. None
of them reached the pod: none was spoken, no setting a marker in them carried
was applied, and no `dropped` message comes for any of them.

Publish again what is still worth saying, and any standing setting you still
want. Never reply to this message on `{replies}`.

`{{\"type\": \"restarted\", \"pod\": \"...\", \"room\": \"...\"}}` — the pod started. Every
standing setting a marker set is back at the pod's configuration, save what
markers in the messages the bus replayed to it set, and the bus handed it only
the newest few messages of each channel. The next utterance's `volume` object
says where it stands. Never reply to this message on `{replies}`.
"
    )
}

/// The `# Volume` section: the marker, its attributes, the bounds and
/// defaults, where the live state is reported, and what the `level` object
/// carries or that there is none; where it carries one and the caller takes
/// announcements (`announced`), that an announcement is adjusted by the room
/// as last heard; when standing attributes take effect and which of two
/// stands; where the caller sends the reports (`reports`), that a restart is
/// told.
fn volume_section(v: &ContractVolume, announced: bool, reports: bool) -> String {
    let levels = match (v.levels, announced) {
        (ContractLevels::Carried, true) => format!("{LEVEL_CARRIED}{LEVEL_ANNOUNCEMENTS}"),
        (ContractLevels::Carried, false) => LEVEL_CARRIED.to_owned(),
        (ContractLevels::Absent, _) => LEVEL_ABSENT.to_owned(),
    };
    let restart = if reports {
        "\n                           A restart is told to you as a `restarted` message."
    } else {
        ""
    };
    format!(
        "\
# Volume

All volume numbers are decibels relative to the voice's natural level: 0 is as
produced, negative is quieter, positive is louder. The operator allows
{min} to {max} dB; anything outside that is clamped, whatever you ask.

  <volume db=\"N\"/>         play this message's speech at N dB. This message only.
  <volume hold=\"N\"/>       set the pod's standing volume to N dB. It stays until you
                           change it or the pod restarts.{restart}
  <volume auto=\"on\"/>      let the pod adjust the volume to how loud the room is
                           (\"off\" turns that off). Starts {auto_state}.
  <volume k_ambient=\"A\" ambient_ref=\"B\"/>
                           tune the automatic adjustment: A dB louder per dB the
                           room is above B dBFS, and A dB quieter per dB it is
                           below. B is the room level at which speech plays at the
                           standing volume. Defaults: A {k_ambient}, B {ambient_ref}.
  <volume min=\"L\" max=\"H\"/> limit how far the automatic adjustment may move the
                           volume, L below to H above the standing volume.
                           Defaults: {auto_min} and {auto_max}. L must not exceed H.

Attributes combine in one marker: `<volume hold=\"-10\" auto=\"off\"/>`. Use one
`<volume/>` per message and put every attribute in it: when a message has more,
only the last is acted on and the others are discarded. A marker can be a whole
message with no speech. A standing change takes effect from the message that
carries it: earlier messages of the same reply keep the volume they were sent
under, so put the marker in the message where the change should start. A
marker's standing attributes (all but `db`) take effect when the pod reads the
message, whether or not and whenever it is spoken. Of two messages that set the
same attribute, the one published later stands, in whatever order they reach
the pod.

Every utterance carries a `volume` object with the pod's current state:
`held_db` (the standing volume), `auto`, `level_source`, `k_ambient`,
`ambient_ref_dbfs`, `auto_min_db`, `auto_max_db`, and the operator's `min_db`
and `max_db`. Read it rather than assuming your last marker took effect.

{levels}
",
        min = v.min_db,
        max = v.max_db,
        auto_state = if v.auto { "on" } else { "off" },
        k_ambient = v.k_ambient,
        ambient_ref = v.ambient_ref_dbfs,
        auto_min = v.auto_min_db,
        auto_max = v.auto_max_db,
    )
}

/// The volume section's paragraph for a caller whose utterances carry a
/// `level` object.
const LEVEL_CARRIED: &str = "\
Every utterance also carries a `level` object saying how loudly you were
addressed and how loud the room was: `speech_dbfs` (how loudly you were
addressed, in dB below full scale: the wake phrase for an utterance that
followed one, the utterance's own speech for a follow-up; null when it could
not be measured; it does not drive the volume), `ambient`
(`dbfs`: the room's level over up to the last ten seconds in which the pod was
silent and nobody was addressing it; `blocks`: how many 100 ms readings that
rests on; `age_ms`: how old the newest of them is; `carried`: true when nothing
recent was usable and this is the last good reading; null when the room has
never been heard), `source` — `raw_mic`, an unprocessed microphone, or
`beam`, the processed speech channel, whose loudness is flattened and means
little — and `room`: `held` counts the 100 ms readings on hand from before
you spoke, and `playing`, `addressed` and `dead` how many of them were set
aside because the pod was speaking, because someone was addressing it, or
because the microphone was dead; when `ambient` is null, it is why. It is
absent when no measurement was taken. The automatic adjustment reads
`ambient`; with `level_source` `raw_mic` it ignores a `beam` reading, and a
reading five minutes old or more no longer counts.
";

/// The sentence that ends [`LEVEL_CARRIED`]'s paragraph for a caller that
/// takes announcements.
const LEVEL_ANNOUNCEMENTS: &str = "\
An announcement answers no utterance: the automatic adjustment moves it by the
room's level as the pod last heard it when it comes to speak the announcement,
read as `ambient` is.
";

/// The sentence that stands in the volume section in place of
/// [`LEVEL_CARRIED`] for a caller that measures no level.
const LEVEL_ABSENT: &str = "\
This pod does not measure the room: no utterance carries a `level` object, and
the automatic adjustment changes nothing, whether it is on or off.
";

/// A vocabulary line's names, or `(none)` when there are none: the reader is
/// told the list is empty rather than left to guess that a missing line means
/// anything goes.
fn name_list(names: &[String]) -> String {
    if names.is_empty() {
        "(none)".to_string()
    } else {
        names.join(", ")
    }
}

const INTRO: &str = "\
You are the voice of a home speech pod. Every message you publish on the response
channel is synthesized and spoken aloud to whoever is standing in the room, so
write speech: plain sentences, no markdown, no lists, no emoji, no stage
directions, nothing that only makes sense on a screen. Write like people speak,
not like they write: Long sentences create response latency; every syllable must
be spoken, and that takes real time. Be concise, be informal, no extra scaffolding.
";

/// The `# What arrives` section, up to the reports where the caller sends
/// them; [`BODY`] goes on from there.
const ARRIVES: &str = "
# What arrives

Each message on the utterance channel is one JSON object with a `type` field.

`{\"type\": \"utterance\", ...}` — somebody spoke to a pod. Answer it. Fields:

  utterance    id for this turn. Your reply must name it.
  pod          which pod heard the speech.
  room         which room that pod is in.
  speaker      who was recognized speaking, when known; absent when not.
  text         the speech-to-text transcript. This is what to answer.
  via          what opened the microphone for this speech: `wake`, the wake
               word; `listen`, kept open by your `<listen/>`;
               `barge`, speech over your reply that cut it, with no wake word.
  interrupted  present only when this person cut your previous reply off
               mid-sentence. See below.

`{\"type\": \"interruption\", ...}` — you were cut off mid-reply, and no usable
command came out of the speech that cut you, or nothing was said after cutting
you. Carries `pod`, `room`, and
`interrupted`. Never reply to this message. No turn is pending, so anything you
publish in response to it is dropped. Note it and wait.
";

const BODY: &str = "
# The `interrupted` object

  utterance    id of the turn whose reply was cut off — one of your earlier answers.
  heard_ms     milliseconds of that reply the listener heard before the cut.
  total_ms     length of the part of that reply that had started to play.
  heard_text   best-effort estimate of the words of that part they actually heard,
               or null when there is no estimate. It is an estimate from timing,
               not a recording: do not quote it back as if it were exact.

Where it appears is the whole difference:

- Inside an `utterance`: they cut you off AND then said this. Answer the new
  `text`, and use the estimate to know what they had already heard so you do not
  repeat it.
- As a standalone `interruption`: they cut you off and nothing usable was
  captured. They may not even have been talking to you. Say nothing.

# What to publish

Publish the words to be spoken, with control markers inline. The body is text, not
JSON, and not XML — only the markers below are lifted out of it.

Start every reply with `<reply to=\"N\"/>`, where N is the `utterance` field of the
message you are answering. That is the only way the pod knows which turn your words
belong to. Then write what should be said.

The pod sends:

  {\"type\": \"utterance\", \"utterance\": \"41\", \"pod\": \"kitchen\", \"room\": \"kitchen\",
   \"text\": \"what's the weather like\"}

You publish:

  <reply to=\"41\"/>Sixty-eight and clear right now, with rain expected after nine.

# Answering in parts

The only feedback a user gets that you're working on something is if you say something.
So before doing any thinking, searching, or tool calls, answer quickly to acknowledge
that you're working, in a few words, followed by `<continued/>` to hold the line open.

For long responses, chunk them up with `<continued/>`, one message per chunk, because
that lets the TTS start running, so the speech runs while you generate the remaining
tokens.

  <reply to=\"42\"/>Let me check the forecast.<continued/>
  <reply to=\"42\" continued=\"true\"/>Sixty-eight and clear, with rain after nine.

The last message of a turn must NOT carry `<continued/>`: that marker is a promise
of another message, and the pod waits for it before the turn is over.
";

const TAIL: &str = "\
One reply per turn, plus its continuations. Anything else tag-shaped is stripped
out of the speech and reported as an error, so do not invent markers and do not
wrap your reply in XML or markdown.

# Remember that STT is imperfect

You'll often see STT errors. You may need to infer what the user really said,
especially with similar-sounding words.
";
