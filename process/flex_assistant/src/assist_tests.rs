//! The process's wiring without a card: [`assist`] called with a scripted
//! stream's facts, and `flex_card`'s loop run over that stream behind it,
//! with the recording in a real directory, the replies played into a
//! [`FakeOut`], a bus server and the two services bound on the loopback
//! address. The stream is the committed wake phrase and command across two
//! microphones and then silence; the test answers the utterance's publish
//! with a reply on the replies channel, and stops the run once the turn has
//! ended. The record the run wrote is then replayed with the recording.
//!
//! The capture never waits for the pipeline, and a script runs faster than
//! real time, so the script paces itself: each turn of it waits until the
//! pipeline has been handed every block before it, so the relay takes every
//! block, and the recorder's writer is paced likewise
//! ([`Scripted::pace_writer`](scripted_card::Scripted::pace_writer)). In the
//! silence after the command, from its first end where it is said twice,
//! each turn waits a millisecond, so the services and the bus answer within
//! a bounded count of blocks.
//!
//! **Clocks.** Every frame index is of the scripted capture's clock, stream
//! `scripted_card::STREAM_KEY` and clock `scripted_card::CLOCK_ID` at
//! 16 kHz, in the epoch
//! [`EPOCH_ID`], from frame 0, one block of [`PERIOD`] frames at each turn.
//! The pipeline's `now` and the lines' readings are this host's, as the
//! process reads them; the test compares none of them, and the replay hands
//! the recorded ones.

use std::cell::RefCell;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::rc::Rc;
use std::sync::Mutex;
use std::time::Instant;

use aec_beams_front_end::replay::{EndKind, ReplayEnd};
use alsa_pcm::{Opened, StreamGranted};
use audio_input::{ChannelLevel, ChannelRole, SampleFormat};
use audio_output::{Drained, PlaybackFault};
use bus::{Body, Refusal};
use loopback_bus::{Delivery, PublishAnswer, Read, Script, Server as BusServer};
use loopback_http::{Behavior, Server as HttpServer};
use operator_view::{Item, Shown, State, View};
use recorded_series::{Shared, from_checkpoint, of, parsed, without_checkpoints};
use scripted_card::{
    EPOCH_ID, FakeOut, Pace, Paced, RECORD_ID, Turn, act, counted_dir_record, scripted_at,
    stop_flag,
};
use serde_json::Value;
use settings::quoted;
use statement_text::{added, restated, written};

use super::*;
use crate::cli::tests::whole;
use crate::main_tests::{pinned_heads, pinned_models};

/// The capture's rate, and one period at it, in frames.
const RATE: u32 = 16_000;
const PERIOD: u32 = 320;

/// The scripted stream's channels, as `card.roles` names them.
static ROLES: [ChannelRole; 4] = [
    ChannelRole::PlaybackReference,
    ChannelRole::Beam { index: 1 },
    ChannelRole::Microphone { index: 0 },
    ChannelRole::Microphone { index: 1 },
];

/// Silence before the phrase, between the phrase and the command, and after
/// the command, in frames.
const BEFORE: usize = 40_000;
const PAUSE: usize = 8_000;
const AFTER: usize = 16_000;
/// The plane wave from 60 degrees reaches microphone 1 first and microphone
/// 0 this many frames later: the spacing times cos 60 degrees.
const ACROSS: usize = 2;

/// The most periods of silence after the command a run is given before it
/// is stopped as having failed, and the most time.
const MOST_SILENCE: usize = 15_000;
const DEADLINE: Duration = Duration::from_secs(60);

/// What the transcriber hears.
const TRANSCRIPT: &str = r#"{"text":"what time is it"}"#;

/// The reply the test publishes, and the synthesiser's speech for it: one
/// channel at the capture's rate, every sample the same.
const REPLY: &str = "It is noon.";
const REPLY_FRAMES: usize = 1_600;
const REPLY_SAMPLE: i16 = 10_000;
/// `volume.db`, the standing volume a reply with no `<volume/>` marker
/// plays at, and what [`REPLY_SAMPLE`] comes to under it, with the rounding
/// the gain may do. The line's bounds hold it and its automatic adjustment
/// is off.
const VOLUME_DB: &str = "-6";
const REPLY_PLAYED: std::ops::RangeInclusive<i16> = 5_000..=5_025;
/// A `<volume/>` marker asking one message's gain, and what
/// [`REPLY_SAMPLE`] comes to under it.
const MARKED: &str = r#"<volume db="-12"/>"#;
const MARKED_PLAYED: std::ops::RangeInclusive<i16> = 2_500..=2_525;

/// How a run ends.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ending {
    /// The test raises the stop once the turn has ended.
    Stop,
    /// The bus server refuses the credential once the turn has ended, and
    /// drops the attachment.
    BusRejects,
    /// The turn record's writer fails every write once it has written this
    /// many lines.
    RecordFailsAfter(usize),
    /// The test raises the stop once the record holds what the transcriber
    /// answered.
    StopOnceHeard,
    /// Once the turn has ended and the record holds the announcements
    /// hold's answer, the test publishes [`ANNOUNCEMENT`] on
    /// [`ANNOUNCEMENTS`], and raises the stop once the announcement has
    /// ended. The route states the channel.
    Announce,
    /// The statement states a second word, [`COMMAND_WORD`], a command on
    /// [`COMMANDS`], and the stream says it [`GAP`] frames before the
    /// phrase; the test raises the stop once the turn has ended.
    Commanded,
    /// The test raises the run's panic flag once the turn has ended, as a
    /// panic's hook would.
    Panicked,
    /// The stream says the command again [`LISTENED_AFTER`] frames after it
    /// first ends, heard as a second request where the reply asked to
    /// listen or where the transcript gate declined the first; the test
    /// raises the stop once the record holds two transcripts, failed ones
    /// counted as the others are.
    Listened,
    /// The bus server drops the attachment once the turn has ended and
    /// keeps accepting upgrades; the test raises the stop once the server
    /// has read an alert whose title begins [`BUS_LOST_FOR`].
    BusDrops,
}

/// How the title of the alert raised when the bus attaches again after a
/// loss begins.
const BUS_LOST_FOR: &str = "the bus was lost for ";

/// The frames from the command's end to its second saying under
/// [`Ending::Listened`]: room for the reply to be played and the window it
/// asks for to open, at a millisecond a period.
const LISTENED_AFTER: usize = 96_000;

/// The command word of a run that ends [`Ending::Commanded`], the channel
/// its grant is published on, and the silence between its clip and the
/// phrase, in frames.
const COMMAND_WORD: &str = "alexa";
const COMMANDS: &str = "ephemeral:pod.command";
const GAP: usize = 16_000;

/// The route's announcements channel, stated in a run that ends
/// [`Ending::Announce`], and the announcement published on it.
const ANNOUNCEMENTS: &str = "ephemeral:pod.announcements";
const ANNOUNCEMENT: &str = "Dinner is ready.";

/// The turn record's limits in a run, and where the test reads it back.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Record {
    /// The statement's limits, which the run stays under; read back from
    /// the directory.
    Kept,
    /// One byte a file and a budget of two: each line is a file of its own,
    /// and each roll deletes the file before. Read back from the copy the
    /// writer kept.
    Rolled,
    /// The statement's limits, with a checkpoint due every
    /// [`CHECKPOINT_EVERY`] frames; read back from the directory.
    Checkpointed,
}

/// The checkpoints' interval of a run under [`Record::Checkpointed`], in
/// frames of the capture's clock: the first is due 2 s into the run, before
/// the phrase at [`BEFORE`].
const CHECKPOINT_EVERY: u64 = 32_000;

/// A one-channel 16-bit WAV of `frames` frames of `sample` at [`RATE`].
fn wav(sample: i16, frames: usize) -> Vec<u8> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut bytes = io::Cursor::new(Vec::new());
    let mut w = hound::WavWriter::new(&mut bytes, spec).unwrap();
    for _ in 0..frames {
        w.write_sample(sample).unwrap();
    }
    w.finalize().unwrap();
    bytes.into_inner()
}

/// The phrase, then the command [`PAUSE`] frames after it, from 60 degrees,
/// with [`BEFORE`] and [`AFTER`] around them, in whole periods: interleaved
/// frames of [`ROLES`], the reference and the chip's beam silent. Under
/// [`Ending::Commanded`], the "Alexa" clip from the same angle at
/// [`BEFORE`] and the phrase [`GAP`] frames after it; under
/// [`Ending::Listened`], the command again [`LISTENED_AFTER`] frames after
/// its end. The wave, and the frame from which the test watches the run:
/// the command's first end under [`Ending::Listened`], the wave's end
/// otherwise.
fn phrase_and_command(ending: Ending) -> (Vec<i16>, usize) {
    let phrase = oww_test_data::phrase_s16();
    let command = oww_test_data::command_s16();
    let word = oww_test_data::alexa_s16();
    let mut clips = Vec::new();
    let mut phrase_at = BEFORE;
    if ending == Ending::Commanded {
        clips.push((BEFORE, word));
        phrase_at += word.len() + GAP;
    }
    let at = phrase_at + phrase.len() + PAUSE;
    clips.extend([(phrase_at, phrase), (at, command)]);
    let mut last = at + command.len();
    let ended = last;
    if ending == Ending::Listened {
        clips.push((last + LISTENED_AFTER, command));
        last += LISTENED_AFTER + command.len();
    }
    let frames = (last + ACROSS + AFTER).div_ceil(PERIOD as usize) * PERIOD as usize;
    let wave = oww_test_data::across_two_mics(&clips, ACROSS, frames)
        .as_chunks::<3>()
        .0
        .iter()
        .flat_map(|&[reference, mic0, mic1]| [reference, 0, mic0, mic1])
        .collect();
    let watched = match ending {
        Ending::Listened => ended,
        _ => frames,
    };
    (wave, watched)
}

/// The turn record's writer: every line to the series and to a copy the
/// test reads while the run goes on, failing every write once it has
/// written `lines_left` lines, where that is given.
struct Tee {
    series: LineSeries,
    copy: Shared,
    lines_left: Option<usize>,
}

impl Write for Tee {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.lines_left == Some(0) {
            return Err(io::Error::other("the disk is full"));
        }
        self.series.write_all(buf)?;
        self.copy.write_all(buf)?;
        if let Some(left) = self.lines_left.as_mut() {
            let lines = buf.iter().filter(|&&b| b == b'\n').count();
            *left = left.saturating_sub(lines);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.series.flush()
    }
}

