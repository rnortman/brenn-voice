//! The front end behind a recorded capture: a front end held up loses blocks
//! and never the record's, each loss it states is a `FrontEndLoss` of the
//! record, and a recording read back through a second front end tells its
//! pipeline what the live one was told and gives the same lines.
//!
//! The read-back's mapping of a record onto the pipeline's inputs is
//! [`read_back`]: audio as blocks, a front-end loss as `not_taken` over its
//! block, a capture's loss as a gap of its cause, and a loss the recorder
//! wrote as `not_taken` over its frames.

use std::io::Read;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use audio_input::{ChannelLevel, Gap, InputBlock, SampleFormat, StreamSpec};
use block_relay::{Consumer, Handed};
use brenn_stage::Span;
use capture_lines::CaptureLines;
use capture_recorder::{STOP_BOUND, SeriesDir};
use event_lines::Lines;
use frame_log::{FrameLogReader, Step, walk};
use front_end_lines::Detail;
use serde_json::Value;
use wire_frames::wide::LossCause;

use crate::front::{Front, FrontEnd};
use crate::play::Plays;
use crate::recorded_tests::{assert_blocks_are_the_delivered_frames, held_writer};
use crate::run::{Record, STOPPED, run};
use crate::scripted::{
    FRONT_ROLES, FakeOut, MemDest, PERIOD, RATE, Scripted, SharedBuf, Turn, act, dir_record, front,
    mem_record, no_front, overrun, periods, scripted,
};

/// Runs `stream` to its end into `record`, with `front` behind it when
/// given; returns the exit status and the process's lines.
fn run_with<S: SeriesDir, K: Consumer>(
    stream: &mut Scripted<'_>,
    stop: &AtomicBool,
    record: Record<S>,
    front: Option<Front<K>>,
) -> (u8, Vec<Value>) {
    let mut lines = CaptureLines::new(Lines::new("flex_capture", Vec::new()));
    let mut levels = [ChannelLevel::default(); FRONT_ROLES.len()];
    let plays: Option<&mut Plays<'_, FakeOut>> = None;
    let status = run(stream, &mut levels, stop, &mut lines, record, plays, front);
    (status, parsed(&lines.into_inner()))
}

fn parsed(written: &[u8]) -> Vec<Value> {
    std::str::from_utf8(written)
        .expect("lines are UTF-8")
        .lines()
        .map(|line| serde_json::from_str(line).expect("a line is JSON"))
        .collect()
}

fn of<'a>(lines: &'a [Value], event: &str) -> Vec<&'a Value> {
    lines.iter().filter(|l| l["event"] == event).collect()
}

/// The lines a replay can reproduce: observations, depths and
/// discontinuities, without `ts_ms`.
fn reproducible(lines: &[Value]) -> Vec<Value> {
    lines
        .iter()
        .filter(|l| {
            matches!(
                l["event"].as_str(),
                Some("front_end_observation" | "front_end_depth" | "front_end_discontinuity")
            )
        })
        .map(|l| {
            let mut l = l.clone();
            l.as_object_mut().unwrap().remove("ts_ms");
            l
        })
        .collect()
}

/// Each `front_end_discontinuity`: its cause, where and how many frames.
fn discontinuities(lines: &[Value]) -> Vec<(String, u64, Option<u64>)> {
    of(lines, "front_end_discontinuity")
        .iter()
        .map(|d| {
            (
                d["cause"].as_str().unwrap().to_owned(),
                d["at_frame"].as_u64().unwrap(),
                d["frames"].as_u64(),
            )
        })
        .collect()
}

/// The stream of [`FRONT_ROLES`] the scripted capture delivers.
fn front_spec() -> StreamSpec<'static> {
    StreamSpec::new(RATE, SampleFormat::S16Le, &FRONT_ROLES).unwrap()
}

