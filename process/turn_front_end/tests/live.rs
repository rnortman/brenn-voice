//! [`turn_front_end::Live`] driven as a relay's consumer on the test's
//! thread, over [`turn_front_end::serve`]'s workers with scripted services
//! and a bus server bound on the loopback address; a whole turn so driven,
//! written as a recording beside its record and replayed with
//! [`turn_front_end::replay`]; and the workers on their own.
//!
//! **Clocks.** Every frame index is of `turn_script`'s capture clock in the
//! epoch the `Live` was told: [`EPOCH`], or the recording's for a run that
//! is replayed. Blocks are handed consecutively from frame 0; a gap moves
//! the index by the frames it lost and a block dropped by a block's
//! frames. `now` is a scripted clock that moves one millisecond at each
//! reading, from zero. The synthesiser's clock is the synthesiser's thread's
//! own scripted reading, which moves [`SYNTHESIS_TAKES`] at each synthesis
//! and at nothing else.

use std::cell::Cell;
use std::collections::VecDeque;
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use aec_beams_front_end::replay::{EndKind, ReplayEnd};
use alert_policy::Trouble;
use alsa_pcm::{Opened, StreamGranted};
use announcements::Owner;
use audio_input::{ClockPair, DropCause, Gap, InputBlock, LossCause, SampleFormat};
use block_relay::{Consumer, Handed};
use brain_codec::TurnRef;
use brenn_stage::{Address, Span, StreamKey};
use bus::Event;
use bus_attachment::{Attachment, Params};
use event_lines::Lines;
use loopback_bus::{Read, Script, Server};
use playback_lines::{Device, Unsynthesised};
use recorded_series::{Capture, Shared, of, walk_of, without_ts};
use reply_playback::{ClipError, Gain, Shape};
use scripted_card::FakeOut;
use secret_file::{Posture, Secret};
use serde_json::Value;
use state_series::StateSeries;
use synthesis::{Speech, Synthesiser, Text};
use transcript::{Audio, Failure, FailureKind, Phrase, Transcriber, Transcript};
use turn_front_end::{
    CHECKPOINT_KIND, CHECKPOINT_REST_BYTES, CheckpointEvent, Checkpointer, Live, Notices, Replies,
    Served, Services, SpeechArgs, Spoken, Untranscribed, Workers, checkpoint_pruned,
    checkpoint_room, replay, serve,
};
use turn_ledger::{Notice, Voice, What};
use turn_lines::{Detail, Input, Started};
use turn_pipeline::Pipeline;
use turn_script::{BLOCK, CAPTURED, CLOCK, EPOCH, spoken};
use wire_frames::wide::FrontEndDropCause;

const WAIT: Duration = Duration::from_secs(10);

/// A clock that moves one millisecond at each reading.
type Clock = Box<dyn FnMut() -> Duration + Send>;

fn clock() -> Clock {
    let ms = AtomicU64::new(0);
    Box::new(move || Duration::from_millis(ms.fetch_add(1, Ordering::Relaxed) + 1))
}

thread_local! {
    /// The reading of [`synthesis_clock`] on this thread.
    static SYNTHESIS_NOW: Cell<Duration> = const { Cell::new(Duration::ZERO) };
}

/// How long each scripted synthesis takes on [`synthesis_clock`].
const SYNTHESIS_TAKES: Duration = Duration::from_millis(250);

/// A clock that reads the calling thread's [`SYNTHESIS_NOW`], which only a
/// [`ScriptedSynth`] on that thread moves.
fn synthesis_clock() -> Clock {
    Box::new(|| SYNTHESIS_NOW.with(Cell::get))
}

/// The gain a reply with no `<volume/>` marker is made at: `turn_script`'s
/// standing volume, not unity, so a clip made at another gain is told apart.
fn reply_gain() -> Gain {
    Gain::from_db(turn_script::VOLUME.held_db).unwrap()
}

/// A writer into `out` that fails every write once `broken` is raised.
struct Breakable {
    out: Shared,
    broken: Arc<AtomicBool>,
}

impl Write for Breakable {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.broken.load(Ordering::Acquire) {
            return Err(io::Error::other("the disk is full"));
        }
        self.out.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// A transcriber that reports each request's frames, rate and phrase, then
/// waits for the test to release it, then hears `what time is it`.
struct GatedTranscriber {
    asked: Sender<(usize, u32, Option<String>)>,
    release: Receiver<()>,
}

impl Transcriber for GatedTranscriber {
    fn transcribe(
        &mut self,
        audio: Audio<'_>,
        phrase: Option<Phrase<'_>>,
    ) -> Result<Transcript, Failure> {
        let _ = self.asked.send((
            audio.frames().len(),
            audio.rate_hz(),
            phrase.map(|p| p.as_str().to_owned()),
        ));
        let _ = self.release.recv();
        Ok(spoken("what time is it"))
    }
}

/// A transcriber whose `n`th request waits `delays[n]`, then hears `n`.
struct Delayed {
    delays: VecDeque<Duration>,
    n: usize,
}

impl Transcriber for Delayed {
    fn transcribe(
        &mut self,
        _audio: Audio<'_>,
        _phrase: Option<Phrase<'_>>,
    ) -> Result<Transcript, Failure> {
        std::thread::sleep(self.delays.pop_front().unwrap_or_default());
        self.n += 1;
        Ok(spoken(&format!("{}", self.n - 1)))
    }
}

/// What a scripted synthesiser answers.
#[derive(Clone)]
enum Answer {
    Speech { rate_hz: u32, channels: u16 },
    Fails,
}

/// A synthesiser that reports each text, waits for the test to release it
/// where it is gated, moves its thread's [`SYNTHESIS_NOW`] by
/// [`SYNTHESIS_TAKES`], then answers as scripted.
struct ScriptedSynth {
    asked: Sender<String>,
    release: Option<Receiver<()>>,
    answer: Answer,
}

impl Synthesiser for ScriptedSynth {
    fn synthesise(&mut self, text: Text<'_>) -> Result<Speech, Failure> {
        let _ = self.asked.send(text.as_str().to_owned());
        if let Some(release) = &self.release {
            let _ = release.recv();
        }
        SYNTHESIS_NOW.with(|now| now.set(now.get() + SYNTHESIS_TAKES));
        match self.answer {
            Answer::Speech { rate_hz, channels } => {
                Ok(Speech::new(vec![1_000; 320 * channels as usize], rate_hz, channels).unwrap())
            }
            Answer::Fails => Err(Failure {
                kind: FailureKind::Refused,
                detail: "no voice".to_owned(),
            }),
        }
    }
}

fn params(url: &str, dir: &tempfile::TempDir) -> Params {
    let path = dir.path().join("token");
    std::fs::write(&path, "t0ken\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    Params {
        url: url.to_owned(),
        token: Secret::read(&path, "token file", Posture::OwnerOnly).unwrap(),
        ident: "turn_front_end test".to_owned(),
        ca_pem: None,
        first_attach: Duration::from_secs(5),
    }
}

/// The playback stream every reply here is made for.
const STREAM: Shape = Shape {
    rate_hz: 16_000,
    channels: 2,
};

/// The workers over `transcriber` and `synthesiser`, attached to `server`,
/// with `notices` loaded for the stream.
fn served(
    server: &Server,
    transcriber: impl Transcriber + Send + 'static,
    synthesiser: impl Synthesiser + Send + 'static,
    notices: Notices,
) -> Served {
    let dir = tempfile::tempdir().unwrap();
    let attachment = Attachment::attach(params(server.url(), &dir), &mut || false).unwrap();
    serve(
        Services {
            transcriber: Box::new(transcriber),
            synthesiser: Box::new(synthesiser),
            attachment: Arc::new(attachment),
            budgets: brain_bus::Budgets::default(),
            notices: notices.load(STREAM).unwrap(),
        },
        synthesis_clock(),
    )
}

fn header() -> Started {
    Started {
        record_id: "0123456789abcdef0123456789abcdef".to_owned(),
        stream_key: CAPTURED,
        clock_id: CLOCK.id,
        nominal_rate_hz: CLOCK.nominal_hz.get(),
        epoch_id: EPOCH,
        epoch_first_seen_wall_us: 1_700_000_000_000_000,
        host_boot_id: "6f1c2d3e-4a5b-4c6d-8e7f-0123456789ab".to_owned(),
        now_origin_mono_us: 0,
        turn_tag: "t".to_owned(),
        earlier_epochs: 0,
        detail: Detail::Decisions,
    }
}

/// A `Live` over a fresh pipeline and the workers around it, the record's
/// lines in `record`, the wake phrase and command still to hand, and the
/// recording every item handed is also written to, where one is kept.
struct Rig {
    live: Live<Breakable, Clock>,
    record: Shared,
    broken: Arc<AtomicBool>,
    voices: Sender<Input>,
    spoken: Receiver<Spoken>,
    cuts: Receiver<Owner>,
    troubles: Receiver<Trouble>,
    workers: Workers,
    wave: VecDeque<[i16; 3]>,
    next: u64,
    capture: Option<Capture>,
    checkpoint_events: Receiver<CheckpointEvent>,
    /// Held so that the checkpoints' directory lives as long as the rig.
    _state_dir: tempfile::TempDir,
}

/// The run every rig's checkpoints are named for.
const RUN: u32 = 1;

/// Opens a rig's checkpoint series over the events' sender.
type OpenSeries = Box<dyn FnOnce(&Sender<CheckpointEvent>) -> StateSeries>;

/// How a rig takes checkpoints: into `dir`, every `every_frames`, through
/// the series `series` opens.
struct Checkpoints {
    dir: tempfile::TempDir,
    every_frames: u64,
    series: OpenSeries,
}

impl Checkpoints {
    /// None taken.
    fn never() -> Checkpoints {
        Checkpoints::every(u64::MAX, 1 << 40)
    }