/// A [`FakeOut`] the test keeps a handle to, to read what it took after the
/// run.
#[derive(Clone, Default)]
struct SharedOut(Arc<Mutex<FakeOut>>);

impl FramesOut for SharedOut {
    fn write_frames(&mut self, samples: &[i16]) -> Result<usize, PlaybackFault> {
        self.0.lock().unwrap().write_frames(samples)
    }

    fn drain(&mut self) -> Result<Drained, PlaybackFault> {
        self.0.lock().unwrap().drain()
    }

    fn stop(&mut self) -> Result<(), PlaybackFault> {
        self.0.lock().unwrap().stop()
    }
}

/// What the card's playback device states it opened: [`RATE`], two
/// channels.
fn playback_opened() -> Opened {
    Opened {
        card: None,
        device: "scripted-out".to_owned(),
        granted: StreamGranted {
            rate_hz: RATE,
            channels: PLAYBACK_CHANNELS,
            format: SampleFormat::S16Le,
            period_frames: PERIOD,
            buffer_frames: PERIOD * 4,
        },
    }
}

/// What a run left: its exit status, its lines, the turn record read back
/// from the directory, what the playback device took, and what a replay
/// needs.
struct Ran {
    status: u8,
    out: Vec<Value>,
    /// The bus server, to read what it read.
    bus: Arc<BusServer>,
    record: Vec<Value>,
    played: Vec<i16>,
    /// Every request the transcription service read, in order.
    transcribed: Vec<Vec<u8>>,
    args: Args,
    dir: tempfile::TempDir,
    run: u32,
}

/// The whole statement of a run recording into `dir`, attaching to
/// `bus_url` with the token at `token`, with the services at
/// `transcribe_url` and `speech_url`: the card is the scripted stream's,
/// the front end two microphones four frames apart with beams at 60 and
/// 120 degrees, the wake word scored on microphone 0, the listening at no
/// gain, the record under `decisions`, and the retention `retain`.
fn statement(
    dir: &Path,
    bus_url: &str,
    token: &Path,
    transcribe_url: &str,
    speech_url: &str,
    retain: &str,
) -> String {
    let mut text = whole(dir.to_str().unwrap(), bus_url, token.to_str().unwrap());
    for (header, key, value) in [
        (
            "[card]",
            "roles",
            r#"["reference", "beam1", "mic0", "mic1"]"#,
        ),
        ("[front_end]", "array_mics", "2"),
        ("[front_end]", "array_spacing_frames", "4"),
        ("[front_end]", "beam_angles_deg", "[60, 120]"),
        ("[front_end]", "retain_frames", retain),
        ("[deciding]", "saying_frames", "6400"),
        ("[listening]", "gain_db", "0"),
        ("[listening]", "wake_tail_frames", "8000"),
        ("[listening]", "command_wait_frames", "128000"),
        ("[transcription]", "url", &quoted(transcribe_url)),
        ("[speech]", "url", &quoted(speech_url)),
        ("[volume]", "db", VOLUME_DB),
        ("[volume]", "auto", "false"),
        ("[bus]", "first_attach_ms", "5000"),
        ("[turn_record]", "detail", "\"decisions\""),
    ] {
        text = restated(&text, header, key, value);
    }
    text
}

/// What the process reads out of `text`.
fn parsed_args(text: &str) -> Args {
    cli::parse(&written(text).line).unwrap()
}

/// The least retention the pipeline `text` configures takes, as the
/// pipeline names it.
fn least_retain(text: &str) -> String {
    let args = parsed_args(text);
    let card = &args.card;
    let pipeline = turn_front_end::build(
        &args.settings,
        card.stream_key(),
        card.clock(),
        card.spec(),
        pinned_models(&args),
        &run(card, CHECK_TAG),
    )
    .unwrap();
    pipeline.least_retain_frames().to_string()
}

/// The first line of `record` of `event`, if any.
fn first<'a>(record: &'a [Value], event: &str) -> Option<&'a Value> {
    record.iter().find(|l| l["event"] == event)
}

/// What the test does at each turn of the silence after the command: once
/// the utterance is sent, publish the reply to its turn, `mark` before its
/// text; once the turn has ended, end the run as `ending` says; past
/// [`DEADLINE`], stop the run.
struct Watch {
    bus: Arc<BusServer>,
    mark: &'static str,
    record: Shared,
    stop: &'static AtomicBool,
    /// The run's panic flag, raised as a panic's hook would.
    panicked: &'static Flag,
    ending: Ending,
    deadline: Instant,
    replied: bool,
    announced: bool,
    ended: bool,
    /// Under [`Ending::BusDrops`], the attachment has been dropped and the
    /// alert of its return is not yet read.
    dropped: bool,
}

impl Watch {
    /// Under [`Ending::Announce`], after the turn: publishes the
    /// announcement once the record holds its hold's answer, since a row
    /// that outruns the answer is dropped; raises the stop once the record
    /// holds its end. Whether the run is ended.
    fn announce(&mut self, record: &[Value]) -> bool {
        if !self.announced {
            if record
                .iter()
                .any(|l| l["event"] == "brenn_subscribed" && l["channel"] == ANNOUNCEMENTS)
            {
                self.bus.deliver(&Delivery {
                    channel: ANNOUNCEMENTS.to_owned(),
                    body: Body::Text(ANNOUNCEMENT.to_owned()),
                    label: "announcement".to_owned(),
                    seq: 1,
                    dropped: 0,
                });
                self.announced = true;
            }
            return false;
        }
        if first(record, "announcement_ended").is_some() {
            self.stop.store(true, Ordering::Release);
            return true;
        }
        false
    }

    fn turn(&mut self) {
        if Instant::now() > self.deadline {
            self.stop.store(true, Ordering::Release);
            return;
        }
        if self.dropped {
            if self.bus.reads().iter().any(
                |read| matches!(read, Read::Alert { title, .. } if title.starts_with(BUS_LOST_FOR)),
            ) {
                self.dropped = false;
                self.stop.store(true, Ordering::Release);
            }
            return;
        }
        if self.ended {
            return;
        }
        let record = self.record.lines();
        let heard = record.iter().filter(|l| input("transcript")(l)).count();
        if (self.ending == Ending::StopOnceHeard && heard > 0)
            || (self.ending == Ending::Listened && heard >= 2)
        {
            self.ended = true;
            self.stop.store(true, Ordering::Release);
            return;
        }
        if !self.replied && first(&record, "brenn_utterance_sent").is_some() {
            let started = first(&record, "turn_started").expect("a turn sent its utterance");
            let turn = started["turn"].as_str().unwrap();
            self.bus.deliver(&Delivery {
                channel: "ephemeral:pod.replies".to_owned(),
                body: Body::Text(format!("<reply to=\"{turn}\"/>{}{REPLY}", self.mark)),
                label: "reply".to_owned(),
                seq: 1,
                dropped: 0,
            });
            self.replied = true;
        }
        if first(&record, "turn_ended").is_some() {
            self.ended = true;
            match self.ending {
                Ending::Stop | Ending::Commanded => self.stop.store(true, Ordering::Release),
                Ending::BusRejects => {
                    self.bus.reject_from_now(401);
                    self.bus.drop_connections();
                }
                Ending::Announce => self.ended = self.announce(&record),
                Ending::BusDrops => {
                    self.bus.drop_connections();
                    self.dropped = true;
                }
                Ending::Panicked => self.panicked.raise(watched_panic()),
                Ending::RecordFailsAfter(_) | Ending::StopOnceHeard => {}
                Ending::Listened => self.ended = false,
            }
        }
    }
}

/// The panic [`Ending::Panicked`] raises the run's flag with, as a panic's
/// hook would.
fn watched_panic() -> Panic {
    Panic {
        thread: Some("worker".to_owned()),
        location: Some("src/worker.rs:7:9".to_owned()),
        message: Some("on purpose".to_owned()),
    }
}

/// One run of the process's wiring over the scripted stream, ending as
/// `ending` says, its turn record under `limits`, its reply unmarked.
fn whole_run(ending: Ending, limits: Record) -> Ran {
    marked_run(ending, limits, "")
}

/// [`whole_run`] with `mark` before the reply's text.
fn marked_run(ending: Ending, limits: Record, mark: &'static str) -> Ran {
    run_over(
        ending,
        limits,
        mark,
        Behavior::Ok(TRANSCRIPT),
        Script::default(),
    )
}