/// A recording read back through `consumer`, as a replay hands it to the
/// pipeline: each audio frame as a block of `spec`; a front-end loss as
/// `not_taken` over its block, whose audio is then skipped; a capture's loss
/// as a gap of the same cause; a loss the recorder wrote, `writer_backlog`
/// with a count, as `not_taken` over its frames, which the record does not
/// hold. A `writer_backlog` with no count is refused: no recorder writes one.
/// The consumer is finished at the end.
fn read_back<R: Read, K: Consumer>(
    reader: FrameLogReader<R>,
    spec: StreamSpec<'_>,
    consumer: &mut K,
) {
    let mut skip_audio = false;
    let hand = |consumer: &mut K, handed: Handed<'_>| {
        consumer
            .handed(handed)
            .unwrap_or_else(|e| panic!("the read-back's front end refused: {e}"));
    };
    for step in walk(reader) {
        match step.expect("the recording walks") {
            Step::FrontEndLoss {
                first_frame,
                frames,
                ..
            } => {
                let span = Span::new(first_frame, first_frame + frames).unwrap();
                hand(consumer, Handed::NotTaken(span));
                skip_audio = true;
            }
            Step::Audio(audio) => {
                if std::mem::take(&mut skip_audio) {
                    continue;
                }
                let block = InputBlock::new(spec, audio.first_frame, &audio.pcm).unwrap();
                hand(consumer, Handed::Block(block));
            }
            Step::Loss {
                cause,
                at_frame,
                samples,
                ..
            } => {
                let as_gap = |cause| {
                    Handed::Gap(Gap {
                        at_frame,
                        frames: samples,
                        cause,
                    })
                };
                let handed = match cause {
                    LossCause::Overrun => as_gap(audio_input::LossCause::Overrun),
                    LossCause::Suspend => as_gap(audio_input::LossCause::Suspend),
                    LossCause::TransferError => as_gap(audio_input::LossCause::TransferError),
                    LossCause::WriterBacklog => {
                        let n = samples.expect("a recorder writes writer_backlog with a count");
                        Handed::NotTaken(Span::new(at_frame, at_frame + n).unwrap())
                    }
                };
                hand(consumer, handed);
            }
            _ => {}
        }
    }
    consumer.finish();
}

/// A front end over [`front`]'s configuration whose lines go to the returned
/// buffer, for reading a recording back.
fn replay_front() -> (FrontEnd<SharedBuf>, SharedBuf) {
    let out = SharedBuf::default();
    (front(100, Detail::Messages, out.clone()).consumer, out)
}

#[derive(Default)]
struct GateState {
    open: bool,
    holding: bool,
    handed: u64,
}

/// A gate a [`Gated`] consumer waits at; its clones share it.
#[derive(Clone, Default)]
struct Gate(Arc<(Mutex<GateState>, Condvar)>);

impl Gate {
    fn wait_until(&self, done: impl Fn(&GateState) -> bool) {
        let (state, changed) = &*self.0;
        let mut s = state.lock().unwrap();
        while !done(&s) {
            s = changed.wait(s).unwrap();
        }
    }

    fn change(&self, f: impl FnOnce(&mut GateState)) {
        let (state, changed) = &*self.0;
        f(&mut state.lock().unwrap());
        changed.notify_all();
    }
}

/// A consumer that holds every block at the gate while it is closed, and
/// counts what it was handed.
struct Gated<K> {
    inner: K,
    gate: Gate,
}

impl<K: Consumer> Consumer for Gated<K> {
    type Error = K::Error;

    fn handed(&mut self, handed: Handed<'_>) -> Result<(), K::Error> {
        if matches!(handed, Handed::Block(_)) {
            self.gate.change(|s| s.holding = true);
            self.gate.wait_until(|s| s.open);
        }
        let result = self.inner.handed(handed);
        self.gate.change(|s| s.handed += 1);
        result
    }

    fn spent(&mut self, frames: u64, spent_us: u64) {
        self.inner.spent(frames, spent_us);
    }

    fn finish(&mut self) {
        self.inner.finish();
    }
}

/// Blocks after the held-up front end is let go.
const TAIL_BLOCKS: u64 = 40;