    /// Every `every_frames`, under `budget_bytes`, each deletion an event.
    fn every(every_frames: u64, budget_bytes: u64) -> Checkpoints {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_owned();
        Checkpoints {
            dir,
            every_frames,
            series: Box::new(move |events| {
                StateSeries::open(
                    &path,
                    CHECKPOINT_KIND,
                    RUN,
                    budget_bytes,
                    checkpoint_pruned(events.clone()),
                )
                .unwrap()
            }),
        }
    }

    /// Every `every_frames`, under `budget_bytes`, each deletion an event
    /// sent only once the test has sent to the gate returned.
    fn gated(every_frames: u64, budget_bytes: u64) -> (Checkpoints, Sender<()>) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_owned();
        let (gate, waits) = mpsc::channel::<()>();
        let checkpoints = Checkpoints {
            dir,
            every_frames,
            series: Box::new(move |events| {
                let mut pruned = checkpoint_pruned(events.clone());
                StateSeries::open(
                    &path,
                    CHECKPOINT_KIND,
                    RUN,
                    budget_bytes,
                    move |name, bytes| {
                        waits.recv().unwrap();
                        pruned(name, bytes);
                    },
                )
                .unwrap()
            }),
        };
        (checkpoints, gate)
    }

    /// The directory the checkpoints are written to.
    fn path(&self) -> std::path::PathBuf {
        self.dir.path().to_owned()
    }
}

impl Rig {
    fn new(served: Served) -> Rig {
        Rig::started(served, &header(), None)
    }

    /// [`Rig::checkpointed`] taking no checkpoint: the first is due past
    /// every index.
    fn started(served: Served, started: &Started, capture: Option<Capture>) -> Rig {
        Rig::checkpointed(served, started, capture, Checkpoints::never()).0
    }

    /// A `Live` whose record starts with `started`, over a pipeline under
    /// its tag told its epoch, taking checkpoints as `checkpoints` says;
    /// each item handed is also written to `capture`, where one is given,
    /// in the order handed. Also the pipeline's [`checkpoint_room`].
    fn checkpointed(
        served: Served,
        started: &Started,
        capture: Option<Capture>,
        checkpoints: Checkpoints,
    ) -> (Rig, u64) {
        let Served {
            asks,
            inbox,
            spoken,
            cuts,
            voices,
            workers,
        } = served;
        let record = Shared::default();
        let broken = Arc::new(AtomicBool::new(false));
        let writer = Breakable {
            out: record.clone(),
            broken: Arc::clone(&broken),
        };
        let mut config = turn_script::config(turn_script::Mode::Wake);
        config.ledger.tag = started.turn_tag.clone();
        let pipeline = Pipeline::new(config, turn_script::spec(), turn_script::models()).unwrap();
        let room = checkpoint_room(&pipeline);
        let (troubles_tx, troubles) = mpsc::channel();
        let Checkpoints {
            dir,
            every_frames,
            series,
        } = checkpoints;
        let (events, checkpoint_events) = mpsc::channel();
        let checkpointer = Checkpointer::start(series(&events), events, room as usize);
        let live = Live::start(
            pipeline,
            started.epoch_id,
            Lines::new("test", writer),
            started,
            inbox,
            asks,
            troubles_tx,
            clock(),
            checkpointer,
            state_series::Name::first(CHECKPOINT_KIND, RUN, &started.record_id).unwrap(),
            every_frames,
        )
        .unwrap();
        let mut wave = VecDeque::new();
        turn_script::phrase_and_command(&mut wave);
        let rig = Rig {
            live,
            record,
            broken,
            voices,
            spoken,
            cuts,
            troubles,
            workers,
            wave,
            next: 0,
            capture,
            checkpoint_events,
            _state_dir: dir,
        };
        (rig, room)
    }

    /// One block of the wave, silence past its end.
    fn block(&mut self) -> Result<(), String> {
        let samples: Vec<i16> = (0..BLOCK)
            .flat_map(|_| self.wave.pop_front().unwrap_or([0; 3]))
            .collect();
        if let Some(capture) = &mut self.capture {
            capture.given(&samples);
        }
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let block = InputBlock::new(turn_script::spec(), self.next, &bytes).unwrap();
        self.next += BLOCK as u64;
        self.live.handed(Handed::Block(block))
    }

    /// An overrun of `frames` frames at the index the stream stands at.
    fn gap(&mut self, frames: u64) -> Result<(), String> {
        if let Some(capture) = &mut self.capture {
            capture.gap(wire_frames::wide::LossCause::Overrun, Some(frames));
        }
        let gap = Gap {
            at_frame: self.next,
            frames: Some(frames),
            cause: LossCause::Overrun,
        };
        self.next += frames;
        self.live.handed(Handed::Gap(gap))
    }

    /// One block of the wave that the relay dropped with the queue full.
    fn dropped(&mut self) -> Result<(), String> {
        self.wave.drain(..BLOCK.min(self.wave.len()));
        if let Some(capture) = &mut self.capture {
            capture.dropped_block(FrontEndDropCause::QueueFull);
        }
        let span = Span::new(self.next, self.next + BLOCK as u64).unwrap();
        self.next += BLOCK as u64;
        self.live
            .handed(Handed::Dropped(span, DropCause::QueueFull))
    }

    fn lines(&self) -> Vec<Value> {
        self.record.lines()
    }