/// [`marked_run`] with the transcriber answering as `transcribing` says and
/// the bus server as `script` says.
fn run_over(
    ending: Ending,
    limits: Record,
    mark: &'static str,
    transcribing: Behavior,
    script: Script,
) -> Ran {
    let dir = tempfile::tempdir().unwrap();
    let (_token_dir, token) = token_file();
    let bus = Arc::new(BusServer::start(script));
    let transcriber = HttpServer::start(transcribing);
    let synthesiser = HttpServer::start(Behavior::Sized(
        "audio/wav",
        wav(REPLY_SAMPLE, REPLY_FRAMES),
    ));
    let statement_at = |retain: &str| {
        let text = statement(
            dir.path(),
            bus.url(),
            &token,
            transcriber.url(),
            synthesiser.url(),
            retain,
        );
        let text = match ending {
            Ending::Announce => added(
                &text,
                "[[route]]",
                &format!("announcements = {}", quoted(ANNOUNCEMENTS)),
            ),
            Ending::Commanded => format!(
                "{text}\n[[word]]\nname = {}\nmodel = {}\nphrase = \"alexa\"\n\
                 threshold = 0.5\nlevel_floor_db = \"none\"\nmeaning = \"command\"\n\
                 channel = {}\n",
                quoted(COMMAND_WORD),
                quoted(oww_test_data::head_path(COMMAND_WORD).to_str().unwrap()),
                quoted(COMMANDS)
            ),
            _ => text,
        };
        match limits {
            Record::Kept => text,
            Record::Checkpointed => restated(
                &text,
                "[turn_record]",
                "checkpoint_every_frames",
                &CHECKPOINT_EVERY.to_string(),
            ),
            Record::Rolled => restated(
                &restated(&text, "[turn_record]", "file_bytes", "1"),
                "[turn_record]",
                "budget_bytes",
                "2",
            ),
        }
    };
    let args = parsed_args(&statement_at(&least_retain(&statement_at("1200000"))));

    let clients = Clients::new(&args).unwrap();
    let attachment = Arc::new(attach(&args.settings, &AtomicBool::new(false)).unwrap());

    let stop = stop_flag();
    let panicked: &'static Flag = Box::leak(Box::new(Flag::new()));
    let pace = Pace::open();
    let (wave, watched) = phrase_and_command(ending);
    let periods = wave.len() / ROLES.len() / PERIOD as usize;
    let watched = watched / PERIOD as usize;
    let copy = Shared::default();
    let written = copy.clone();
    let watch = Rc::new(RefCell::new(Watch {
        bus: Arc::clone(&bus),
        mark,
        record: copy.clone(),
        stop,
        panicked,
        ending,
        deadline: Instant::now() + DEADLINE,
        replied: false,
        announced: false,
        ended: false,
        dropped: false,
    }));
    let mut script: Vec<Turn> = Vec::new();
    for block in 0..periods + MOST_SILENCE {
        script.push(pace.handed(block as u64));
        if block >= watched {
            let watch = Rc::clone(&watch);
            script.push(act(move || {
                watch.borrow_mut().turn();
                std::thread::sleep(Duration::from_millis(1));
            }));
        }
        script.push(Turn::Period {
            frames: PERIOD as usize,
            backlog: 0,
        });
    }
    let mut stream = scripted_at(stop, &ROLES, RATE, PERIOD, &wave, script);
    stream.pace_writer(&pace);
    let recording = stream.recording();
    let timebase = recording.timebase.clone();
    let (record, _first) = counted_dir_record(dir.path(), recording, &pace);
    let run_number = record.series.run();

    let (deleting, pruned) = mpsc::channel();
    let (alerts, outcomes) = alerting(&attachment, &args);
    let troubles = alerts.troubles.clone();
    let series = open_record(dir.path(), run_number, RECORD_ID, &args.settings, deleting).unwrap();
    let writer = Tee {
        series,
        copy,
        lines_left: match ending {
            Ending::RecordFailsAfter(lines) => Some(lines),
            Ending::Stop
            | Ending::BusRejects
            | Ending::StopOnceHeard
            | Ending::Announce
            | Ending::Commanded
            | Ending::Panicked
            | Ending::Listened
            | Ending::BusDrops => None,
        },
    };
    let out = SharedOut::default();
    let facts = Facts {
        epoch: EpochId(EPOCH_ID),
        timebase: &timebase,
        record_id: RECORD_ID,
    };
    let (checkpointing, checkpoints) = mpsc::channel();
    let checkpointer = open_checkpoints(
        dir.path(),
        run_number,
        RECORD_ID,
        &args.settings,
        checkpointing,
    )
    .unwrap();
    let waiting = Waiting {
        pruned: &pruned,
        outcomes: &outcomes,
        checkpoints: &checkpoints,
    };
    let Running { beside, front } = assist(
        &args,
        &facts,
        pinned_models(&args),
        pinned_heads(&args).sha256(),
        clients,
        Arc::clone(&attachment),
        out.clone(),
        Device::from(&playback_opened()),
        writer,
        checkpointer,
        troubles,
        waiting,
        panicked,
    )
    .unwrap();
    let mut beside = beside.expect("the wiring runs beside the capture");
    let front = front.expect("the wiring runs behind the capture");
    let front = Front {
        consumer: Paced {
            inner: front.consumer,
            pace: pace.clone(),
        },
        relay: front.relay,
        announcement: front.announcement,
        on_end: front.on_end,
    };

    let mut lines = CaptureLines::new(Lines::new(PROGRAM, Vec::new()));
    let mut levels = [ChannelLevel::default(); ROLES.len()];
    let after = After {
        waiting,
        attachment: &attachment,
        alerting: alerts,
        panicked,
    };
    let status = served(&mut lines, after, |lines| {
        let status = flex_card::run(
            &mut stream,
            &mut levels,
            stop,
            lines,
            record,
            Some(&mut beside),
            Some(front),
        );
        drop(beside);
        status
    });

    let record = match limits {
        Record::Kept | Record::Checkpointed => {
            let selected =
                line_series::select(dir.path(), RECORD_KIND, run_number, RECORD_ID).unwrap();
            assert_eq!(selected.first_seq, 0);
            line_series::lines(&selected)
                .map(|l| serde_json::from_str(&l.unwrap()).unwrap())
                .collect()
        }
        Record::Rolled => written.lines(),
    };
    let played = out.0.lock().unwrap().written.clone();
    Ran {
        status,
        out: parsed(&lines.into_inner()),
        bus,
        record,
        played,
        transcribed: transcriber.requests(),
        args,
        dir,
        run: run_number,
    }
}

/// A line wanted in a record: its name, for a failure, and what it is.
type Wanted<'a> = (&'a str, &'a dyn Fn(&Value) -> bool);

/// Panics unless `record` holds a line matching each of `wanted` in turn,
/// each after the last, naming the first not found.
fn in_order(record: &[Value], wanted: &[Wanted<'_>]) {
    let mut from = 0;
    for (name, is) in wanted {
        match record[from..].iter().position(is) {
            Some(at) => from += at + 1,
            None => panic!("no {name} after line {from} in {record:#?}"),
        }
    }
}

fn event(name: &'static str) -> impl Fn(&Value) -> bool {
    move |l: &Value| l["event"] == name
}

fn input(kind: &'static str) -> impl Fn(&Value) -> bool {
    move |l: &Value| l["event"] == turn_lines::INPUT_EVENT && l["input"]["kind"] == kind
}

/// A `voice` input of the fate `voice`: a name alone, or an object under
/// that name, as `started` is with its `said` and `length_us`.
fn voice(voice: &'static str) -> impl Fn(&Value) -> bool {
    move |l: &Value| {
        let told = &l["input"]["voice"];
        l["event"] == turn_lines::INPUT_EVENT
            && l["input"]["kind"] == "voice"
            && (*told == voice || told[voice].is_object())
    }
}

/// `ran`'s stdout lines and then its turn record's, handed to an operator's
/// view, shown: the view read every line as an event line it could read,
/// never started the health over, and holds the run's record id. The view,
/// and its health block.
fn viewed(ran: &Ran) -> (View, String) {
    let mut view = View::new();
    let mut shown = String::new();
    for line in ran.out.iter().chain(&ran.record) {
        view.line(&line.to_string(), Shown::Yes, &mut shown);
    }
    assert_eq!(view.state(Item::View), State::Ok, "{shown}");
    assert!(!shown.contains("starts over"), "{shown}");
    let mut block = String::new();
    view.health(&mut block);
    assert!(
        row(&block, "run").contains(&format!("record {RECORD_ID} ")),
        "{block}"
    );
    (view, block)
}

/// The line of the health block `block` of item `name`.
fn row<'a>(block: &'a str, name: &str) -> &'a str {
    block
        .lines()
        .find(|l| l.split_whitespace().next() == Some(name))
        .unwrap_or_else(|| panic!("no {name} in {block}"))
}

/// `ran`'s recording replayed with its turn record through a pipeline built
/// from the same arguments under the record's tag: the replay reached the
/// recording's end, whole, and its record is the run's line for line
/// without `ts_ms` and without the run's checkpoints' lines.
fn assert_replays(ran: &Ran) {
    assert_replays_from(ran, None);
}

/// [`assert_replays`] from `from`, where given: the pipeline is built
/// restored from the checkpoint's file as `start_of` found it, and the
/// replay's record is the run's header and then the run's lines after the
/// checkpoint's line, as [`assert_replays`] compares them.
///
/// **Clocks.** The checkpoint's `at_frame` is of the scripted capture's
/// clock in [`EPOCH_ID`], as the recording's indices are.
fn assert_replays_from(ran: &Ran, from: Option<(&turn_lines::Checkpoint, &state_series::Found)>) {
    let recording = frame_log_file::select(&[ran.dir.path().to_path_buf()], Some(ran.run)).unwrap();
    let walk = frame_log_file::walk_recording(&recording).unwrap();
    let selected = line_series::select(ran.dir.path(), RECORD_KIND, ran.run, RECORD_ID).unwrap();
    assert_eq!(selected.first_seq, 0);
    let saved =
        from.map(|(_, found)| state_series::read(&found.path).expect("the checkpoint's file"));
    let from = from.map(|(checkpoint, _)| checkpoint);
    let replayed = Shared::default();
    let given = replayed.clone();
    let args = &ran.args;
    let end = turn_front_end::replay(
        walk,
        line_series::lines(&selected),
        from,
        &mut Lines::new(PROGRAM, Vec::new()),
        |recorded, header| {
            let card = &args.card;
            let pipeline = turn_front_end::build(
                &args.settings,
                card.stream_key(),
                card.clock(),
                recorded.spec,
                pinned_models(args),
                &Run {
                    resume: saved.as_deref(),
                    ..run(card, &header.turn_tag)
                },
            )?;
            Ok((
                pipeline,
                Lines::new(PROGRAM, given),
                args.settings.record.detail,
            ))
        },
    );
    match end {
        ReplayEnd::Ended(ended) => {
            assert_eq!(ended.end, EndKind::RecordingEnd, "{ended:?}");
            assert!(ended.whole(), "{ended:?}");
        }
        other => panic!("the replay did not run: {other:?}"),
    }
    let event = turn_lines::CHECKPOINT_EVENT;
    let wanted = match from {
        None => without_checkpoints(&ran.record, event),
        Some(checkpoint) => from_checkpoint(&ran.record, event, checkpoint.seq),
    };
    assert_eq!(without_checkpoints(&replayed.lines(), event), wanted);
}