#[test]
fn a_front_end_held_up_loses_blocks_the_record_keeps_and_reads_back_the_same() {
    let stop = AtomicBool::new(false);
    let gate = Gate::default();
    let (holding, open, caught_up) = (gate.clone(), gate.clone(), gate.clone());
    // Block 0 is held at the gate; 1 and 2 fill the queue of two; 3 to 6 are
    // not taken. Once open and past block 2, a pause after each block lets
    // the front end drain what is pending, so the tail is taken and holds
    // whole blocks of the canceller's; whether a block of the first few
    // after the gate is taken is a race the assertions do not depend on.
    let mut script: Vec<Turn> = periods(1)
        .chain([act(move || holding.wait_until(|s| s.holding))])
        .chain(periods(6))
        .chain([
            act(move || open.change(|s| s.open = true)),
            act(move || caught_up.wait_until(|s| s.handed >= 3)),
        ])
        .collect();
    for _ in 0..TAIL_BLOCKS {
        script.extend(periods(1));
        script.push(act(|| std::thread::sleep(Duration::from_millis(5))));
    }
    let mut stream = scripted(&stop, &FRONT_ROLES, SampleFormat::S16Le, script);
    let dir = tempfile::tempdir().unwrap();
    let (record, path) = dir_record(dir.path(), stream.recording());
    let out = SharedBuf::default();
    let live = front(2, Detail::Messages, out.clone()).wrapped(|inner| Gated {
        inner,
        gate: gate.clone(),
    });
    let (status, lines) = run_with(&mut stream, &stop, record, Some(live));
    assert_eq!(status, STOPPED);
    assert!(of(&lines, "front_end_failed").is_empty(), "{lines:?}");
    let stopped = of(&lines, "front_end_stopped");
    assert_eq!(stopped.len(), 1, "{lines:?}");
    let stopped = stopped[0];
    assert_eq!(stopped["end"], "stopped");
    let blocks = 7 + TAIL_BLOCKS;
    assert_eq!(stopped["blocks_offered"], blocks);

    let summary = frame_log_file::summarize(&path).unwrap();
    assert_eq!(summary.blocks, Some(blocks));
    assert_eq!(summary.frames_recorded, blocks * u64::from(PERIOD));
    assert!(summary.discontinuities.is_empty(), "{summary:?}");
    assert_blocks_are_the_delivered_frames(&stream, &path);

    let front_lines = parsed(&out.bytes());
    let not_taken: Vec<(u64, u64)> = discontinuities(&front_lines)
        .into_iter()
        .map(|(cause, at, frames)| {
            assert_eq!(cause, "not_taken");
            (
                at,
                frames.expect("a block not taken is a loss of known length"),
            )
        })
        .collect();
    let recorded: Vec<(u64, u64)> = summary
        .front_end_losses
        .iter()
        .map(|l| (l.at_frame, l.frames))
        .collect();
    assert_eq!(recorded, not_taken);
    assert_eq!(
        recorded[..4],
        [(60, 20), (80, 20), (100, 20), (120, 20)],
        "blocks 3 to 6 are not taken: {recorded:?}"
    );
    assert_eq!(stopped["blocks_not_taken"], recorded.len());
    assert_eq!(stopped["frames_not_taken"], 20 * recorded.len() as u64);

    let (mut replay, replayed) = replay_front();
    read_back(
        frame_log_file::open(&path).unwrap(),
        front_spec(),
        &mut replay,
    );
    let replayed = parsed(&replayed.bytes());
    assert!(!of(&front_lines, "front_end_observation").is_empty());
    assert_eq!(reproducible(&replayed), reproducible(&front_lines));
}

#[test]
fn a_recording_read_back_hands_a_recorder_s_loss_as_not_taken_and_a_capture_s_as_its_gap() {
    let stop = AtomicBool::new(false);
    let dest = MemDest::new();
    let open = dest.clone();
    // `held_writer` drops the block at 2020; then an overrun at 2080, a
    // break.
    let script: Vec<Turn> = held_writer(&dest)
        .chain(periods(101))
        .chain([act(move || {
            open.open();
            open.until_writes(102);
        })])
        .chain(periods(2))
        .chain([overrun()])
        .chain(periods(2))
        .collect();
    let mut stream = scripted(&stop, &FRONT_ROLES, SampleFormat::S16Le, script);
    let record = mem_record(&dest, stream.recording(), STOP_BOUND);
    let (status, _) = run_with(&mut stream, &stop, record, no_front());
    assert_eq!(status, STOPPED);
    let bytes = dest.bytes();
    let summary = frame_log::summarize(FrameLogReader::new(&bytes[..]).unwrap()).unwrap();
    let gaps: Vec<(u64, Option<u64>)> = summary
        .discontinuities
        .iter()
        .map(|d| (d.at_frame, d.frames))
        .collect();
    assert_eq!(gaps, [(2020, Some(20)), (2080, None)]);

    let (mut replay, replayed) = replay_front();
    read_back(
        FrameLogReader::new(&bytes[..]).unwrap(),
        front_spec(),
        &mut replay,
    );
    let replayed = parsed(&replayed.bytes());
    assert_eq!(
        discontinuities(&replayed),
        [
            ("not_taken".to_owned(), 2020, Some(20)),
            ("overrun".to_owned(), 2080, None),
        ]
    );
    for d in of(&replayed, "front_end_discontinuity") {
        assert_eq!(d["stream_key"], crate::scripted::STREAM_KEY);
        assert_eq!(d["epoch_id"], "0123456789abcdef");
    }
}