    /// Blocks until the record holds a line of `event`, waiting a little
    /// between blocks for the workers; panics past the wave and ten seconds
    /// of silence.
    fn until(&mut self, event: &str) -> Value {
        for _ in 0..(turn_script::BUDGET / BLOCK) {
            if let Some(line) = of(&self.lines(), event).first() {
                return (*line).clone();
            }
            self.block().unwrap();
            if self.wave.is_empty() {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        panic!("no {event} line in {:?}", self.lines());
    }

    /// Blocks until both of the route's holds and the attachment's
    /// `restarted` publish are answered in the record, so no answer of the
    /// bus's is handed after this.
    fn attachment_answered(&mut self) {
        self.answered(2);
        for _ in 0..(turn_script::BUDGET / BLOCK) {
            let lines = self.lines();
            if !of(&lines, "brenn_restarted_published").is_empty()
                || !of(&lines, "brenn_restarted_publish_failed").is_empty()
            {
                return;
            }
            self.block().unwrap();
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the restarted publish was not answered: {:?}", self.lines());
    }

    /// Blocks until the record holds `count` answers or events about the
    /// route's holds.
    fn answered(&mut self, count: usize) {
        for _ in 0..(turn_script::BUDGET / BLOCK) {
            let lines = self.lines();
            let answered = of(&lines, "brenn_subscribed").len()
                + of(&lines, "brenn_channel_unavailable").len();
            if answered >= count {
                return;
            }
            self.block().unwrap();
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the holds were not answered: {:?}", self.lines());
    }

    fn input(&self, input: Input) {
        self.voices.send(input).unwrap();
    }

    /// Every trouble sent so far but the bus's attachment, which the
    /// bus's reader hands at a time of its own.
    fn troubles(&self) -> Vec<Trouble> {
        self.troubles
            .try_iter()
            .filter(|t| *t != Trouble::BusAttached)
            .collect()
    }
}

fn detached(detail: &str) -> Input {
    Input::BusEvent(Event::Detached {
        detail: detail.to_owned(),
    })
}

/// The `turn_input` line of the bus event `Detached` with `detail`.
fn detached_line(lines: &[Value], detail: &str) -> Value {
    of(lines, "turn_input")
        .into_iter()
        .find(|l| l.to_string().contains(&format!("\"{detail}\"")))
        .unwrap_or_else(|| panic!("no input {detail} in {lines:?}"))
        .clone()
}

fn position(lines: &[Value], line: &Value) -> usize {
    lines.iter().position(|l| l == line).unwrap()
}

fn quiet_services() -> (Server, Served) {
    let server = Server::start(Script::default());
    let (asked, _) = mpsc::channel();
    let synth = ScriptedSynth {
        asked,
        release: None,
        answer: Answer::Fails,
    };
    let served = served(
        &server,
        Delayed {
            delays: VecDeque::new(),
            n: 0,
        },
        synth,
        Notices::default(),
    );
    (server, served)
}

#[test]
fn inputs_waiting_are_handed_before_the_next_block_in_order_stamped_where_the_stream_stood() {
    let (_server, served) = quiet_services();
    let mut rig = Rig::new(served);
    rig.input(detached("before"));
    rig.block().unwrap();
    rig.input(detached("first"));
    rig.input(detached("second"));
    rig.block().unwrap();

    let lines = rig.lines();
    assert_eq!(lines[0]["event"], "turn_record_started");
    let before = detached_line(&lines, "before");
    let first = detached_line(&lines, "first");
    let second = detached_line(&lines, "second");
    assert_eq!(before["at_frame"], Value::Null, "{before}");
    assert_eq!(first["at_frame"], BLOCK as u64, "{first}");
    assert_eq!(second["at_frame"], BLOCK as u64, "{second}");
    assert!(position(&lines, &before) < position(&lines, &first));
    assert!(position(&lines, &first) < position(&lines, &second));
    assert!(first["now_ns"].as_u64() < second["now_ns"].as_u64());
}

#[test]
fn a_whole_turn_asks_each_worker_and_writes_each_request_before_its_answer() {
    let server = Server::start(Script::default());
    let (transcribe_asked, transcriber_saw) = mpsc::channel();
    let (release_transcriber, transcriber_waits) = mpsc::channel();
    let (say_asked, synthesiser_saw) = mpsc::channel();
    let (release_synthesiser, synthesiser_waits) = mpsc::channel();
    let served = served(
        &server,
        GatedTranscriber {
            asked: transcribe_asked,
            release: transcriber_waits,
        },
        ScriptedSynth {
            asked: say_asked,
            release: Some(synthesiser_waits),
            answer: Answer::Speech {
                rate_hz: 16_000,
                channels: 1,
            },
        },
        Notices::default(),
    );
    let mut rig = Rig::new(served);

    // The bus's first event, handed at a block, subscribes the replies and
    // the announcements channels and publishes the `restarted` report on the
    // utterances channel through the calls, which the server reads in any
    // order.
    rig.until("subscribe_asked");
    let reads = server.wait_reads(3, WAIT);
    let mut channels: Vec<&str> = Vec::new();
    let mut restarted = 0;
    for read in &reads {
        match read {
            Read::Subscribe { channel, .. } => channels.push(channel.as_str()),
            Read::Publish { channel, text, .. }
                if channel == turn_script::UTTERANCES && text.contains("\"restarted\"") =>
            {
                restarted += 1;
            }
            other => panic!("neither a subscribe nor the restarted report: {other:?}"),
        }
    }
    channels.sort_unstable();
    assert_eq!(
        channels,
        [turn_script::ANNOUNCEMENTS, turn_script::REPLIES],
        "{reads:?}"
    );
    assert_eq!(restarted, 1, "{reads:?}");

    // The request is in the record while the transcriber holds it, and the
    // wake word's phrase goes with it.
    let asked = rig.until("transcribe_asked");
    let (frames, rate_hz, phrase) = transcriber_saw.recv_timeout(WAIT).unwrap();
    let span = asked["end_frame"].as_u64().unwrap() - asked["start_frame"].as_u64().unwrap();
    assert_eq!(frames as u64, span, "{asked}");
    assert_eq!(rate_hz, 16_000);
    assert_eq!(asked["gain"], 1.0);
    assert_eq!(asked["hint_word"], turn_script::JARVIS.name, "{asked}");
    assert_eq!(phrase.as_deref(), Some(turn_script::PHRASE));
    for _ in 0..10 {
        rig.block().unwrap();
    }
    let answered = |lines: &[Value]| {
        of(lines, "turn_input")
            .iter()
            .any(|l| l["input"]["kind"] == "transcript" || l.to_string().contains("heard"))
    };
    assert!(!answered(&rig.lines()), "{:?}", rig.lines());
    release_transcriber.send(()).unwrap();

    // The transcript dispatches the turn; its publish reaches the server and
    // its outcome comes back through the inbox.
    let started = rig.until("turn_started");
    assert!(answered(&rig.lines()));
    let turn = started["turn"].as_str().unwrap().to_owned();
    rig.until("publish_asked");
    rig.until("brenn_utterance_sent");
    let reads = server.reads();
    assert!(
        reads.iter().any(
            |r| matches!(r, Read::Publish { channel, .. } if channel == turn_script::UTTERANCES)
        ),
        "{reads:?}"
    );

    // A reply handed into the inbox is said; the say is in the record while
    // the synthesiser holds it. Its first message asks a gain of its own.
    rig.input(Input::BusEvent(turn_script::reply(format!(
        "<reply to=\"{turn}\"/><continued/><volume db=\"-12\"/>It is noon."
    ))));
    let say = rig.until("turn_say");
    assert_eq!(say["turn"], turn.as_str());
    assert_eq!(synthesiser_saw.recv_timeout(WAIT).unwrap(), "It is noon.");
    assert!(rig.spoken.try_recv().is_err());
    release_synthesiser.send(()).unwrap();
    match rig.spoken.recv_timeout(WAIT).unwrap() {
        Spoken::Ready {
            owner: said_for,
            said,
            text,
            interruptible,
            clip,
            made,
            frames,
            took,
        } => {
            assert_eq!(token(&said_for), turn);
            assert_eq!(said, 1);
            assert_eq!(text, "It is noon.");
            assert!(interruptible);
            assert_eq!(clip.frames(), 320);
            assert_eq!(clip.gain(), Gain::from_db(-12.0).unwrap());
            assert_eq!(took, SYNTHESIS_TAKES);
            assert_eq!(
                made,
                Shape {
                    rate_hz: 16_000,
                    channels: 1
                }
            );
            assert_eq!(frames, 320);
        }
        other => panic!("{other:?}"),
    }

    // The reply's next message asks none and is made at the standing volume.
    rig.input(Input::BusEvent(turn_script::reply(format!(
        "<reply to=\"{turn}\"/>That is all."
    ))));
    while of(&rig.lines(), "turn_say").len() < 2 {
        rig.block().unwrap();
    }
    let gains: Vec<f64> = of(&rig.lines(), "turn_gain")
        .iter()
        .map(|l| l["applied_db"].as_f64().unwrap())
        .collect();
    assert_eq!(gains, [-12.0, f64::from(turn_script::VOLUME.held_db)]);
    assert_eq!(synthesiser_saw.recv_timeout(WAIT).unwrap(), "That is all.");

    // The wake phrase said over the reply cuts it while the synthesiser still
    // holds its second message: the cut reaches the reply player at once, and
    // its marker comes down the spoken channel behind that message's clip.
    turn_script::phrase_and_command(&mut rig.wave);
    let asked = rig.until("cut_asked");
    assert_eq!(asked["turn"], turn.as_str());
    assert_eq!(token(&rig.cuts.recv_timeout(WAIT).unwrap()), turn);
    assert!(rig.spoken.try_recv().is_err());
    release_synthesiser.send(()).unwrap();
    match rig.spoken.recv_timeout(WAIT).unwrap() {
        Spoken::Ready { text, clip, .. } => {
            assert_eq!(text, "That is all.");
            assert_eq!(clip.gain(), reply_gain());
        }
        other => panic!("{other:?}"),
    }
    match rig.spoken.recv_timeout(WAIT).unwrap() {
        Spoken::CutPassed { owner: cut } => assert_eq!(token(&cut), turn),
        other => panic!("{other:?}"),
    }
    rig.workers.stop();
}

#[test]
fn a_transcript_answered_at_once_is_held_until_the_settling_and_decided_at_the_block_after() {
    let server = Server::start(Script::default());
    let (transcribe_asked, transcriber_saw) = mpsc::channel();
    // Never released while the test runs: the transcriber's own answer
    // comes only once the test has ended.
    let (_release_transcriber, transcriber_waits) = mpsc::channel();
    let (say_asked, _synthesiser_saw) = mpsc::channel();
    let served = served(
        &server,
        GatedTranscriber {
            asked: transcribe_asked,
            release: transcriber_waits,
        },
        ScriptedSynth {
            asked: say_asked,
            release: None,
            answer: Answer::Speech {
                rate_hz: 16_000,
                channels: 1,
            },
        },
        Notices::default(),
    );
    let mut rig = Rig::new(served);
    let asked = rig.until("transcribe_asked");
    transcriber_saw.recv_timeout(WAIT).unwrap();
    // The answer goes into the inbox here, not from the transcriber's
    // thread, so it is there when the next block is handed, before the cut.
    let frame = |key: &str| asked[key].as_u64().unwrap();
    rig.input(Input::Transcript {
        utterance: Address {
            stream: StreamKey(u32::try_from(frame("stream_key")).unwrap()),
            epoch: EPOCH,
            span: Span::new(frame("start_frame"), frame("end_frame")).unwrap(),
        },
        heard: Ok(spoken("what time is it")),
    });

    // In hand before the settling, and no turn until it.
    rig.block().unwrap();
    let lines = rig.lines();
    assert_eq!(of(&lines, "transcript_in_hand").len(), 1, "{lines:?}");
    assert!(of(&lines, "utterance_settled").is_empty(), "{lines:?}");
    rig.until("utterance_settled");
    let lines = rig.lines();
    assert!(of(&lines, "turn_started").is_empty(), "{lines:?}");
    // The reading handed before the next capture call decides.
    rig.block().unwrap();
    let lines = rig.lines();
    assert_eq!(of(&lines, "transcript_ready").len(), 1, "{lines:?}");
    assert_eq!(of(&lines, "turn_started").len(), 1, "{lines:?}");
}

/// A transcript of an utterance nobody asked about, which the pipeline
/// refuses and which leaves it as it was.
fn unasked() -> Input {
    Input::Transcript {
        utterance: utterance(0),
        heard: Ok(spoken("nothing")),
    }
}

#[test]
fn a_refused_input_ends_the_consumer_with_the_reason() {
    let (_server, served) = quiet_services();
    let mut rig = Rig::new(served);
    rig.block().unwrap();
    rig.input(unasked());
    let error = rig.block().unwrap_err();
    assert!(error.contains("refused"), "{error}");
    assert_eq!(rig.troubles(), [], "the relay's runner reports the end");
}

#[test]
fn a_record_that_cannot_be_written_ends_the_consumer() {
    let (_server, served) = quiet_services();
    let mut rig = Rig::new(served);
    rig.block().unwrap();
    rig.attachment_answered();
    rig.broken.store(true, Ordering::Release);
    rig.input(detached("unwritten"));
    let error = rig.block().unwrap_err();
    assert_eq!(error, "a write to the turn record failed: the disk is full");
    assert_eq!(
        rig.troubles(),
        [Trouble::BusDetached {
            detail: "unwritten".to_owned()
        }]
    );
}

#[test]
fn finish_hands_what_is_left_in_the_inbox_into_the_record() {
    let (_server, served) = quiet_services();
    let mut rig = Rig::new(served);
    rig.block().unwrap();
    rig.input(detached("last"));
    rig.live.finish().unwrap();
    let last = detached_line(&rig.lines(), "last");
    assert_eq!(last["at_frame"], BLOCK as u64, "{last}");
    assert_eq!(
        rig.troubles(),
        [Trouble::BusDetached {
            detail: "last".to_owned()
        }]
    );
}

#[test]
fn finish_returns_a_refusal_left_in_the_inbox_and_a_record_that_failed() {
    let (_server, served) = quiet_services();
    let mut rig = Rig::new(served);
    rig.block().unwrap();
    rig.input(unasked());
    let error = rig.live.finish().unwrap_err();
    assert!(error.contains("refused"), "{error}");
    assert_eq!(rig.troubles(), [], "the relay's runner reports the end");

    let (_server, served) = quiet_services();
    let mut rig = Rig::new(served);
    rig.block().unwrap();
    rig.broken.store(true, Ordering::Release);
    rig.input(detached("unwritten"));
    assert_eq!(
        rig.live.finish().unwrap_err(),
        "a write to the turn record failed: the disk is full"
    );
}

/// The inputs on `inbox` that are not the bus's own, until `count` are
/// read.
fn answers(inbox: &Receiver<Input>, count: usize) -> Vec<Input> {
    let mut got = Vec::new();
    while got.len() < count {
        match inbox.recv_timeout(WAIT).unwrap() {
            Input::BusEvent(_) => {}
            input => got.push(input),
        }
    }
    got
}

fn utterance(start: u64) -> Address {
    Address {
        stream: CAPTURED,
        epoch: EPOCH,
        span: Span::new(start, start + 1_600).unwrap(),
    }
}

#[test]
fn transcripts_come_back_in_the_order_asked_when_the_first_is_the_slower() {
    let server = Server::start(Script::default());
    let (asked, _) = mpsc::channel();
    let served = served(
        &server,
        Delayed {
            delays: VecDeque::from([Duration::from_millis(300), Duration::ZERO]),
            n: 0,
        },
        ScriptedSynth {
            asked,
            release: None,
            answer: Answer::Fails,
        },
        Notices::default(),
    );
    served
        .asks
        .transcribe(utterance(0), vec![1; 1_600], 16_000, None)
        .unwrap();
    served
        .asks
        .transcribe(utterance(3_200), vec![1; 1_600], 16_000, None)
        .unwrap();
    let got = answers(&served.inbox, 2);
    let heard: Vec<_> = got
        .iter()
        .map(|i| match i {
            Input::Transcript { utterance, heard } => {
                (utterance.span.start(), heard.as_ref().unwrap().text.clone())
            }
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(heard, [(0, "0".to_owned()), (3_200, "1".to_owned())]);
}

#[test]
fn a_request_forgone_while_it_waits_is_never_sent_and_one_forgone_in_flight_is_answered() {
    let server = Server::start(Script::default());
    let (said, _) = mpsc::channel();
    let (asked, saw) = mpsc::channel();
    let (release, waits) = mpsc::channel();
    let served = served(
        &server,
        GatedTranscriber {
            asked,
            release: waits,
        },
        ScriptedSynth {
            asked: said,
            release: None,
            answer: Answer::Fails,
        },
        Notices::default(),
    );
    // Told apart by their lengths.
    let (first, waiting, next) = (utterance(0), utterance(3_200), utterance(6_400));
    served
        .asks
        .transcribe(first, vec![1; 1_600], 16_000, None)
        .unwrap();
    assert_eq!(saw.recv_timeout(WAIT).unwrap(), (1_600, 16_000, None));
    let phrase = Phrase::new("hey jarvis").unwrap();
    served
        .asks
        .transcribe(waiting, vec![1; 800], 16_000, None)
        .unwrap();
    served
        .asks
        .transcribe(next, vec![1; 400], 16_000, Some(phrase))
        .unwrap();
    // The one waiting and the one in flight are both forgone.
    served.asks.forgo(waiting).unwrap();
    served.asks.forgo(first).unwrap();
    release.send(()).unwrap();
    assert_eq!(
        saw.recv_timeout(WAIT).unwrap(),
        (400, 16_000, Some("hey jarvis".to_owned()))
    );
    release.send(()).unwrap();
    let got: Vec<Address> = answers(&served.inbox, 2)
        .iter()
        .map(|i| match i {
            Input::Transcript { utterance, .. } => *utterance,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(got, [first, next]);
    assert!(
        saw.try_iter().next().is_none(),
        "the one waiting is never sent"
    );
    assert!(
        served
            .inbox
            .try_iter()
            .all(|i| matches!(i, Input::BusEvent(_))),
        "and puts nothing in the inbox"
    );
}

/// The workers with a synthesiser answering `answer`, the texts it was
/// asked arriving on the receiver.
fn synthesising(answer: Answer, notices: Notices) -> (Server, Served, Receiver<String>) {
    let server = Server::start(Script::default());
    let (asked, saw) = mpsc::channel();
    let served = served(
        &server,
        Delayed {
            delays: VecDeque::new(),
            n: 0,
        },
        ScriptedSynth {
            asked,
            release: None,
            answer,
        },
        notices,
    );
    (server, served, saw)
}

fn turn() -> Owner {
    Owner::Turn(TurnRef::new("t-1").unwrap())
}

/// The token of `owner`, a turn.
fn token(owner: &Owner) -> &str {
    match owner {
        Owner::Turn(turn) => turn.as_str(),
        Owner::Announcement(_) => panic!("an announcement, not a turn: {owner:?}"),
    }
}

#[test]
fn a_notice_with_a_text_is_synthesised_and_one_without_is_lost_with_nothing_asked() {
    let speech = Answer::Speech {
        rate_hz: 16_000,
        channels: 2,
    };
    let notices = Notices {
        unsent: Some("I could not send that.".to_owned()),
        unanswered: None,
        unfinished: None,
        untranscribed: None,
    };
    let (_server, served, saw) = synthesising(speech, notices);
    served
        .asks
        .say(
            turn(),
            1,
            What::Notice(Notice::Unanswered),
            true,
            reply_gain(),
        )
        .unwrap();
    served
        .asks
        .say(turn(), 2, What::Notice(Notice::Unsent), false, reply_gain())
        .unwrap();
    assert!(matches!(
        &answers(&served.inbox, 1)[..],
        [Input::Voice { owner: t, voice: Voice::Lost }] if *t == turn()
    ));
    match served.spoken.recv_timeout(WAIT).unwrap() {
        Spoken::Ready {
            text,
            interruptible,
            ..
        } => {
            assert_eq!(text, "I could not send that.");
            assert!(!interruptible);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        saw.try_iter().collect::<Vec<_>>(),
        ["I could not send that."]
    );
}

/// A WAV file of one channel of 16-bit PCM at 16 kHz holding `samples`.
fn one_channel_wav(samples: &[i16]) -> Vec<u8> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 16_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut bytes = io::Cursor::new(Vec::new());
    let mut w = hound::WavWriter::new(&mut bytes, spec).unwrap();
    for &s in samples {
        w.write_sample(s).unwrap();
    }
    w.finalize().unwrap();
    bytes.into_inner()
}

#[test]
fn a_failed_wake_s_text_notice_is_synthesised() {
    let speech = Answer::Speech {
        rate_hz: 16_000,
        channels: 2,
    };
    let notices = Notices {
        untranscribed: Some(Untranscribed::Text("I could not hear that.".to_owned())),
        ..Notices::default()
    };
    let (_server, served, saw) = synthesising(speech, notices);
    served
        .asks
        .say(
            turn(),
            1,
            What::Notice(Notice::Untranscribed),
            true,
            reply_gain(),
        )
        .unwrap();
    match served.spoken.recv_timeout(WAIT).unwrap() {
        Spoken::Ready { text, .. } => assert_eq!(text, "I could not hear that."),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        saw.try_iter().collect::<Vec<_>>(),
        ["I could not hear that."]
    );
}

#[test]
fn a_failed_wake_s_clip_is_sent_at_the_gain_asked_and_the_service_is_asked_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("could-not-hear.wav");
    std::fs::write(&path, one_channel_wav(&[1_000, -1_000, 2_000])).unwrap();
    let path = path.to_str().unwrap().to_owned();
    let notices = Notices {
        untranscribed: Some(Untranscribed::Clip(path.clone())),
        ..Notices::default()
    };
    let speech = Answer::Speech {
        rate_hz: 16_000,
        channels: 2,
    };
    let (_server, served, saw) = synthesising(speech, notices);
    served
        .asks
        .say(
            turn(),
            2,
            What::Notice(Notice::Untranscribed),
            true,
            reply_gain(),
        )
        .unwrap();
    match served.spoken.recv_timeout(WAIT).unwrap() {
        Spoken::Clip {
            owner: t,
            said,
            path: named,
            file_channels,
            interruptible,
            clip,
        } => {
            assert_eq!(t, turn());
            assert_eq!(said, 2);
            assert_eq!(named, path);
            assert_eq!(file_channels, 1);
            assert!(interruptible);
            assert_eq!(clip.frames(), 3);
            assert_eq!(clip.gain().db(), reply_gain().db());
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(saw.try_iter().count(), 0);
}

#[test]
fn a_cut_turns_requests_still_queued_are_lost_with_nothing_asked_and_the_next_turns_follow() {
    let server = Server::start(Script::default());
    let (asked, saw) = mpsc::channel();
    let (release, waits) = mpsc::channel();
    let served = served(
        &server,
        Delayed {
            delays: VecDeque::new(),
            n: 0,
        },
        ScriptedSynth {
            asked,
            release: Some(waits),
            answer: Answer::Speech {
                rate_hz: 16_000,
                channels: 2,
            },
        },
        Notices::default(),
    );
    let other = Owner::Turn(TurnRef::new("t-2").unwrap());
    let say = |turn: Owner, said: u32, text: &str| {
        served
            .asks
            .say(turn, said, What::Text(text.to_owned()), true, reply_gain())
            .unwrap();
    };
    say(turn(), 1, "One.");
    // The first is being synthesised; a second waits behind it when the
    // turn is cut, and another turn's first behind the marker.
    assert_eq!(saw.recv_timeout(WAIT).unwrap(), "One.");
    say(turn(), 2, "Two.");
    served.asks.cut(turn()).unwrap();
    say(other.clone(), 1, "Other.");
    release.send(()).unwrap();
    release.send(()).unwrap();
    let mut got = Vec::new();
    for _ in 0..3 {
        got.push(match served.spoken.recv_timeout(WAIT).unwrap() {
            Spoken::Ready { owner, text, .. } => format!("{} {text}", token(&owner)),
            Spoken::CutPassed { owner } => format!("{} passed", token(&owner)),
            other => panic!("{other:?}"),
        });
    }
    assert_eq!(got, ["t-1 One.", "t-1 passed", "t-2 Other."]);
    assert!(matches!(
        &answers(&served.inbox, 1)[..],
        [Input::Voice { owner: t, voice: Voice::Lost }] if *t == turn()
    ));
    assert_eq!(saw.try_iter().collect::<Vec<_>>(), ["Other."]);
}

#[test]
fn a_notice_with_no_text_between_two_texts_leaves_the_second_told_started_as_the_third_asked() {
    let speech = Answer::Speech {
        rate_hz: 16_000,
        channels: 2,
    };
    let (_server, served, _saw) = synthesising(speech, Notices::default());
    let Served {
        asks,
        inbox,
        spoken,
        cuts,
        voices,
        workers,
    } = served;
    asks.say(turn(), 1, What::Text("One.".to_owned()), true, reply_gain())
        .unwrap();
    asks.say(turn(), 2, What::Notice(Notice::Unsent), true, reply_gain())
        .unwrap();
    asks.say(
        turn(),
        3,
        What::Text("Three.".to_owned()),
        true,
        reply_gain(),
    )
    .unwrap();
    let device = Device::from(&Opened {
        card: None,
        device: "scripted-out".to_owned(),
        granted: StreamGranted {
            rate_hz: STREAM.rate_hz,
            channels: u32::from(STREAM.channels),
            format: SampleFormat::S16Le,
            period_frames: 320,
            buffer_frames: 1_280,
        },
    });
    let speech_args = SpeechArgs {
        url: "http://127.0.0.1:8000".to_owned(),
        model: "kokoro".to_owned(),
        voice: "af_heart".to_owned(),
        notices: Notices::default(),
    };
    let mut replies = Replies::new(
        FakeOut::default(),
        device,
        &speech_args,
        spoken,
        cuts,
        voices,
        mpsc::channel().0,
        || ClockPair {
            mono_us: 0,
            wall_us: 0,
        },
    );
    let mut lines = Lines::new("test", Vec::new());
    let mut started = Vec::new();
    let mut lost = 0;
    let deadline = std::time::Instant::now() + WAIT;
    while started.len() < 2 && std::time::Instant::now() < deadline {
        replies.step(0, &mut lines).unwrap();
        while let Ok(input) = inbox.try_recv() {
            match input {
                Input::Voice {
                    voice: Voice::Started { said, length },
                    ..
                } => started.push((said, length)),
                Input::Voice {
                    voice: Voice::Lost, ..
                } => lost += 1,
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    // 320 frames at 16 kHz each; the notice was lost and never reached the
    // reply player.
    assert_eq!(
        started,
        [
            (1, Duration::from_millis(20)),
            (3, Duration::from_millis(20))
        ]
    );
    assert_eq!(lost, 1);
    drop(asks);
    workers.stop();
}

#[test]
fn a_text_that_trims_to_nothing_is_lost_with_nothing_asked() {
    let speech = Answer::Speech {
        rate_hz: 16_000,
        channels: 2,
    };
    let (_server, served, saw) = synthesising(speech, Notices::default());
    served
        .asks
        .say(turn(), 1, What::Text(" \n ".to_owned()), true, reply_gain())
        .unwrap();
    assert!(matches!(
        &answers(&served.inbox, 1)[..],
        [Input::Voice {
            voice: Voice::Lost,
            ..
        }]
    ));
    assert!(saw.try_recv().is_err());
}

#[test]
fn a_failed_synthesis_and_speech_not_for_the_stream_are_failures_with_their_turn_and_text() {
    let (_server, served, _saw) = synthesising(Answer::Fails, Notices::default());
    served
        .asks
        .say(
            turn(),
            1,
            What::Text("Hello.".to_owned()),
            true,
            reply_gain(),
        )
        .unwrap();
    match served.spoken.recv_timeout(WAIT).unwrap() {
        Spoken::Failed {
            owner: t,
            text,
            why,
            took,
        } => {
            assert_eq!(t, turn());
            assert_eq!(text, "Hello.");
            assert_eq!(took, SYNTHESIS_TAKES);
            assert!(
                matches!(
                    why,
                    Unsynthesised::Source(Failure {
                        kind: FailureKind::Refused,
                        ..
                    })
                ),
                "{why:?}"
            );
        }
        other => panic!("{other:?}"),
    }

    let other_rate = Answer::Speech {
        rate_hz: 24_000,
        channels: 1,
    };
    let (_server, served, _saw) = synthesising(other_rate, Notices::default());
    served
        .asks
        .say(
            turn(),
            1,
            What::Text("Hello.".to_owned()),
            true,
            reply_gain(),
        )
        .unwrap();
    match served.spoken.recv_timeout(WAIT).unwrap() {
        Spoken::Failed { why, took, .. } => {
            assert_eq!(
                why,
                Unsynthesised::Shape(ClipError::Rate {
                    clip_hz: 24_000,
                    stream_hz: 16_000
                })
            );
            assert_eq!(took, SYNTHESIS_TAKES);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_bus_s_end_reaches_the_inbox_and_raises_the_flag() {
    let (server, served) = quiet_services();
    server.wait_attachments(1, WAIT);
    assert!(!served.workers.bus_ended());
    server.reject_from_now(401);
    server.drop_connections();
    loop {
        match served.inbox.recv_timeout(WAIT).unwrap() {
            Input::BusEnded(_) => break,
            _ => continue,
        }
    }
    // The end is sent before the flag is raised, so that whoever sees the
    // flag finds the end in the inbox.
    let deadline = std::time::Instant::now() + WAIT;
    while !served.workers.bus_ended() {
        assert!(std::time::Instant::now() < deadline, "the flag is raised");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// A text row on the announcements channel at `seq`.
fn announcement_row(seq: u64, text: &str) -> loopback_bus::Delivery {
    loopback_bus::Delivery {
        channel: turn_script::ANNOUNCEMENTS.to_owned(),
        body: bus::Body::Text(text.to_owned()),
        label: format!("announcement {seq}: {text}"),
        seq,
        dropped: 0,
    }
}

/// The `seq` of each `brenn_delivery_refused` line of `lines` on the
/// announcements channel, with its reason.
fn announcements_refused(lines: &[Value]) -> Vec<(u64, String)> {
    of(lines, "brenn_delivery_refused")
        .into_iter()
        .filter(|l| l["channel"] == turn_script::ANNOUNCEMENTS)
        .map(|l| {
            (
                l["seq"].as_u64().unwrap(),
                l["reason"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

#[test]
fn announcements_replayed_at_the_start_are_refused_and_one_published_while_detached_is_taken() {
    let open = |replay_count| bus::Subscribed::Open {
        replay_count,
        gap: None,
    };
    // The two holds are asked for on threads of their own and read in either
    // order, so each attachment answers both with one count.
    let server = Server::start(Script {
        subscribes: vec![open(2), open(2), open(1), open(1)],
        ..Script::default()
    });
    let (asked, _) = mpsc::channel();
    let served = served(
        &server,
        Delayed {
            delays: VecDeque::new(),
            n: 0,
        },
        ScriptedSynth {
            asked,
            release: None,
            answer: Answer::Fails,
        },
        Notices::default(),
    );
    let mut rig = Rig::new(served);
    rig.wave.clear();
    rig.attachment_answered();
    let subscribed = of(&rig.lines(), "brenn_subscribed")
        .into_iter()
        .find(|l| l["channel"] == turn_script::ANNOUNCEMENTS)
        .expect("the announcements hold is open")
        .clone();
    assert_eq!(subscribed["replay_count"], 2, "{subscribed}");

    for (seq, text) in [
        (1, "Old news."),
        (2, "Older news."),
        (3, "Dinner is ready."),
    ] {
        server.deliver(&announcement_row(seq, text));
    }
    rig.until("announcement_taken");
    let lines = rig.lines();
    assert_eq!(
        announcements_refused(&lines),
        [(1, "replayed".to_owned()), (2, "replayed".to_owned())]
    );
    let read = of(&lines, "brenn_announcement");
    assert_eq!(read.len(), 1, "{read:?}");
    assert_eq!(read[0]["seq"], 3, "{}", read[0]);
    assert_eq!(of(&lines, "announcement_taken").len(), 1);

    // The connection drops; the client attaches again and resubscribes on
    // its own, each hold answered with a count of 1: the announcement
    // published while the pod was detached, within its lifetime, is taken.
    server.drop_connections();
    rig.answered(4);
    server.deliver(&announcement_row(1, "Missed while detached."));
    for _ in 0..(turn_script::BUDGET / BLOCK) {
        if of(&rig.lines(), "announcement_taken").len() == 2 {
            break;
        }
        rig.block().unwrap();
        std::thread::sleep(Duration::from_millis(5));
    }
    let lines = rig.lines();
    assert_eq!(announcements_refused(&lines).len(), 2);
    let read = of(&lines, "brenn_announcement");
    assert_eq!(read.len(), 2, "{read:?}");
    assert_eq!(read[1]["speech"], "Missed while detached.", "{}", read[1]);
    assert_eq!(of(&lines, "announcement_taken").len(), 2);
    assert!(of(&lines, "brenn_missed").is_empty());
}

/// A transcriber that hears `what time is it` at once.
struct Hears;

impl Transcriber for Hears {
    fn transcribe(
        &mut self,
        _audio: Audio<'_>,
        _phrase: Option<Phrase<'_>>,
    ) -> Result<Transcript, Failure> {
        Ok(spoken("what time is it"))
    }
}

/// The header of a record of the recording [`recorded_series`] writes, of
/// `detail`.
fn recorded_header(detail: Detail) -> Started {
    turn_script::recorded_header(detail, "t", 0)
}

/// Where a run through [`live_turn`] puts a loss of the capture's.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Losses {
    None,
    /// An overrun after the reply is handed and before the play's start
    /// is, and a block dropped after the start and before the play's
    /// end.
    BetweenInputs,
}

/// What a run through [`live_turn`] left: its record and its recording.
struct LiveRun {
    record: Vec<Value>,
    files: Vec<(String, Vec<u8>)>,
}

/// The whole turn of `turn_script` through `Live` and the workers, with the
/// bus server on the loopback address, a transcriber that hears the command
/// and a synthesiser that speaks: wake, utterance, transcript, dispatch, the
/// publish's outcome, a reply whose message is `message`, a say, the play's
/// fates as a reply player sends them, the turn's end, and the bus's end
/// handed by `finish`. Every item handed is written to a recording beside
/// the record of `detail`.
fn live_turn(detail: Detail, losses: Losses, message: &str) -> LiveRun {
    let server = Server::start(Script::default());
    let (asked, _saw) = mpsc::channel();
    let served = served(
        &server,
        Hears,
        ScriptedSynth {
            asked,
            release: None,
            answer: Answer::Speech {
                rate_hz: 16_000,
                channels: 1,
            },
        },
        Notices::default(),
    );
    let capture = Capture::with_block(&recorded_series::ROLES, BLOCK as u64);
    let mut rig = Rig::started(served, &recorded_header(detail), Some(capture));

    rig.until("brenn_subscribed");
    let started = rig.until("turn_started");
    let turn = started["turn"].as_str().unwrap().to_owned();
    rig.until("brenn_utterance_sent");

    rig.input(Input::BusEvent(turn_script::reply(format!(
        "<reply to=\"{turn}\"/>{message}"
    ))));
    if losses == Losses::BetweenInputs {
        rig.gap(320).unwrap();
    }
    rig.until("turn_say");
    assert!(
        matches!(rig.spoken.recv_timeout(WAIT).unwrap(), Spoken::Ready { .. }),
        "the reply is synthesised"
    );
    let turn = Owner::Turn(TurnRef::new(&turn).unwrap());
    rig.input(Input::Voice {
        owner: turn.clone(),
        voice: turn_script::started(1),
    });
    if losses == Losses::BetweenInputs {
        rig.dropped().unwrap();
    }
    turn_script::sound(&mut rig.wave, 3_200);
    for _ in 0..3_200 / BLOCK {
        rig.block().unwrap();
    }
    rig.input(Input::Voice {
        owner: turn,
        voice: Voice::Played,
    });
    rig.until("turn_ended");

    // The bus over for good: its end reaches the inbox before the flag is
    // raised, and the finish hands it after the last block.
    server.reject_from_now(401);
    server.drop_connections();
    let deadline = std::time::Instant::now() + WAIT;
    while !rig.workers.bus_ended() {
        assert!(std::time::Instant::now() < deadline, "the bus ends");
        std::thread::sleep(Duration::from_millis(1));
    }
    rig.live.finish().unwrap();
    rig.workers.stop();
    LiveRun {
        record: rig.record.lines(),
        files: rig.capture.take().unwrap().end(),
    }
}

/// `run`'s recording replayed with its record through a fresh pipeline of
/// `turn_script`'s configuration under the record's tag, the replay's
/// record of `detail`: the replay ran to the recording's end, whole, and
/// its record is the run's line for line without `ts_ms`.
fn assert_replays(run: &LiveRun, detail: Detail) {
    let lines = Shared::default();
    let given = lines.clone();
    let record: Vec<io::Result<String>> = run.record.iter().map(|l| Ok(l.to_string())).collect();
    let end = replay(
        walk_of(&run.files),
        record.into_iter(),
        None,
        &mut Lines::new("test", Shared::default()),
        |recorded, header| {
            let mut config = turn_script::config(turn_script::Mode::Wake);
            config.ledger.tag = header.turn_tag.clone();
            let pipeline = Pipeline::new(config, recorded.spec, turn_script::models())
                .map_err(|e| e.to_string())?;
            Ok((pipeline, Lines::new("test", given), detail))
        },
    );
    match end {
        ReplayEnd::Ended(ended) => {
            assert_eq!(ended.end, EndKind::RecordingEnd, "{detail:?}: {ended:?}");
            assert!(ended.whole(), "{detail:?}: {ended:?}");
        }
        other => panic!("{detail:?}: {other:?}"),
    }
    let bare = |lines: &[Value]| lines.iter().map(without_ts).collect::<Vec<_>>();
    assert_eq!(bare(&lines.lines()), bare(&run.record), "{detail:?}");
}

/// The events of `record`, in order.
fn events(record: &[Value]) -> Vec<&str> {
    record.iter().filter_map(|l| l["event"].as_str()).collect()
}

/// The position in `record` of the first line that `is`.
fn first_where(record: &[Value], is: impl Fn(&Value) -> bool) -> usize {
    record
        .iter()
        .position(is)
        .unwrap_or_else(|| panic!("no such line in {record:?}"))
}

#[test]
fn a_whole_turn_through_live_replays_as_recorded_under_each_detail() {
    for detail in [Detail::Decisions, Detail::Everything] {
        let run = live_turn(detail, Losses::None, "It is noon.");
        let reached = events(&run.record);
        for want in [
            "transcribe_asked",
            "turn_started",
            "publish_asked",
            "brenn_utterance_sent",
            "brenn_reply",
            "turn_say",
            "turn_horizon",
            "turn_ended",
            "brenn_ended",
        ] {
            assert!(reached.contains(&want), "{detail:?} {want}: {reached:?}");
        }
        assert_eq!(
            run.record
                .iter()
                .filter(|l| l["input"]["kind"] == "voice")
                .count(),
            2,
            "{detail:?}"
        );
        let last = run.record.last().unwrap();
        assert!(
            run.record
                .iter()
                .rev()
                .find(|l| l["event"] == turn_lines::INPUT_EVENT)
                .is_some_and(|l| l["input"]["kind"] == "bus_ended"),
            "{detail:?}: {last}"
        );
        assert_replays(&run, detail);
    }
}

#[test]
fn a_whole_turn_through_live_with_a_loss_between_two_inputs_replays_as_recorded() {
    for detail in [Detail::Decisions, Detail::Everything] {
        let run = live_turn(detail, Losses::BetweenInputs, "It is noon.");
        let record = &run.record;
        let discontinuity = |cause: &'static str| {
            move |l: &Value| {
                l["event"] == front_end_lines::DISCONTINUITY_EVENT && l["cause"] == cause
            }
        };
        let reply = first_where(record, |l| {
            l["input"]["kind"] == "bus_event" && l.to_string().contains("It is noon.")
        });
        let overrun = first_where(record, discontinuity("overrun"));
        let voices: Vec<usize> = record
            .iter()
            .enumerate()
            .filter(|(_, l)| l["input"]["kind"] == "voice")
            .map(|(i, _)| i)
            .collect();
        let dropped = first_where(record, discontinuity("dropped_queue_full"));
        assert_eq!(voices.len(), 2, "{detail:?}: {record:?}");
        assert!(
            reply < overrun && overrun < voices[0] && voices[0] < dropped && dropped < voices[1],
            "{detail:?}: reply {reply}, overrun {overrun}, started {}, dropped {dropped}, \
             played {}",
            voices[0],
            voices[1]
        );
        assert_eq!(record[overrun]["frames"], 320, "{detail:?}");
        assert_eq!(record[dropped]["frames"], BLOCK as u64, "{detail:?}");
        assert!(events(record).contains(&"turn_ended"), "{detail:?}");
        assert_replays(&run, detail);
    }
}

#[test]
fn a_whole_turn_whose_reply_marks_the_volume_replays_its_gain_and_its_state() {
    for detail in [Detail::Decisions, Detail::Everything] {
        let run = live_turn(
            detail,
            Losses::None,
            r#"<volume hold="-9" db="-12"/>It is noon."#,
        );
        let set = of(&run.record, "turn_volume_set");
        assert_eq!(set.len(), 1, "{detail:?}");
        assert_eq!(set[0]["state"]["held_db"], -9.0, "{detail:?}: {}", set[0]);
        let gain = of(&run.record, "turn_gain");
        assert_eq!(gain.len(), 1, "{detail:?}");
        assert_eq!(gain[0]["auto"], "overridden", "{detail:?}: {}", gain[0]);
        assert_eq!(gain[0]["applied_db"], -12.0, "{detail:?}: {}", gain[0]);
        assert_eq!(gain[0]["held_db"], -9.0, "{detail:?}: {}", gain[0]);
        assert_replays(&run, detail);
    }
}

/// The interval every checkpoint test takes them at.
const EVERY: u64 = 4 * BLOCK as u64;

impl Rig {
    /// The record's `turn_checkpoint` lines.
    fn checkpoints(&self) -> Vec<Value> {
        of(&self.lines(), "turn_checkpoint")
            .into_iter()
            .cloned()
            .collect()
    }

    /// Blocks handed until the stream stands at `frame` or past it; after
    /// each block that took a checkpoint, its write waited for. Every
    /// checkpoint event, in the order received.
    fn blocks_to(&mut self, frame: u64) -> Vec<CheckpointEvent> {
        let mut events = Vec::new();
        while self.next < frame {
            let taken = self.checkpoints().len();
            self.block().unwrap();
            if self.checkpoints().len() > taken {
                loop {
                    let event = self.checkpoint_events.recv_timeout(WAIT).unwrap();
                    let written = !matches!(event, CheckpointEvent::Pruned { .. });
                    events.push(event);
                    if written {
                        break;
                    }
                }
            }
        }
        events.extend(self.checkpoint_events.try_iter());
        events
    }
}

/// The name of the `seq`th checkpoint of the rigs' run.
fn checkpoint_name(seq: u32) -> String {
    let mut name = state_series::Name::first(CHECKPOINT_KIND, RUN, &header().record_id).unwrap();
    for _ in 0..seq {
        name = name.next().unwrap();
    }
    name.to_string()
}

fn written(seq: u32, bytes: u64) -> CheckpointEvent {
    CheckpointEvent::Written {
        file: checkpoint_name(seq),
        bytes,
    }
}

/// The file `name` in `dir`, as bytes; `None` where it is absent.
fn file_in(dir: &std::path::Path, name: &str) -> Option<Vec<u8>> {
    std::fs::read(dir.join(name)).ok()
}

#[test]
fn checkpoints_are_taken_at_the_interval_each_line_before_its_call_s_inputs() {
    let (_server, served) = quiet_services();
    let checkpoints = Checkpoints::every(EVERY, 1 << 30);
    let dir = checkpoints.path();
    let (mut rig, _) = Rig::checkpointed(served, &header(), None, checkpoints);
    assert!(rig.blocks_to(3 * BLOCK as u64).is_empty());
    // A loss up to the index the first is due at, which is not taken at
    // the loss: the capture does not stand at the loss's start.
    rig.gap(BLOCK as u64).unwrap();
    assert!(rig.checkpoints().is_empty());
    rig.input(detached("after the checkpoint"));
    let events = rig.blocks_to(EVERY + 1);

    let lines = rig.lines();
    let first = &rig.checkpoints()[0];
    let input = detached_line(&lines, "after the checkpoint");
    assert!(position(&lines, first) < position(&lines, &input));
    let losses = of(&lines[..position(&lines, first)], "front_end_discontinuity").len();
    assert_eq!(losses, 1, "{lines:?}");
    let bytes = first["state_bytes"].as_u64().unwrap();
    for (field, value) in [
        ("seq", Value::from(0)),
        ("file", Value::from(checkpoint_name(0))),
        ("at_frame", Value::from(EVERY)),
        ("discontinuities", Value::from(1)),
        ("record_id", Value::from(header().record_id)),
        ("turn_tag", Value::from("t")),
        ("earlier_epochs", Value::from(0)),
        ("detail", Value::from("decisions")),
    ] {
        assert_eq!(first[field], value, "{field}: {first}");
    }
    assert_eq!(events, [written(0, bytes)]);
    let saved = file_in(&dir, &checkpoint_name(0)).unwrap();
    assert_eq!(saved.len() as u64, bytes);

    // The next is due an interval after the last taken, and none before.
    assert!(rig.blocks_to(2 * EVERY - 1).is_empty());
    assert_eq!(rig.checkpoints().len(), 1);
    let events = rig.blocks_to(2 * EVERY + 1);
    let second = &rig.checkpoints()[1];
    assert_eq!(second["seq"], 1, "{second}");
    assert_eq!(second["at_frame"], 2 * EVERY, "{second}");
    assert_eq!(second["discontinuities"], 1, "{second}");
    let bytes = second["state_bytes"].as_u64().unwrap();
    assert_eq!(events, [written(1, bytes)]);
    assert_eq!(
        file_in(&dir, &checkpoint_name(1)).unwrap().len() as u64,
        bytes
    );
}

#[test]
fn no_checkpoint_is_taken_while_the_writer_holds_the_buffer() {
    let (_server, served) = quiet_services();
    let (checkpoints, gate) = Checkpoints::gated(EVERY, 1 << 30);
    let dir = checkpoints.path();
    // An earlier run's file as long as the budget, so that the first write
    // deletes it and waits at the gate.
    let earlier = state_series::Name::first(CHECKPOINT_KIND, 0, &header().record_id).unwrap();
    std::fs::File::create(dir.join(earlier.to_string()))
        .unwrap()
        .set_len(1 << 30)
        .unwrap();
    let (mut rig, _) = Rig::checkpointed(served, &header(), None, checkpoints);
    while rig.next <= 3 * EVERY {
        rig.block().unwrap();
    }
    assert_eq!(rig.checkpoints().len(), 1, "{:?}", rig.lines());
    gate.send(()).unwrap();
    let pruned = rig.checkpoint_events.recv_timeout(WAIT).unwrap();
    assert_eq!(
        pruned,
        CheckpointEvent::Pruned {
            file: earlier.to_string(),
            bytes: 1 << 30,
        }
    );
    let bytes = rig.checkpoints()[0]["state_bytes"].as_u64().unwrap();
    assert_eq!(
        rig.checkpoint_events.recv_timeout(WAIT).unwrap(),
        written(0, bytes)
    );

    // Long overdue: taken at the first call that finds the buffer in hand.
    let late = rig.next;
    rig.blocks_to(late + 1);
    let second = &rig.checkpoints()[1];
    assert_eq!(second["seq"], 1, "{second}");
    assert_eq!(second["at_frame"], late, "{second}");
}

#[test]
fn a_write_that_fails_is_a_failed_event_and_the_run_goes_on() {
    let (_server, served) = quiet_services();
    let checkpoints = Checkpoints::every(EVERY, 1 << 30);
    let dir = checkpoints.path();
    // A directory under the first checkpoint's name: the series lists no
    // directory, so it opens for the run, and the write finds the name taken.
    std::fs::create_dir(dir.join(checkpoint_name(0))).unwrap();
    let (mut rig, _) = Rig::checkpointed(served, &header(), None, checkpoints);
    let events = rig.blocks_to(EVERY + 1);
    match &events[..] {
        [CheckpointEvent::Failed { file, detail }] => {
            assert_eq!(*file, checkpoint_name(0));
            assert!(detail.ends_with("already exists"), "{detail}");
        }
        other => panic!("{other:?}"),
    }
    assert!(dir.join(checkpoint_name(0)).is_dir());

    let events = rig.blocks_to(2 * EVERY + 1);
    let second = &rig.checkpoints()[1];
    assert_eq!(second["seq"], 1, "{second}");
    let bytes = second["state_bytes"].as_u64().unwrap();
    assert_eq!(events, [written(1, bytes)]);
    assert!(rig.troubles().is_empty());
}

#[test]
fn a_save_longer_than_half_the_budget_is_not_taken_and_the_files_written_stay() {
    let (_server, served) = quiet_services();
    let checkpoints = Checkpoints::every(EVERY, 1_000);
    let dir = checkpoints.path();
    let earlier = state_series::Name::first(CHECKPOINT_KIND, 0, &header().record_id).unwrap();
    std::fs::write(dir.join(earlier.to_string()), [1; 10]).unwrap();
    let (mut rig, _) = Rig::checkpointed(served, &header(), None, checkpoints);
    let events = rig.blocks_to(2 * EVERY + 1);
    assert!(rig.checkpoints().is_empty(), "{:?}", rig.lines());
    assert_eq!(events.len(), 2, "{events:?}");
    for event in events {
        let CheckpointEvent::Failed { file, detail } = event else {
            panic!("{event:?}");
        };
        // The name is the next one taken's, so both name the first.
        assert_eq!(file, checkpoint_name(0));
        let bytes: u64 = detail
            .strip_prefix("the saved state is ")
            .and_then(|rest| rest.split(' ').next())
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| panic!("{detail}"));
        assert!(bytes > 500, "{detail}");
        assert!(
            detail.ends_with("bytes, more than half the checkpoints' budget, 500"),
            "{detail}"
        );
    }
    let mut left: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    left.sort();
    assert_eq!(left, [earlier.to_string()]);
    assert_eq!(file_in(&dir, &earlier.to_string()).unwrap(), [1; 10]);
}

#[test]
fn under_a_budget_of_two_saves_the_newest_whole_checkpoint_is_never_deleted() {
    let (_server, served) = quiet_services();
    let probe = checkpoint_room(
        &Pipeline::new(
            turn_script::config(turn_script::Mode::Wake),
            turn_script::spec(),
            turn_script::models(),
        )
        .unwrap(),
    );
    // Every save holds at most the rings at capacity and well under a MiB
    // besides, so each is at most half this.
    let half = probe - CHECKPOINT_REST_BYTES + (1 << 20);
    let checkpoints = Checkpoints::every(EVERY, 2 * half);
    let dir = checkpoints.path();
    let (mut rig, room) = Rig::checkpointed(served, &header(), None, checkpoints);
    assert_eq!(room, probe);
    // Long enough for the rings to fill and three checkpoints more.
    let capacity = (room - CHECKPOINT_REST_BYTES) / 4 / 7;
    let mut newest: Option<String> = None;
    let mut pruned = 0;
    while rig.next < capacity + 4 * EVERY {
        for event in rig.blocks_to(rig.next + EVERY) {
            match event {
                CheckpointEvent::Written { file, bytes } => {
                    assert!(bytes <= half, "{bytes} {half}");
                    if let Some(newest) = &newest {
                        assert!(file_in(&dir, newest).is_some(), "{newest} deleted");
                    }
                    assert_eq!(file_in(&dir, &file).unwrap().len() as u64, bytes);
                    newest = Some(file);
                }
                CheckpointEvent::Pruned { file, .. } => {
                    assert_ne!(Some(&file), newest.as_ref());
                    pruned += 1;
                }
                CheckpointEvent::Failed { file, detail } => panic!("{file}: {detail}"),
            }
        }
    }
    assert!(pruned > 0, "nothing was deleted to make room");
}