#[test]
fn a_spoken_request_is_answered_aloud_and_its_record_replays() {
    let ran = whole_run(Ending::Stop, Record::Kept);
    assert_eq!(ran.status, flex_card::STOPPED, "{:#?}", ran.out);

    let record = &ran.record;
    in_order(
        record,
        &[
            ("the header", &event("turn_record_started")),
            ("a grant", &event("wake_grant")),
            ("an utterance", &event("utterance")),
            ("the transcriber asked", &event("transcribe_asked")),
            ("its settling", &event("utterance_settled")),
            ("the transcript ready", &event("transcript_ready")),
            ("a dispatch", &event("turn_dispatch")),
            ("the publish asked", &event("publish_asked")),
            ("the utterance sent", &event("brenn_utterance_sent")),
            ("the reply", &event("brenn_reply")),
            ("the say", &event("turn_say")),
            ("the play started", &voice("started")),
            ("the play played", &voice("played")),
            ("the turn's end", &event("turn_ended")),
        ],
    );
    // The transcriber is asked before the utterance settles; the transcript
    // comes before the settling, held, or after it, and the dispatch after
    // both.
    in_order(
        record,
        &[
            ("the transcriber asked", &event("transcribe_asked")),
            ("the transcript", &input("transcript")),
            ("a dispatch", &event("turn_dispatch")),
        ],
    );
    let ended = first(record, "turn_ended").unwrap();
    assert_eq!(ended["asked"], 1, "{ended}");
    assert_eq!(ended["played"], 1, "{ended}");
    let say = first(record, "turn_say").unwrap();
    assert!(say.to_string().contains(REPLY), "{say}");

    // The wake turn's request holds the wake word's phrase as `prompt`, as
    // the statement's `wake_phrase` says, and names its word in the record.
    let asked = first(record, "transcribe_asked").unwrap();
    assert_eq!(asked["hint_word"], "hey_jarvis", "{asked}");
    assert_eq!(ran.transcribed.len(), 1);
    let request = String::from_utf8_lossy(&ran.transcribed[0]);
    assert!(
        request.contains("name=\"prompt\"\r\n\r\nhey jarvis\r\n"),
        "{request}"
    );
    assert!(!request.contains("name=\"hotwords\""), "{request}");
    let started = of(&ran.out, "turn_pipeline_started")[0];
    // The statement's saying_frames 6 400 is below its wake_tail_frames
    // 8 000 + 4 096 − 1 280.
    assert_eq!(started["transcribe_hint_window_frames"], 6_400, "{started}");

    // The reply's frames, on both channels, at the gain given.
    assert_eq!(ran.played.len(), REPLY_FRAMES * 2);
    assert!(
        ran.played.iter().all(|s| REPLY_PLAYED.contains(s)),
        "{:?}",
        &ran.played[..8]
    );

    for event in [
        "turn_pipeline_started",
        "speech_synthesised",
        "playback_started",
        "playback_ended",
    ] {
        assert_eq!(of(&ran.out, event).len(), 1, "{event}: {:#?}", ran.out);
    }
    let started = of(&ran.out, "turn_pipeline_started")[0];
    assert_eq!(started["turn_tag"], &RECORD_ID[..TAG_CHARS], "{started}");
    assert_eq!(started["front_end_queue_blocks"], 64, "{started}");
    let word = &started["words"][0];
    assert_eq!(
        word["model"],
        oww_test_data::head_path("hey_jarvis").to_str().unwrap(),
        "{started}"
    );
    // The pinned head's SHA-256, as `//sansio/openwakeword`'s README states it.
    assert_eq!(
        word["model_sha256"], "94a13cfe60075b132f6a472e7e462e8123ee70861bc3fb58434a73712ee0d2cb",
        "{started}"
    );
    let stopped = of(&ran.out, "front_end_stopped");
    assert_eq!(stopped.len(), 1, "{:#?}", ran.out);
    assert_eq!(stopped[0]["end"], "stopped", "{}", stopped[0]);
    for event in ["alert_handed_off", "alert_not_handed_off"] {
        assert!(of(&ran.out, event).is_empty(), "{event}: {:#?}", ran.out);
    }

    let (view, block) = viewed(&ran);
    assert!(
        row(&block, "turns").contains("started 1 · answered final 1 · open -"),
        "{block}"
    );
    assert_eq!(view.state(Item::Bus), State::Ok, "{block}");
    assert!(row(&block, "bus").contains(" attached since "), "{block}");
    assert!(
        row(&block, "playback").contains("started 1 · ended played 1 "),
        "{block}"
    );
    assert_eq!(view.state(Item::Stop), State::Ok, "{block}");

    assert_replays(&ran);
}

/// A reply that asks to listen: the wake turn's request holds the wake
/// word's phrase, and the request of the command said in the window the
/// reply opens holds none.
#[test]
fn a_listen_window_s_request_holds_no_phrase_where_the_wake_turn_s_does() {
    let ran = run_over(
        Ending::Listened,
        Record::Kept,
        "<listen/>",
        Behavior::Ok(TRANSCRIPT),
        Script::default(),
    );
    assert_eq!(ran.status, flex_card::STOPPED, "{:#?}", ran.out);
    let asked = of(&ran.record, "transcribe_asked");
    assert_eq!(asked.len(), 2, "{asked:#?}");
    assert_eq!(asked[0]["opening"], "grant", "{}", asked[0]);
    assert_eq!(asked[1]["opening"], "listen", "{}", asked[1]);
    assert_eq!(asked[0]["hint_word"], "hey_jarvis", "{}", asked[0]);
    assert_eq!(asked[1]["hint_word"], Value::Null, "{}", asked[1]);
    assert_eq!(ran.transcribed.len(), 2);
    let wake = String::from_utf8_lossy(&ran.transcribed[0]);
    assert!(
        wake.contains("name=\"prompt\"\r\n\r\nhey jarvis\r\n"),
        "{wake}"
    );
    let listened = String::from_utf8_lossy(&ran.transcribed[1]);
    assert!(!listened.contains("name=\"prompt\""), "{listened}");
    assert!(!listened.contains("name=\"hotwords\""), "{listened}");
}

#[test]
fn a_run_takes_checkpoints_beside_its_record_and_replays_from_one() {
    let ran = whole_run(Ending::Stop, Record::Checkpointed);
    assert_eq!(ran.status, flex_card::STOPPED, "{:#?}", ran.out);
    let dir = ran.dir.path();

    // The record's checkpoints: the first due an interval after frame 0,
    // each later at least an interval after the one before, each named by
    // the run's series in turn.
    let selected = line_series::select(dir, RECORD_KIND, ran.run, RECORD_ID).unwrap();
    let heads = turn_front_end::checkpoints(line_series::lines(&selected)).unwrap();
    assert!(heads.len() >= 2, "{heads:#?}");
    let first = state_series::Name::first(CHECKPOINT_KIND, ran.run, RECORD_ID).unwrap();
    let names = std::iter::successors(Some(first), |name| name.next());
    let mut due = CHECKPOINT_EVERY;
    for ((seq, head), name) in heads.iter().enumerate().zip(names) {
        assert_eq!(head.seq as usize, seq, "{head:?}");
        assert_eq!(head.file, name.to_string(), "{head:?}");
        assert!(head.at_frame >= due, "{head:?}");
        due = head.at_frame + CHECKPOINT_EVERY;
    }
    assert_eq!(heads[0].at_frame, CHECKPOINT_EVERY);

    // Every file present is one a line names, whole; the first is present.
    // Every file written is on stdout with the length its line states.
    let files = state_series::list(dir, CHECKPOINT_KIND, ran.run, RECORD_ID).unwrap();
    let named = |file: &str| heads.iter().find(|h| h.file == file);
    for found in &files {
        let head = named(&found.name.to_string()).expect("a file the record names");
        assert_eq!(found.bytes, head.state_bytes, "{head:?}");
    }
    assert_eq!(files[0].name.to_string(), heads[0].file);
    let written = of(&ran.out, "turn_checkpoint_written");
    assert!(!written.is_empty(), "{:#?}", ran.out);
    for line in &written {
        let head = named(line["file"].as_str().unwrap()).expect("a file the record names");
        assert_eq!(line["bytes"], head.state_bytes, "{line}");
    }
    assert_eq!(written[0]["file"], heads[0].file.as_str());
    for event in ["turn_checkpoint_failed", "turn_checkpoint_pruned"] {
        assert!(of(&ran.out, event).is_empty(), "{event}: {:#?}", ran.out);
    }

    // The first checkpoint lies before the turn, and a replay from it is
    // the record's lines after its line, the whole turn among them.
    let at = |is: &dyn Fn(&Value) -> bool| ran.record.iter().position(is).unwrap();
    assert!(
        at(&|l| l["event"] == turn_lines::CHECKPOINT_EVENT) < at(&event("wake_grant")),
        "{:#?}",
        ran.record
    );
    assert!(ran.record.iter().any(event("turn_ended")));
    let (chosen, found) =
        turn_front_end::start_of(&heads, &files, true, Some(0), Some(heads[0].at_frame))
            .unwrap()
            .expect("the first checkpoint");
    assert_eq!(chosen, heads[0]);
    assert_replays_from(&ran, Some((&chosen, found)));

    // From the run's start, the record without its checkpoints' lines.
    assert_replays(&ran);
}

#[test]
fn a_command_word_s_grant_is_published_once_on_its_channel_and_the_address_after_it_is_answered() {
    let ran = whole_run(Ending::Commanded, Record::Kept);
    assert_eq!(ran.status, flex_card::STOPPED, "{:#?}", ran.out);

    let body = brain_codec::Command {
        pod: ran.args.card.record.pod_id.clone(),
        room: ran.args.settings.turn.room.clone(),
        word: COMMAND_WORD.to_owned(),
    };
    let publishes: Vec<Read> = ran
        .bus
        .reads()
        .into_iter()
        .filter(|read| matches!(read, Read::Publish { channel, .. } if channel == COMMANDS))
        .collect();
    assert_eq!(
        publishes,
        [Read::Publish {
            channel: COMMANDS.to_owned(),
            text: body.render(),
            urgency: bus::Urgency::High,
        }]
    );

    let record = &ran.record;
    let commanded = |l: &Value| l["event"] == "wake_grant" && l["word"] == COMMAND_WORD;
    let addressed = |l: &Value| l["event"] == "wake_grant" && l["word"] == "hey_jarvis";
    let command_published = |l: &Value| {
        l["event"] == "publish_asked"
            && l["purpose"] == "command"
            && l["word"] == COMMAND_WORD
            && l["channel"] == COMMANDS
    };
    in_order(
        record,
        &[
            ("the command's grant", &commanded),
            ("the command", &event("turn_command")),
            ("the command's publish", &command_published),
            ("the address's grant", &addressed),
            ("the utterance sent", &event("brenn_utterance_sent")),
            ("the turn's end", &event("turn_ended")),
        ],
    );
    assert_eq!(
        record
            .iter()
            .filter(|l| l["event"] == "turn_started")
            .count(),
        1,
        "the command starts no turn"
    );
    assert!(first(record, "brenn_command_publish_failed").is_none());
    viewed(&ran);

    assert_replays(&ran);
}

#[test]
fn a_replys_volume_marker_reaches_the_played_samples_and_its_record_replays() {
    let ran = marked_run(Ending::Stop, Record::Kept, MARKED);
    assert_eq!(ran.status, flex_card::STOPPED, "{:#?}", ran.out);

    let gains = of(&ran.record, "turn_gain");
    assert_eq!(gains.len(), 1, "{:#?}", ran.record);
    assert_eq!(gains[0]["auto"], "overridden", "{}", gains[0]);
    assert_eq!(gains[0]["applied_db"], -12.0, "{}", gains[0]);

    // The reply's frames, on both channels, at the gain the marker asked.
    assert_eq!(ran.played.len(), REPLY_FRAMES * 2);
    assert!(
        ran.played.iter().all(|s| MARKED_PLAYED.contains(s)),
        "{:?}",
        &ran.played[..8]
    );
    let synthesised = of(&ran.out, "speech_synthesised");
    assert_eq!(synthesised.len(), 1, "{:#?}", ran.out);
    assert_eq!(synthesised[0]["gain_db"], -12.0, "{}", synthesised[0]);
    assert_eq!(synthesised[0]["clipped_samples"], 0, "{}", synthesised[0]);

    assert_replays(&ran);
}

#[test]
fn an_announcement_with_no_turn_open_is_synthesised_and_played_and_its_record_replays() {
    let ran = run_over(
        Ending::Announce,
        Record::Kept,
        "",
        Behavior::Ok(TRANSCRIPT),
        Script::default(),
    );
    assert_eq!(ran.status, flex_card::STOPPED, "{:#?}", ran.out);

    let record = &ran.record;
    in_order(
        record,
        &[
            ("the turn's end", &event("turn_ended")),
            ("the announcement read", &event("brenn_announcement")),
            ("the announcement taken", &event("announcement_taken")),
            ("its moment", &event("announcement_began")),
            ("its say", &event("announcement_say")),
            ("the play started", &voice("started")),
            ("the play played", &voice("played")),
            ("its end", &event("announcement_ended")),
        ],
    );
    let say = first(record, "announcement_say").unwrap();
    assert_eq!(say["text"], ANNOUNCEMENT, "{say}");
    let ended = first(record, "announcement_ended").unwrap();
    assert_eq!(ended["how"], "played", "{ended}");
    let started = first(&ran.out, "turn_pipeline_started").unwrap();
    assert_eq!(
        started["routes"][0]["announcements"], ANNOUNCEMENTS,
        "{started}"
    );

    // The reply's frames and then the announcement's, on both channels, at
    // the standing gain.
    assert_eq!(ran.played.len(), REPLY_FRAMES * 2 * 2);
    assert!(
        ran.played.iter().all(|s| REPLY_PLAYED.contains(s)),
        "{:?}",
        &ran.played[..8]
    );
    assert_eq!(
        of(&ran.out, "speech_synthesised").len(),
        2,
        "{:#?}",
        ran.out
    );
    viewed(&ran);

    assert_replays(&ran);
}

#[test]
fn a_bus_that_ends_for_good_stops_the_capture_and_is_in_the_record() {
    let ran = whole_run(Ending::BusRejects, Record::Kept);
    assert_eq!(ran.status, flex_card::FAILED, "{:#?}", ran.out);
    let stopping = of(&ran.out, "assistant_stopping");
    assert_eq!(stopping.len(), 1, "{:#?}", ran.out);
    assert_eq!(stopping[0]["reason"], "bus_ended", "{}", stopping[0]);
    assert!(
        first(&ran.out, "capture_stopped").is_some(),
        "{:#?}",
        ran.out
    );
    assert!(
        first(&ran.record, "brenn_ended").is_some(),
        "{:#?}",
        ran.record
    );
    assert!(
        ran.record.iter().any(|l| input("bus_ended")(l)),
        "{:#?}",
        ran.record
    );
    let (view, block) = viewed(&ran);
    assert_eq!(view.state(Item::Bus), State::Trouble, "{block}");
    assert_eq!(view.state(Item::Stop), State::Trouble, "{block}");
}

#[test]
fn a_thread_that_panicked_stops_the_capture_exits_1_and_its_record_replays() {
    let ran = whole_run(Ending::Panicked, Record::Kept);
    assert_eq!(ran.status, flex_card::FAILED, "{:#?}", ran.out);
    let stopping = of(&ran.out, "assistant_stopping");
    assert_eq!(stopping.len(), 1, "{:#?}", ran.out);
    assert_eq!(stopping[0]["reason"], "thread_panicked", "{}", stopping[0]);
    in_order(
        &ran.out,
        &[
            ("the stop", &event("assistant_stopping")),
            ("the capture's end", &event("capture_stopped")),
        ],
    );
    let stopped = of(&ran.out, "front_end_stopped");
    assert_eq!(stopped.len(), 1, "{:#?}", ran.out);
    assert_eq!(stopped[0]["end"], "stopped", "{}", stopped[0]);
    let refused = of(&ran.out, "alert_not_handed_off");
    assert_eq!(refused.len(), 1, "{:#?}", ran.out);
    assert_eq!(
        refused[0]["title"], "stopping: a thread panicked",
        "{}",
        refused[0]
    );
    let body = refused[0]["body"].as_str().unwrap();
    assert!(body.contains("thread \"worker\" panicked"), "{body}");
    let (view, block) = viewed(&ran);
    assert_eq!(view.state(Item::Stop), State::Trouble, "{block}");

    assert_replays(&ran);
}

#[test]
fn a_panic_is_found_before_the_bus_s_end() {
    let asked = std::cell::Cell::new(false);
    let ended = || {
        asked.set(true);
        true
    };
    assert_eq!(stopping(true, ended), Some(Stopping::ThreadPanicked));
    assert!(!asked.get(), "the bus's end was asked after a panic");
    assert_eq!(stopping(false, || true), Some(Stopping::BusEnded));
    assert_eq!(stopping(false, || false), None);
}

#[test]
fn a_turn_record_that_cannot_be_written_stops_the_capture_with_front_end_failed() {
    let ran = whole_run(Ending::RecordFailsAfter(3), Record::Kept);
    assert_eq!(ran.status, flex_card::FAILED, "{:#?}", ran.out);
    let failed = of(&ran.out, "front_end_failed");
    assert!(!failed.is_empty(), "{:#?}", ran.out);
    assert!(
        failed[0].to_string().contains("turn record"),
        "{}",
        failed[0]
    );
    assert!(
        first(&ran.out, "capture_stopped").is_some(),
        "{:#?}",
        ran.out
    );
    assert_eq!(ran.record.len(), 3, "{:#?}", ran.record);
    viewed(&ran);
}

#[test]
fn every_turn_record_file_a_run_deleted_is_on_stdout_in_order() {
    let ran = whole_run(Ending::Stop, Record::Rolled);
    assert_eq!(ran.status, flex_card::STOPPED, "{:#?}", ran.out);
    assert!(
        first(&ran.record, "turn_ended").is_some(),
        "{:#?}",
        ran.record
    );

    let mut left: Vec<u32> = std::fs::read_dir(ran.dir.path())
        .unwrap()
        .filter_map(|entry| Name::parse(entry.unwrap().file_name().to_str()?))
        .filter(|name| name.kind() == RECORD_KIND)
        .map(|name| name.seq())
        .collect();
    left.sort_unstable();
    let deleted: Vec<String> = record_names(ran.run)
        .take_while(|name| name.seq() < left[0])
        .map(|name| name.to_string())
        .collect();
    assert!(deleted.len() > 1, "{left:?}");
    assert_eq!(pruned_files(&ran.out), deleted, "{:#?}", ran.out);
}

/// The names of run `run`'s turn record's files, from its first.
fn record_names(run: u32) -> impl Iterator<Item = Name> {
    std::iter::successors(Name::first(RECORD_KIND, run, RECORD_ID).ok(), Name::next)
}

/// The files `out`'s `turn_record_pruned` lines name, in order.
fn pruned_files(out: &[Value]) -> Vec<&str> {
    of(out, "turn_record_pruned")
        .iter()
        .map(|l| l["file"].as_str().unwrap())
        .collect()
}

/// A token file only its owner can read, in a directory of its own.
fn token_file() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let token = dir.path().join("token");
    std::fs::write(&token, "t0ken\n").unwrap();
    std::fs::set_permissions(&token, std::fs::Permissions::from_mode(0o600)).unwrap();
    (dir, token)
}

#[test]
fn a_deletion_the_capture_leaves_is_written_after_it_and_then_the_bus_is_closed() {
    let dir = tempfile::tempdir().unwrap();
    let (_token_dir, token) = token_file();
    let bus = BusServer::start(Script::default());
    let text = whole(
        dir.path().to_str().unwrap(),
        bus.url(),
        token.to_str().unwrap(),
    );
    let text = restated(&text, "[bus]", "first_attach_ms", "5000");
    let text = restated(&text, "[turn_record]", "file_bytes", "1");
    let text = restated(&text, "[turn_record]", "budget_bytes", "2");
    let args = parsed_args(&text);
    let attachment = Arc::new(attach(&args.settings, &AtomicBool::new(false)).unwrap());
    let (deleting, pruned) = mpsc::channel();
    let (alerting, outcomes) = alerting(&attachment, &args);
    let (_checkpointing, checkpoints) = mpsc::channel();

    let mut lines = CaptureLines::new(Lines::new(PROGRAM, Vec::new()));
    let after = After {
        waiting: Waiting {
            pruned: &pruned,
            outcomes: &outcomes,
            checkpoints: &checkpoints,
        },
        attachment: &attachment,
        alerting,
        panicked: &Flag::new(),
    };
    let status = served(&mut lines, after, |lines| {
        let mut series = open_record(dir.path(), 1, RECORD_ID, &args.settings, deleting).unwrap();
        for n in 0..3 {
            writeln!(series, "{{\"n\":{n}}}").unwrap();
            series.flush().unwrap();
        }
        drop(series);
        assert!(
            !matches!(attachment.status(), bus::Status::Ended(_)),
            "{:?}",
            attachment.status()
        );
        turn_lines::assistant_stopping(lines.lines(), Stopping::BusEnded);
        Ended::on(Failure::Halted {
            after: AFTER_BUS_ENDED.to_owned(),
        })
    });
    assert_eq!(status, flex_card::FAILED);
    assert!(
        matches!(attachment.status(), bus::Status::Ended(_)),
        "{:?}",
        attachment.status()
    );

    let out = parsed(&lines.into_inner());
    let last_of_capture = out
        .iter()
        .position(|l| l["event"] == "assistant_stopping")
        .unwrap();
    let deleted: Vec<String> = record_names(1).take(2).map(|n| n.to_string()).collect();
    assert_eq!(pruned_files(&out[last_of_capture..]), deleted, "{out:#?}");
    let bytes = of(&out, "turn_record_pruned")[0]["bytes"].as_u64().unwrap();
    assert!(bytes > 0, "{out:#?}");
}

/// The alerts `bus` has read, by severity and title, once it has read
/// `count` of them; panics past ten seconds. The server reads a frame on a
/// thread of its own, so an alert written before the close may be read
/// after the process has returned.
fn alerts_read(bus: &BusServer, count: usize) -> Vec<(bus::Severity, String)> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let alerts: Vec<_> = bus
            .reads()
            .into_iter()
            .filter_map(|read| match read {
                Read::Alert {
                    severity, title, ..
                } => Some((severity, title)),
                _ => None,
            })
            .collect();
        if alerts.len() >= count {
            return alerts;
        }
        assert!(Instant::now() < deadline, "{} alerts read", alerts.len());
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_transcriber_that_fails_is_alerted_on_a_bus_that_grants_alerts() {
    let ran = run_over(
        Ending::StopOnceHeard,
        Record::Kept,
        "",
        Behavior::Status(500, "the model is not loaded"),
        Script {
            alert_granted: true,
            ..Script::default()
        },
    );
    assert_eq!(ran.status, flex_card::STOPPED, "{:#?}", ran.out);
    let handed = of(&ran.out, "alert_handed_off");
    assert_eq!(handed.len(), 1, "{:#?}", ran.out);
    assert_eq!(handed[0]["kind"], "transcriber", "{}", handed[0]);
    assert_eq!(handed[0]["severity"], "warning", "{}", handed[0]);
    let title = handed[0]["title"].as_str().unwrap();
    assert!(title.starts_with("speech-to-text failed: "), "{title}");
    let body = handed[0]["body"].as_str().unwrap();
    assert!(body.starts_with("flex_assistant, pod "), "{body}");
    assert!(
        of(&ran.out, "alert_not_handed_off").is_empty(),
        "{:#?}",
        ran.out
    );
    assert_eq!(
        alerts_read(&ran.bus, 1),
        [(bus::Severity::Warning, title.to_owned())]
    );
}

#[test]
fn a_transcriber_that_fails_on_a_bus_that_grants_no_alert_is_not_handed_off() {
    let ran = run_over(
        Ending::StopOnceHeard,
        Record::Kept,
        "",
        Behavior::Status(500, "the model is not loaded"),
        Script::default(),
    );
    assert_eq!(ran.status, flex_card::STOPPED, "{:#?}", ran.out);
    let refused = of(&ran.out, "alert_not_handed_off");
    assert_eq!(refused.len(), 1, "{:#?}", ran.out);
    assert_eq!(refused[0]["kind"], "transcriber", "{}", refused[0]);
    assert_eq!(refused[0]["reason"], "not_granted", "{}", refused[0]);
    assert_eq!(refused[0]["may_still_page"], false, "{}", refused[0]);
    assert!(
        of(&ran.out, "alert_handed_off").is_empty(),
        "{:#?}",
        ran.out
    );
    assert_eq!(alerts_read(&ran.bus, 0), []);
}

/// A bus that refuses the utterance's publish. A run's publishes are read
/// in a fixed order: the `restarted` report, at the attachment, and then
/// the turn's utterance, so the script answers the second.
#[test]
fn a_publish_the_bus_refuses_is_its_line_in_the_record_and_an_alert_on_stdout() {
    let ran = run_over(
        Ending::Stop,
        Record::Kept,
        "",
        Behavior::Ok(TRANSCRIPT),
        Script {
            alert_granted: true,
            publishes: vec![PublishAnswer::Ok, PublishAnswer::Refused(Refusal::Failed)],
            ..Script::default()
        },
    );
    assert_eq!(ran.status, flex_card::STOPPED, "{:#?}", ran.out);
    let published: Vec<Read> = ran
        .bus
        .reads()
        .into_iter()
        .filter(|read| matches!(read, Read::Publish { .. }))
        .collect();
    assert_eq!(published.len(), 2, "{published:#?}");
    assert!(
        matches!(&published[1], Read::Publish { text, .. } if text.contains("\"type\":\"utterance\"")),
        "{published:#?}"
    );
    assert!(
        first(&ran.record, "brenn_utterance_publish_failed").is_some(),
        "{:#?}",
        ran.record
    );
    assert!(
        first(&ran.record, "brenn_utterance_sent").is_none(),
        "{:#?}",
        ran.record
    );

    let handed = of(&ran.out, "alert_handed_off");
    assert_eq!(handed.len(), 1, "{:#?}", ran.out);
    assert_eq!(handed[0]["kind"], "brain", "{}", handed[0]);
    assert_eq!(handed[0]["severity"], "warning", "{}", handed[0]);
    assert_eq!(
        handed[0]["title"], "publishing to the brain failed: utterance",
        "{}",
        handed[0]
    );
    for event in ["alert_not_handed_off", "alert_not_raised"] {
        assert!(of(&ran.out, event).is_empty(), "{event}: {:#?}", ran.out);
    }
    assert_eq!(
        alerts_read(&ran.bus, 1),
        [(
            bus::Severity::Warning,
            "publishing to the brain failed: utterance".to_owned()
        )]
    );
}

/// A bus that drops the attachment after the turn and takes the next
/// upgrade: the loss is a line at once, not raised, and the alert is
/// raised once the attachment is back, which is the only attachment it can
/// be read on.
#[test]
fn a_bus_lost_is_a_line_at_once_and_its_alert_is_raised_when_it_attaches_again() {
    let ran = run_over(
        Ending::BusDrops,
        Record::Kept,
        "",
        Behavior::Ok(TRANSCRIPT),
        Script {
            alert_granted: true,
            ..Script::default()
        },
    );
    assert_eq!(ran.status, flex_card::STOPPED, "{:#?}", ran.out);
    ran.bus.wait_attachments(2, Duration::from_secs(10));

    in_order(
        &ran.record,
        &[
            ("the turn's end", &event("turn_ended")),
            ("the loss", &event("brenn_detached")),
            ("the return", &event("brenn_attached")),
        ],
    );

    let held = of(&ran.out, "alert_not_raised");
    assert_eq!(held.len(), 1, "{:#?}", ran.out);
    assert_eq!(held[0]["kind"], "bus", "{}", held[0]);
    assert_eq!(held[0]["reason"], "at_next_attach", "{}", held[0]);
    assert_eq!(held[0]["title"], "the bus was lost", "{}", held[0]);

    let handed = of(&ran.out, "alert_handed_off");
    assert_eq!(handed.len(), 1, "{:#?}", ran.out);
    assert_eq!(handed[0]["kind"], "bus", "{}", handed[0]);
    assert_eq!(handed[0]["severity"], "warning", "{}", handed[0]);
    let title = handed[0]["title"].as_str().unwrap();
    assert!(title.starts_with(BUS_LOST_FOR), "{title}");
    in_order(
        &ran.out,
        &[
            ("the loss's line", &event("alert_not_raised")),
            ("the return's alert", &event("alert_handed_off")),
        ],
    );
    assert!(
        of(&ran.out, "alert_not_handed_off").is_empty(),
        "{:#?}",
        ran.out
    );
    assert_eq!(
        alerts_read(&ran.bus, 1),
        [(bus::Severity::Warning, title.to_owned())]
    );
}

/// A transcriber that fails every request. The transcript gate declines a
/// failed transcription and the turn listens again, so the command said a
/// second time is a second request in the same turn, and its failure is
/// inside the hold-down of `alerts.repeat_after_ms`.
#[test]
fn a_second_failed_transcription_inside_the_hold_down_is_a_line_and_no_alert() {
    let ran = run_over(
        Ending::Listened,
        Record::Kept,
        "",
        Behavior::Status(500, "the model is not loaded"),
        Script {
            alert_granted: true,
            ..Script::default()
        },
    );
    assert_eq!(ran.status, flex_card::STOPPED, "{:#?}", ran.out);
    assert_eq!(ran.transcribed.len(), 2, "{:#?}", ran.record);

    let handed = of(&ran.out, "alert_handed_off");
    assert_eq!(handed.len(), 1, "{:#?}", ran.out);
    assert_eq!(handed[0]["kind"], "transcriber", "{}", handed[0]);
    let title = handed[0]["title"].as_str().unwrap();
    assert!(title.starts_with("speech-to-text failed: "), "{title}");

    let held = of(&ran.out, "alert_not_raised");
    assert_eq!(held.len(), 1, "{:#?}", ran.out);
    assert_eq!(held[0]["kind"], "transcriber", "{}", held[0]);
    assert_eq!(held[0]["reason"], "held_down", "{}", held[0]);
    assert_eq!(held[0]["earlier"], 0, "{}", held[0]);
    in_order(
        &ran.out,
        &[
            ("the first failure's alert", &event("alert_handed_off")),
            ("the second failure's line", &event("alert_not_raised")),
        ],
    );
    assert!(
        of(&ran.out, "alert_not_handed_off").is_empty(),
        "{:#?}",
        ran.out
    );
    assert_eq!(
        alerts_read(&ran.bus, 1),
        [(bus::Severity::Warning, title.to_owned())]
    );
}

#[test]
fn the_transcriber_sends_a_phrase_it_is_handed_as_wake_phrase_says() {
    let dir = tempfile::tempdir().unwrap();
    let (_token_dir, token) = token_file();
    let service = HttpServer::start(Behavior::Ok(TRANSCRIPT));
    let text = whole(
        dir.path().to_str().unwrap(),
        "ws://127.0.0.1:9/attach",
        token.to_str().unwrap(),
    );
    let text = restated(&text, "[transcription]", "url", &quoted(service.url()));
    let text = restated(&text, "[transcription]", "wake_phrase", "\"prompt\"");
    let mut clients = Clients::new(&parsed_args(&text)).unwrap();
    let frames = [0_i16; 1_600];
    let audio = transcript::Audio::new(&frames, RATE).unwrap();
    let phrase = transcript::Phrase::new("Hey Jarvis,").unwrap();
    clients.transcriber.transcribe(audio, Some(phrase)).unwrap();
    clients.transcriber.transcribe(audio, None).unwrap();
    let requests = service.requests();
    assert_eq!(requests.len(), 2);
    let request = String::from_utf8_lossy(&requests[0]);
    assert!(
        request.contains("name=\"prompt\"\r\n\r\nHey Jarvis,\r\n"),
        "{request}"
    );
    assert!(!request.contains("name=\"hotwords\""), "{request}");
    let request = String::from_utf8_lossy(&requests[1]);
    assert!(!request.contains("name=\"prompt\""), "{request}");
    assert!(!request.contains("name=\"hotwords\""), "{request}");
}

/// The directories a statement names, held for as long as it is used.
type Held = (tempfile::TempDir, tempfile::TempDir);

/// A bus server that grants alerts, the attachment to it, and the
/// arguments of a statement attaching to it.
fn granted_bus() -> (BusServer, Arc<Attachment>, Args, Held) {
    let dir = tempfile::tempdir().unwrap();
    let (token_dir, token) = token_file();
    let bus = BusServer::start(Script {
        alert_granted: true,
        ..Script::default()
    });
    let text = whole(
        dir.path().to_str().unwrap(),
        bus.url(),
        token.to_str().unwrap(),
    );
    let args = parsed_args(&restated(&text, "[bus]", "first_attach_ms", "5000"));
    let attachment = Arc::new(attach(&args.settings, &AtomicBool::new(false)).unwrap());
    (bus, attachment, args, (dir, token_dir))
}

/// `capture` served over `attachment` with no deletions: its exit status
/// and the lines written.
fn served_alone(
    attachment: &Arc<Attachment>,
    args: &Args,
    capture: impl FnOnce(&mut CaptureLines<Vec<u8>>) -> Ended,
) -> (u8, Vec<Value>) {
    served_flagged(attachment, args, &Flag::new(), capture)
}

/// [`served_alone`] with `panicked` as the flag a panic raises.
fn served_flagged(
    attachment: &Arc<Attachment>,
    args: &Args,
    panicked: &Flag,
    capture: impl FnOnce(&mut CaptureLines<Vec<u8>>) -> Ended,
) -> (u8, Vec<Value>) {
    served_telling(attachment, args, panicked, |lines, _| capture(lines))
}

/// [`served_flagged`] with `capture` handed a sender of troubles to the
/// alerts' thread, as what runs beside the capture holds one.
fn served_telling(
    attachment: &Arc<Attachment>,
    args: &Args,
    panicked: &Flag,
    capture: impl FnOnce(&mut CaptureLines<Vec<u8>>, &Sender<Trouble>) -> Ended,
) -> (u8, Vec<Value>) {
    let (_deleting, pruned) = mpsc::channel();
    let (alerting, outcomes) = alerting(attachment, args);
    let troubles = alerting.troubles.clone();
    let capture = move |lines: &mut CaptureLines<Vec<u8>>| capture(lines, &troubles);
    let (_checkpointing, checkpoints) = mpsc::channel();
    let mut lines = CaptureLines::new(Lines::new(PROGRAM, Vec::new()));
    let after = After {
        waiting: Waiting {
            pruned: &pruned,
            outcomes: &outcomes,
            checkpoints: &checkpoints,
        },
        attachment,
        alerting,
        panicked,
    };
    let status = served(&mut lines, after, capture);
    (status, parsed(&lines.into_inner()))
}

#[test]
fn a_halt_whose_party_sent_nothing_is_alerted_with_its_status_before_the_close() {
    let (bus, attachment, args, _token) = granted_bus();
    let (status, out) = served_alone(&attachment, &args, |_| {
        Ended::on(Failure::Halted {
            after: "something".to_owned(),
        })
    });
    assert_eq!(status, flex_card::FAILED);
    assert!(
        matches!(attachment.status(), bus::Status::Ended(_)),
        "{:?}",
        attachment.status()
    );
    let handed = of(&out, "alert_handed_off");
    assert_eq!(handed.len(), 1, "{out:#?}");
    assert_eq!(handed[0]["kind"], "stop", "{}", handed[0]);
    assert_eq!(
        handed[0]["title"], "stopping: exit status 1",
        "{}",
        handed[0]
    );
    assert_eq!(
        alerts_read(&bus, 1),
        [(
            bus::Severity::Critical,
            "stopping: exit status 1".to_owned()
        )]
    );
}

#[test]
fn a_capture_failed_is_alerted_with_its_reason_and_the_status_is_not() {
    let (bus, attachment, args, _token) = granted_bus();
    let (status, out) = served_alone(&attachment, &args, |lines| {
        lines.failed_as(
            capture_lines::FailReason::DestinationFull,
            "under the floor",
            Some(320),
            clock_pair(),
        );
        Ended::on(Failure::Capture {
            reason: capture_lines::FailReason::DestinationFull,
            detail: "under the floor".to_owned(),
        })
    });
    assert_eq!(status, flex_card::FAILED);
    let handed = of(&out, "alert_handed_off");
    assert_eq!(handed.len(), 1, "{out:#?}");
    assert_eq!(
        handed[0]["title"], "stopping: capture failed: destination_full",
        "{}",
        handed[0]
    );
    assert!(
        handed[0]["body"]
            .as_str()
            .unwrap()
            .contains("under the floor"),
        "{}",
        handed[0]
    );
    assert_eq!(
        alerts_read(&bus, 1),
        [(
            bus::Severity::Critical,
            "stopping: capture failed: destination_full".to_owned()
        )]
    );
}

#[test]
fn a_clean_stop_after_a_thread_panicked_exits_1_and_is_alerted_with_the_first_panic() {
    let (bus, attachment, args, _token) = granted_bus();
    let panicked = Flag::new();
    panicked.raise(watched_panic());
    panicked.raise(Panic {
        thread: Some("later".to_owned()),
        location: None,
        message: None,
    });
    let (status, out) = served_flagged(&attachment, &args, &panicked, |_| Ended::default());
    assert_eq!(status, flex_card::FAILED);
    let handed = of(&out, "alert_handed_off");
    assert_eq!(handed.len(), 1, "{out:#?}");
    assert_eq!(
        handed[0]["title"], "stopping: a thread panicked",
        "{}",
        handed[0]
    );
    let body = handed[0]["body"].as_str().unwrap();
    assert!(
        body.contains("thread \"worker\" panicked at src/worker.rs:7:9: on purpose"),
        "{body}"
    );
    assert_eq!(
        alerts_read(&bus, 1),
        [(
            bus::Severity::Critical,
            "stopping: a thread panicked".to_owned()
        )]
    );
}

#[test]
fn a_panic_is_alerted_before_the_failures_the_session_ended_on() {
    let (bus, attachment, args, _token) = granted_bus();
    let panicked = Flag::new();
    panicked.raise(watched_panic());
    let (status, out) = served_flagged(&attachment, &args, &panicked, |_| {
        Ended::on(Failure::FrontEnd {
            stalled: false,
            detail: "the pipeline's thread panicked".to_owned(),
        })
    });
    assert_eq!(status, flex_card::FAILED);
    let titles = [
        "stopping: a thread panicked",
        "stopping: the turn pipeline ended",
    ];
    assert_eq!(handed_titles(&out), titles, "{out:#?}");
    assert_eq!(
        alerts_read(&bus, 2),
        titles.map(|t| (bus::Severity::Critical, t.to_owned()))
    );
}

#[test]
fn a_front_end_that_drops_is_alerted_once_a_run_and_each_later_drop_is_a_line() {
    let (bus, attachment, args, _token) = granted_bus();
    let stretch = |since_frame, at_frame| front_end_lines::Dropped {
        since_frame,
        at_frame,
        blocks_queue_full: 1,
        blocks_catching_up: 4,
        frames: 1_600,
    };
    let (status, out) = served_telling(&attachment, &args, &Flag::new(), |_, troubles| {
        for (since, at) in [(0, 160_000), (160_000, 320_000), (320_000, 480_000)] {
            troubles
                .send(front_end_dropped(&stretch(since, at)))
                .unwrap();
        }
        Ended::default()
    });
    assert_eq!(status, flex_card::STOPPED);
    let handed = of(&out, "alert_handed_off");
    assert_eq!(handed.len(), 1, "{out:#?}");
    assert_eq!(handed[0]["kind"], "front_end", "{}", handed[0]);
    assert_eq!(handed[0]["title"], "the front end dropped audio");
    let body = handed[0]["body"].as_str().unwrap();
    assert!(
        body.contains(
            "5 blocks, 1600 frames, dropped between capture frames 0 and 160000: \
             1 with the queue full, 4 while catching up."
        ),
        "{body}"
    );
    assert!(body.ends_with(alert_policy::ONCE_PER_RUN), "{body}");
    let not_raised = of(&out, "alert_not_raised");
    assert_eq!(not_raised.len(), 2, "{out:#?}");
    for (line, earlier) in not_raised.iter().zip([0, 1]) {
        assert_eq!(line["kind"], "front_end", "{line}");
        assert_eq!(line["reason"], "once_per_run", "{line}");
        assert_eq!(line["earlier"], earlier, "{line}");
    }
    assert!(
        of(&out, "alert_not_raised")[1]["body"]
            .as_str()
            .unwrap()
            .contains("between capture frames 320000 and 480000"),
        "{out:#?}"
    );
    assert_eq!(
        alerts_read(&bus, 1),
        [(
            bus::Severity::Warning,
            "the front end dropped audio".to_owned()
        )]
    );
}

#[test]
fn a_capture_that_lost_audio_is_alerted_once_a_run() {
    let (bus, attachment, args, _token) = granted_bus();
    let (status, out) = served_telling(&attachment, &args, &Flag::new(), |_, troubles| {
        for (since_frame, at_frame) in [(0, 160_000), (160_000, 320_000)] {
            troubles
                .send(Trouble::CaptureGaps {
                    since_frame,
                    at_frame,
                    gaps: 1,
                })
                .unwrap();
        }
        Ended::default()
    });
    assert_eq!(status, flex_card::STOPPED);
    let handed = of(&out, "alert_handed_off");
    assert_eq!(handed.len(), 1, "{out:#?}");
    assert_eq!(handed[0]["kind"], "capture", "{}", handed[0]);
    let not_raised = of(&out, "alert_not_raised");
    assert_eq!(not_raised.len(), 1, "{out:#?}");
    assert_eq!(not_raised[0]["reason"], "once_per_run", "{}", not_raised[0]);
    assert_eq!(
        alerts_read(&bus, 1),
        [(bus::Severity::Warning, "the capture lost audio".to_owned())]
    );
}

#[test]
fn checkpoints_not_written_by_the_end_are_their_lines_and_one_alert_a_run() {
    let (bus, attachment, args, _token) = granted_bus();
    let (_deleting, pruned) = mpsc::channel();
    let (alerting, outcomes) = alerting(&attachment, &args);
    let (checkpointing, checkpoints) = mpsc::channel();
    let mut lines = CaptureLines::new(Lines::new(PROGRAM, Vec::new()));
    let after = After {
        waiting: Waiting {
            pruned: &pruned,
            outcomes: &outcomes,
            checkpoints: &checkpoints,
        },
        attachment: &attachment,
        alerting,
        panicked: &Flag::new(),
    };
    let status = served(&mut lines, after, |_| {
        // As the pipeline's finish fails to write them, after what runs
        // beside the capture has stopped.
        for seq in [2, 3] {
            checkpointing
                .send(CheckpointEvent::Failed {
                    file: format!("run-1-000{seq}.state"),
                    detail: "No space left on device (os error 28)".to_owned(),
                })
                .unwrap();
        }
        Ended::default()
    });
    assert_eq!(status, flex_card::STOPPED);
    let out = parsed(&lines.into_inner());
    let failed = of(&out, "turn_checkpoint_failed");
    assert_eq!(failed.len(), 2, "{out:#?}");
    let handed = of(&out, "alert_handed_off");
    assert_eq!(handed.len(), 1, "{out:#?}");
    assert_eq!(handed[0]["kind"], "checkpoint", "{}", handed[0]);
    assert!(
        handed[0]["body"]
            .as_str()
            .unwrap()
            .contains("run-1-0002.state: No space left on device (os error 28)"),
        "{}",
        handed[0]
    );
    let not_raised = of(&out, "alert_not_raised");
    assert_eq!(not_raised.len(), 1, "{out:#?}");
    assert_eq!(not_raised[0]["reason"], "once_per_run", "{}", not_raised[0]);
    assert_eq!(
        alerts_read(&bus, 1),
        [(
            bus::Severity::Warning,
            "a checkpoint was not written".to_owned()
        )]
    );
}

#[test]
fn stdout_lost_is_one_trouble_with_its_error_and_lines_that_write_are_none() {
    struct Closed;
    impl io::Write for Closed {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::from(io::ErrorKind::BrokenPipe))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut said = false;
    let mut writing = Lines::new(PROGRAM, Vec::new());
    writing.emit("written", &serde_json::json!({}));
    assert_eq!(lines_lost(&mut said, &writing), None);
    assert!(!said);

    let mut closed = Lines::new(PROGRAM, Closed);
    assert_eq!(lines_lost(&mut said, &closed), None, "nothing written yet");
    closed.emit("unwritten", &serde_json::json!({}));
    let detail = io::Error::from(io::ErrorKind::BrokenPipe).to_string();
    assert_eq!(
        lines_lost(&mut said, &closed),
        Some(Trouble::LinesLost { detail })
    );
    assert!(said);
    assert_eq!(lines_lost(&mut said, &closed), None, "said once");
}

#[test]
fn stdout_lost_is_alerted_once_a_run() {
    let (bus, attachment, args, _token) = granted_bus();
    let (status, out) = served_telling(&attachment, &args, &Flag::new(), |_, troubles| {
        for _ in 0..2 {
            troubles
                .send(Trouble::LinesLost {
                    detail: "Broken pipe (os error 32)".to_owned(),
                })
                .unwrap();
        }
        Ended::default()
    });
    assert_eq!(status, flex_card::STOPPED);
    let handed = of(&out, "alert_handed_off");
    assert_eq!(handed.len(), 1, "{out:#?}");
    assert_eq!(handed[0]["kind"], "stdout", "{}", handed[0]);
    assert_eq!(of(&out, "alert_not_raised").len(), 1, "{out:#?}");
    assert_eq!(
        alerts_read(&bus, 1),
        [(
            bus::Severity::Warning,
            "stdout can no longer be written".to_owned()
        )]
    );
}

/// The titles of the `alert_handed_off` lines in `out`, in order.
fn handed_titles(out: &[Value]) -> Vec<&str> {
    of(out, "alert_handed_off")
        .iter()
        .map(|l| l["title"].as_str().unwrap())
        .collect()
}

#[test]
fn a_session_refused_before_the_capture_is_alerted_with_each_reason_in_order() {
    let (bus, attachment, args, _token) = granted_bus();
    let (status, out) = served_alone(&attachment, &args, |_| Ended {
        failures: vec![
            Failure::Routing {
                reason: route_lines::RefuseReason::Write,
                detail: "the write did not take".to_owned(),
            },
            Failure::RoutingNotRestored {
                detail: "ROUTING NOT RESTORED: gone".to_owned(),
            },
        ],
    });
    assert_eq!(status, flex_card::FAILED);
    let titles = [
        "stopping: routing refused: write",
        "stopping: the routing was not put back",
    ];
    assert_eq!(handed_titles(&out), titles, "{out:#?}");
    let handed = of(&out, "alert_handed_off");
    assert!(
        handed[0]["body"]
            .as_str()
            .unwrap()
            .contains("the write did not take"),
        "{}",
        handed[0]
    );
    assert_eq!(
        alerts_read(&bus, 2),
        titles.map(|t| (bus::Severity::Critical, t.to_owned()))
    );

    let (bus, attachment, args, _token) = granted_bus();
    let (status, out) = served_alone(&attachment, &args, |_| {
        Ended::on(Failure::Playback {
            reason: playback_lines::FailReason::Mixer,
            detail: "PCM read back 3".to_owned(),
        })
    });
    assert_eq!(status, flex_card::FAILED);
    assert_eq!(
        handed_titles(&out),
        ["stopping: playback failed: mixer"],
        "{out:#?}"
    );
    assert_eq!(alerts_read(&bus, 1).len(), 1);
}

#[test]
fn a_front_end_given_up_or_ended_is_alerted_as_such_and_a_halt_beside_adds_nothing() {
    let (bus, attachment, args, _token) = granted_bus();
    let (status, out) = served_alone(&attachment, &args, |_| Ended {
        failures: vec![
            Failure::FrontEnd {
                stalled: true,
                detail: "no block was taken".to_owned(),
            },
            Failure::Halted {
                after: "playback failed".to_owned(),
            },
            Failure::FrontEnd {
                stalled: false,
                detail: "the consumer failed".to_owned(),
            },
        ],
    });
    assert_eq!(status, flex_card::FAILED);
    let titles = [
        "stopping: the front end did not keep up",
        "stopping: the turn pipeline ended",
    ];
    assert_eq!(handed_titles(&out), titles, "{out:#?}");
    assert!(
        of(&out, "alert_handed_off")[1]["body"]
            .as_str()
            .unwrap()
            .contains("the consumer failed"),
        "{out:#?}"
    );
    assert_eq!(
        alerts_read(&bus, 2),
        titles.map(|t| (bus::Severity::Critical, t.to_owned()))
    );
}

#[test]
fn a_clean_stop_raises_nothing() {
    let (bus, attachment, args, _token) = granted_bus();
    let (status, out) = served_alone(&attachment, &args, |_| Ended::default());
    assert_eq!(status, flex_card::STOPPED);
    assert!(of(&out, "alert_handed_off").is_empty(), "{out:#?}");
    assert!(of(&out, "alert_not_handed_off").is_empty(), "{out:#?}");
    assert_eq!(alerts_read(&bus, 0), []);
}

#[test]
fn a_failed_wake_s_clip_that_cannot_be_read_refuses_the_start_naming_its_path() {
    let dir = tempfile::tempdir().unwrap();
    let (_token_dir, token) = token_file();
    let bus = BusServer::start(Script::default());
    let missing = dir.path().join("could-not-hear.wav");
    let missing = missing.to_str().unwrap();
    let text = restated(
        &whole(
            dir.path().to_str().unwrap(),
            bus.url(),
            token.to_str().unwrap(),
        ),
        "[bus]",
        "first_attach_ms",
        "5000",
    );
    let text = statement_text::added(
        &text,
        "[speech]",
        &format!("notice_untranscribed_clip = {}", quoted(missing)),
    );
    let args = parsed_args(&text);
    let attachment = Arc::new(attach(&args.settings, &AtomicBool::new(false)).unwrap());
    let (_deleting, pruned) = mpsc::channel();
    let (_told, outcomes) = mpsc::channel();
    let (checkpointing, checkpoints) = mpsc::channel();
    let (troubles, _seen) = mpsc::channel();
    let dir = tempfile::tempdir().unwrap();
    let checkpointer =
        open_checkpoints(dir.path(), 1, RECORD_ID, &args.settings, checkpointing).unwrap();
    let timebase = Timebase {
        stream_key: args.card.stream_key().0,
        clock_id: args.card.clock().id.0,
        epoch: frame_log::Epoch {
            id: "0123456789abcdef".to_owned(),
            first_seen_wall_us: 1,
        },
        host_boot_id: "01234567-89ab-cdef-0123-456789abcdef".to_owned(),
    };
    let panicked = Flag::new();
    let refused = assist(
        &args,
        &Facts {
            epoch: EpochId(EPOCH_ID),
            timebase: &timebase,
            record_id: RECORD_ID,
        },
        pinned_models(&args),
        pinned_heads(&args).sha256(),
        Clients::new(&args).unwrap(),
        attachment,
        SharedOut::default(),
        Device::from(&playback_opened()),
        Vec::new(),
        checkpointer,
        troubles,
        Waiting {
            pruned: &pruned,
            outcomes: &outcomes,
            checkpoints: &checkpoints,
        },
        &panicked,
    );
    let Err(why) = refused else {
        panic!("a clip that cannot be read starts the assistant");
    };
    assert!(why.starts_with(&format!("{missing}: ")), "{why}");
}
