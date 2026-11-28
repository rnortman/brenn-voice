//! The recorder through its seams: blocks fed as a capture would feed them, a
//! stepped clock, and an in-memory destination that can block, refuse or tear
//! writes, run out of space and fail or hold its sync. Every log is read back
//! with the walker and the summary, and every summary is held to what a
//! continuous capture writes: no audio unsent or resent between segments, no
//! break inside one, and no tail but `ended`, `unterminated` or `torn`.

use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use audio_input::{ChannelRole, ClockPair, InputBlock, SampleFormat, StreamSpec};
use frame_log::capture_stream::{Granted, Recording, Truncate};
use frame_log::{
    BuildSource, Cause, Device, DeviceControl, FrameLogReader, Step, Summary, WriterBuild,
    WriterInfo, summarize, walk,
};
use wire_frames::wide::{LossCause, StreamEndReason};
use wire_frames::wire::{ChannelSource, EndReason};

use crate::{
    BacklogGap, Clock, Destination, DestinationError, FLOOR_EXTRA_BYTES, Offered, RecordEnd,
    RecordFailure, Recorder, StreamEnd, check_absent, create, free_space_floor, queue_capacity,
    record_id,
};

const RATE: u32 = 1000;
const PERIOD: u32 = 20;
const RECORD_ID: &str = "0123456789abcdef0123456789abcdef";
const BOUND: Duration = Duration::from_millis(400);
static ROLES: [ChannelRole; 6] = [
    ChannelRole::Beam { index: 0 },
    ChannelRole::Beam { index: 1 },
    ChannelRole::Microphone { index: 0 },
    ChannelRole::Microphone { index: 1 },
    ChannelRole::Microphone { index: 2 },
    ChannelRole::Microphone { index: 3 },
];
const FRAME_BYTES: usize = 12;

/// Monotonic time advances 1 ms per reading; wall time is monotonic time plus
/// an offset a step can move.
#[derive(Clone)]
struct StepClock {
    mono: Arc<AtomicU64>,
    offset: Arc<AtomicU64>,
}

const MONO_START: u64 = 5_000_000;
const WALL_OFFSET: u64 = 1_794_000_000_000_000;

impl StepClock {
    fn new() -> Self {
        StepClock {
            mono: Arc::new(AtomicU64::new(MONO_START)),
            offset: Arc::new(AtomicU64::new(WALL_OFFSET)),
        }
    }

    fn pair(&self) -> ClockPair {
        let mono_us = self.mono.fetch_add(1000, Ordering::SeqCst);
        ClockPair {
            mono_us,
            wall_us: mono_us + self.offset.load(Ordering::SeqCst),
        }
    }

    fn for_writer(&self) -> impl Clock {
        let clock = self.clone();
        move || clock.pair()
    }
}

#[derive(Default)]
struct DestState {
    data: Mutex<Vec<u8>>,
    /// Writes block while this is true.
    closed: Mutex<bool>,
    opened: Condvar,
    /// Writes waiting on the gate now.
    blocked: AtomicU32,
    /// Write calls that succeeded: the header, then one per item.
    writes: AtomicU32,
    /// Write calls still to refuse; `u32::MAX` refuses every one.
    refuse: AtomicU32,
    /// A refused write first lands half its bytes.
    tear: AtomicBool,
    free: AtomicU64,
    /// Every sync fails while this is set.
    sync_fails: AtomicBool,
    /// Every free-space reading fails while this is set.
    free_fails: AtomicBool,
    /// Every sync waits while this is set.
    sync_held: AtomicBool,
    /// Sync calls begun.
    syncs: AtomicU32,
}

#[derive(Clone)]
struct MemDest(Arc<DestState>);

impl MemDest {
    fn new() -> Self {
        let state = DestState::default();
        state.free.store(u64::MAX, Ordering::SeqCst);
        MemDest(Arc::new(state))
    }

    fn close(&self) {
        *self.0.closed.lock().unwrap() = true;
    }

    /// Wait until a write is held at the closed gate.
    fn until_blocked(&self) {
        while self.0.blocked.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Wait until `n` syncs have begun.
    fn until_syncs(&self, n: u32) {
        while self.0.syncs.load(Ordering::SeqCst) < n {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Wait until `n` writes have succeeded.
    fn until_writes(&self, n: u32) {
        while self.0.writes.load(Ordering::SeqCst) < n {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn open(&self) {
        *self.0.closed.lock().unwrap() = false;
        self.0.opened.notify_all();
    }

    fn bytes(&self) -> Vec<u8> {
        self.0.data.lock().unwrap().clone()
    }
}

impl Write for MemDest {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut closed = self.0.closed.lock().unwrap();
        while *closed {
            self.0.blocked.fetch_add(1, Ordering::SeqCst);
            closed = self.0.opened.wait(closed).unwrap();
            self.0.blocked.fetch_sub(1, Ordering::SeqCst);
        }
        drop(closed);
        let refuse = self.0.refuse.load(Ordering::SeqCst);
        if refuse > 0 {
            if refuse != u32::MAX {
                self.0.refuse.store(refuse - 1, Ordering::SeqCst);
            }
            if self.0.tear.load(Ordering::SeqCst) {
                self.0
                    .data
                    .lock()
                    .unwrap()
                    .extend_from_slice(&buf[..buf.len() / 2]);
            }
            return Err(io::Error::other("scripted: no space left on device"));
        }
        self.0.data.lock().unwrap().extend_from_slice(buf);
        self.0.writes.fetch_add(1, Ordering::SeqCst);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Truncate for MemDest {
    fn truncate(&mut self, len: u64) -> io::Result<()> {
        self.0.data.lock().unwrap().truncate(len as usize);
        Ok(())
    }
}

impl Destination for MemDest {
    fn free_bytes(&self) -> io::Result<u64> {
        if self.0.free_fails.load(Ordering::SeqCst) {
            return Err(io::Error::other("scripted: the file system is gone"));
        }
        Ok(self.0.free.load(Ordering::SeqCst))
    }

    fn sync(&self) -> io::Result<()> {
        self.0.syncs.fetch_add(1, Ordering::SeqCst);
        while self.0.sync_held.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        if self.0.sync_fails.load(Ordering::SeqCst) {
            return Err(io::Error::other("scripted: sync failed"));
        }
        Ok(())
    }
}

fn granted(rate_hz: u32, channels: u32, period_frames: u32) -> Granted {
    Granted {
        rate_hz,
        channels,
        sample_format: SampleFormat::S16Le,
        period_frames,
        buffer_frames: period_frames * 16,
    }
}

fn recording() -> Recording {
    Recording {
        record_id: RECORD_ID.to_owned(),
        pod_id: "bench".to_owned(),
        writer: WriterInfo {
            program: "capture_recorder_test".to_owned(),
            build: WriterBuild {
                commit: "13a513d6b38a14194ecb2e1853a7a55d9e7f7dab".to_owned(),
                dirty: None,
                source: BuildSource::Caller,
            },
        },
        device: Device {
            selector: "Flex".to_owned(),
            card_index: 2,
            card_name: "reSpeaker Flex".to_owned(),
            card_long_name: "Seeed Studio reSpeaker Flex at usb-1".to_owned(),
            pcm: "hw:2,0".to_owned(),
            usb_id: None,
            usb: None,
        },
        granted: granted(RATE, 6, PERIOD),
        layout: ROLES.iter().map(ToString::to_string).collect(),
        device_control: DeviceControl { performed: false },
    }
}

/// The bytes of frames `first_frame..first_frame + frames` of the fed stream:
/// every byte is its index in the stream modulo 251, so a block's bytes say
/// which frames they are.
fn expected_bytes(first_frame: u64, frames: u64) -> Vec<u8> {
    let start = first_frame as usize * FRAME_BYTES;
    (start..start + frames as usize * FRAME_BYTES)
        .map(|i| (i % 251) as u8)
        .collect()
}

/// A recorder fed as a capture loop feeds it: blocks of the delivered stream
/// at the capture's position, the source's gaps there, and an end at the stop.
struct Session {
    rec: Recorder,
    clock: StepClock,
    position: u64,
    queued: Vec<BacklogGap>,
}

impl Session {
    fn start(dest: &MemDest, clock: &StepClock) -> Session {
        let rec = Recorder::start(
            dest.clone(),
            &recording(),
            clock.pair(),
            clock.for_writer(),
            BOUND,
        )
        .unwrap();
        Session {
            rec,
            clock: clock.clone(),
            position: 0,
            queued: Vec::new(),
        }
    }

    /// One read of `frames` with `backlog` frames waiting behind it.
    fn read(&mut self, frames: u64, backlog: u32) -> Offered {
        let bytes = expected_bytes(self.position, frames);
        let spec = StreamSpec::new(RATE, SampleFormat::S16Le, &ROLES).unwrap();
        let block = InputBlock::new(spec, self.position, &bytes).unwrap();
        let read_at = self.clock.pair();
        let queued = &mut self.queued;
        let offered = self
            .rec
            .block(&block, backlog, read_at, &mut |g| queued.push(g.clone()));
        self.position += frames;
        offered
    }

    fn periods(&mut self, n: usize) {
        for _ in 0..n {
            self.read(u64::from(PERIOD), 0);
        }
    }

    /// The source lost samples here, uncounted.
    fn overrun(&mut self) {
        self.gap_at(self.position);
    }

    fn gap_at(&mut self, at_frame: u64) {
        let gap = audio_input::Gap {
            at_frame,
            frames: None,
            cause: audio_input::LossCause::Overrun,
        };
        let at = self.clock.pair();
        let queued = &mut self.queued;
        self.rec
            .gap(&gap, "scripted failure, errno 32", at, &mut |g| {
                queued.push(g.clone())
            });
    }

    /// Stop as a capture loop does: an `End{stopped}` at the position, or no
    /// end when the writer has ended the log itself.
    fn stop(mut self) -> Stopped {
        let end = (!self.rec.writer_ended()).then(|| StreamEnd {
            reason: StreamEndReason::Stopped,
            at_frame: self.position,
            at: self.clock.pair(),
            detail: "told to stop".to_owned(),
        });
        let backlog_gaps = self.rec.backlog_gaps();
        let t0 = Instant::now();
        let queued = &mut self.queued;
        let end = self.rec.finish(end, &mut |g| queued.push(g.clone()));
        Stopped {
            end,
            elapsed: t0.elapsed(),
            queued: self.queued,
            backlog_gaps,
        }
    }
}

struct Stopped {
    end: RecordEnd,
    elapsed: Duration,
    queued: Vec<BacklogGap>,
    backlog_gaps: u64,
}

impl Stopped {
    fn failure(&self) -> (RecordFailure, String) {
        self.end.failure().expect("the recording failed")
    }
}

/// The summary of `bytes`, held to what this recorder writes.
fn summary_of(bytes: &[u8]) -> Summary {
    let s = summarize(FrameLogReader::new(bytes).unwrap()).unwrap();
    assert!(
        matches!(s.tail.verdict, "ended" | "unterminated" | "torn"),
        "{:?}",
        s.tail
    );
    assert_eq!(s.hello.channel_source, ChannelSource::Described);
    assert_eq!(s.hello.pod_id.as_str(), "bench");
    for seg in &s.segments {
        assert_eq!((seg.not_sent_frames, seg.resent_frames), (0, 0), "{seg:?}");
        assert!(seg.count_check.is_none_or(|c| c == "match"), "{seg:?}");
    }
    for d in &s.discontinuities {
        assert_eq!(d.kind, "loss", "only a Loss frame marks a loss: {d:?}");
    }
    s
}

/// Every step the walker yields, then the tail's verdict.
fn steps(bytes: &[u8]) -> (Vec<Step>, &'static str) {
    let mut w = walk(FrameLogReader::new(bytes).unwrap());
    let steps: Vec<Step> = w.by_ref().map(|s| s.unwrap()).collect();
    (steps, w.tail().unwrap().verdict.name())
}

/// Every audio frame's bytes are the frames its index names.
fn assert_blocks_are_the_delivered_frames(bytes: &[u8]) {
    let (steps, _) = steps(bytes);
    for step in &steps {
        if let Step::Audio(a) = step {
            assert_eq!(
                a.pcm,
                expected_bytes(a.first_frame, a.frames),
                "audio at {}",
                a.first_frame
            );
        }
    }
}

/// Every loss: its cause, where and how long.
fn gaps(s: &Summary) -> Vec<(LossCause, u64, Option<u64>)> {
    s.discontinuities
        .iter()
        .map(|d| match d.cause {
            Some(Cause::Loss(c)) => (c, d.at_frame, d.frames),
            other => panic!("a loss with cause {other:?}"),
        })
        .collect()
}

fn end_reason(s: &Summary) -> Option<StreamEndReason> {
    s.end.as_ref().map(|e| e.reason)
}

/// Each segment's base, frames and end.
fn segments(s: &Summary) -> Vec<(u64, u64, Option<EndReason>)> {
    s.segments
        .iter()
        .map(|g| (g.base_frame, g.frames, g.end))
        .collect()
}

/// Close the destination and read one period, then wait until the writer is
/// holding that block at the gate. The queue's two seconds (100 periods at
/// these parameters) then fill from the next period on, so the first dropped
/// block is period 101, at frame 2020.
fn held_writer(dest: &MemDest) -> Session {
    let mut s = Session::start(dest, &StepClock::new());
    dest.close();
    s.periods(1);
    dest.until_blocked();
    s
}

#[test]
fn a_blocked_destination_drops_blocks_into_one_exact_backlog_gap() {
    let dest = MemDest::new();
    let mut session = held_writer(&dest);
    session.periods(149);
    dest.open();
    // The header, the held block and the hundred queued behind it.
    dest.until_writes(102);
    session.periods(5);
    let ran = session.stop();
    assert_eq!(ran.end, RecordEnd::Ended);
    let bytes = dest.bytes();
    let s = summary_of(&bytes);
    assert_eq!(gaps(&s), [(LossCause::WriterBacklog, 2020, Some(49 * 20))]);
    let gap = &s.discontinuities[0];
    let dropped = gap.frames.unwrap();
    assert_eq!(s.frames_delivered, 155 * u64::from(PERIOD));
    assert_eq!(s.frames_recorded + dropped, s.frames_delivered);
    // A measured loss is a jump of the index inside the one segment.
    assert_eq!(gap.segment_id, Some(0));
    assert_eq!(s.segments.len(), 1);
    let (steps, verdict) = steps(&bytes);
    assert_eq!(verdict, "ended");
    let after = steps
        .iter()
        .skip_while(|i| !matches!(i, Step::Loss { .. }))
        .find_map(|i| match i {
            Step::Audio(a) => Some((a.first_frame, a.jump)),
            _ => None,
        })
        .unwrap();
    let after = match after {
        (first_frame, None) => first_frame,
        (_, jump) => panic!("the Loss frame accounts for the jump: {jump:?}"),
    };
    assert_eq!(after, gap.at_frame + dropped);
    assert_eq!(ran.queued.len(), 1);
    assert_eq!(ran.queued[0].frames, dropped);
    assert_eq!(ran.queued[0].at_frame, gap.at_frame);
    assert_eq!(ran.backlog_gaps, 1);
    assert_blocks_are_the_delivered_frames(&bytes);
}

#[test]
fn an_overrun_behind_a_full_queue_stays_in_order_between_backlog_gaps() {
    let dest = MemDest::new();
    let mut session = held_writer(&dest);
    session.periods(149);
    session.overrun();
    session.periods(50);
    // Neither backlog gap has reached the queue while the destination holds.
    assert!(session.queued.is_empty(), "{:?}", session.queued);
    dest.open();
    let ran = session.stop();
    assert_eq!(ran.end, RecordEnd::Ended);
    let s = summary_of(&dest.bytes());
    // The overrun sits where the first backlog gap ends, and the second starts
    // there: the position did not move across the overrun.
    assert_eq!(
        gaps(&s),
        [
            (LossCause::WriterBacklog, 2020, Some(49 * 20)),
            (LossCause::Overrun, 3000, None),
            (LossCause::WriterBacklog, 3000, Some(50 * 20)),
        ]
    );
    // The overrun closes the one segment; the backlog after it has none open.
    assert_eq!(
        segments(&s),
        [(0, 101 * u64::from(PERIOD), Some(EndReason::SourceLoss))]
    );
    assert_eq!(s.discontinuities[2].segment_id, None);
    assert_eq!(end_reason(&s), Some(StreamEndReason::Stopped));
    assert_eq!(s.end.as_ref().unwrap().at_frame, 200 * u64::from(PERIOD));
    assert_eq!(s.tail.verdict, "ended");
    // Beside the one gap the source reported.
    assert_eq!(ran.backlog_gaps, 2);
    // Each backlog gap is handed over when it is queued, at the stop, in order.
    let handed: Vec<(u64, u64)> = ran.queued.iter().map(|g| (g.at_frame, g.frames)).collect();
    assert_eq!(handed, [(2020, 49 * 20), (3000, 50 * 20)]);
}

#[test]
fn a_refused_write_ends_the_log_at_the_last_whole_block() {
    let dest = MemDest::new();
    let mut session = Session::start(&dest, &StepClock::new());
    session.periods(5);
    // The header and five blocks: the refusal meets the next block, which
    // lands half its bytes before failing.
    dest.until_writes(6);
    dest.0.tear.store(true, Ordering::SeqCst);
    dest.0.refuse.store(1, Ordering::SeqCst);
    session.periods(5);
    let ran = session.stop();
    let (reason, detail) = ran.failure();
    assert_eq!(reason, RecordFailure::WriteFailed);
    assert!(detail.contains("no space left"), "{detail}");
    assert!(detail.contains("ends with End{write_failed}"), "{detail}");
    let s = summary_of(&dest.bytes());
    assert_eq!(s.blocks, Some(5));
    assert_eq!(end_reason(&s), Some(StreamEndReason::WriteFailed));
    assert_eq!(s.end.as_ref().unwrap().at_frame, 100);
    assert_eq!(segments(&s), [(0, 100, Some(EndReason::StreamEnd))]);
    assert_eq!(s.tail.verdict, "ended");
}

#[test]
fn a_refused_end_too_leaves_the_log_unterminated() {
    let dest = MemDest::new();
    let mut session = Session::start(&dest, &StepClock::new());
    session.periods(5);
    dest.until_writes(6);
    dest.0.refuse.store(u32::MAX, Ordering::SeqCst);
    session.periods(5);
    let ran = session.stop();
    let (reason, detail) = ran.failure();
    assert_eq!(reason, RecordFailure::WriteFailed);
    assert!(detail.contains("has no end"), "{detail}");
    let s = summary_of(&dest.bytes());
    assert_eq!(s.blocks, Some(5));
    assert_eq!(s.end, None);
    assert_eq!(s.tail.verdict, "unterminated");
    assert_eq!(s.tail.open_segment, Some(0));
}

#[test]
fn a_failed_sync_after_the_end_is_a_write_failure_and_says_the_end_is_there() {
    let dest = MemDest::new();
    dest.0.sync_fails.store(true, Ordering::SeqCst);
    let mut session = Session::start(&dest, &StepClock::new());
    session.periods(3);
    let ran = session.stop();
    let (reason, detail) = ran.failure();
    assert_eq!(reason, RecordFailure::WriteFailed);
    assert!(detail.contains("sync failed"), "{detail}");
    assert!(detail.contains("holds its end"), "{detail}");
    assert_eq!(
        end_reason(&summary_of(&dest.bytes())),
        Some(StreamEndReason::Stopped)
    );
}

#[test]
fn a_free_space_reading_that_fails_is_a_failed_write() {
    let dest = MemDest::new();
    dest.0.free_fails.store(true, Ordering::SeqCst);
    let mut session = Session::start(&dest, &StepClock::new());
    session.periods(5);
    let ran = session.stop();
    let (reason, detail) = ran.failure();
    assert_eq!(reason, RecordFailure::WriteFailed);
    assert!(detail.contains("free space"), "{detail}");
    assert!(detail.contains("ends with End{write_failed}"), "{detail}");
    let s = summary_of(&dest.bytes());
    assert_eq!(end_reason(&s), Some(StreamEndReason::WriteFailed));
    assert_eq!(s.tail.verdict, "ended");
}

#[test]
fn a_destination_under_the_floor_ends_with_destination_full() {
    let dest = MemDest::new();
    dest.0.free.store(1 << 20, Ordering::SeqCst);
    let mut session = Session::start(&dest, &StepClock::new());
    session.periods(10);
    let ran = session.stop();
    let (reason, _) = ran.failure();
    assert_eq!(reason, RecordFailure::DestinationFull);
    let s = summary_of(&dest.bytes());
    assert_eq!(end_reason(&s), Some(StreamEndReason::DestinationFull));
    assert!(s.end.as_ref().unwrap().detail.contains("under the floor"));
    assert_eq!(s.tail.verdict, "ended");
}

#[test]
fn a_writer_that_ended_the_log_takes_no_block_while_it_syncs() {
    let dest = MemDest::new();
    dest.0.free.store(1 << 20, Ordering::SeqCst);
    dest.0.sync_held.store(true, Ordering::SeqCst);
    let mut session = Session::start(&dest, &StepClock::new());
    dest.until_syncs(1);
    assert_eq!(session.read(u64::from(PERIOD), 0), Offered::WriterGone);
    assert!(session.rec.writer_ended());
    dest.0.sync_held.store(false, Ordering::SeqCst);
    let ran = session.stop();
    assert_eq!(ran.failure().0, RecordFailure::DestinationFull);
    let s = summary_of(&dest.bytes());
    assert_eq!(end_reason(&s), Some(StreamEndReason::DestinationFull));
    assert_eq!(s.blocks, Some(0));
}

#[test]
fn a_writer_that_failed_a_write_takes_no_block_while_it_syncs() {
    let dest = MemDest::new();
    dest.0.sync_held.store(true, Ordering::SeqCst);
    let mut session = Session::start(&dest, &StepClock::new());
    session.periods(5);
    // The header and five blocks; the sixth block's write is refused, and the
    // writer writes End{write_failed} and syncs it.
    dest.until_writes(6);
    dest.0.refuse.store(1, Ordering::SeqCst);
    session.periods(1);
    dest.until_syncs(1);
    assert_eq!(session.read(u64::from(PERIOD), 0), Offered::WriterGone);
    assert!(session.rec.writer_ended());
    dest.0.sync_held.store(false, Ordering::SeqCst);
    let ran = session.stop();
    let (reason, detail) = ran.failure();
    assert_eq!(reason, RecordFailure::WriteFailed);
    assert!(detail.contains("ends with End{write_failed}"), "{detail}");
    let s = summary_of(&dest.bytes());
    assert_eq!(end_reason(&s), Some(StreamEndReason::WriteFailed));
    assert_eq!(s.end.as_ref().unwrap().at_frame, 5 * u64::from(PERIOD));
    assert_eq!(s.blocks, Some(5));
    assert_eq!(s.tail.verdict, "ended");
}

#[test]
fn a_destination_that_falls_under_the_floor_mid_capture_ends_where_the_log_does() {
    let dest = MemDest::new();
    let mut session = Session::start(&dest, &StepClock::new());
    session.periods(5);
    // The header and five blocks, then the next one-second check finds the
    // floor and writes the end.
    dest.until_writes(6);
    dest.0.free.store(1 << 20, Ordering::SeqCst);
    dest.until_writes(7);
    session.periods(5);
    let ran = session.stop();
    let (reason, detail) = ran.failure();
    assert_eq!(reason, RecordFailure::DestinationFull);
    assert!(
        detail.ends_with("; the log ends with End{destination_full}"),
        "{detail}"
    );
    let s = summary_of(&dest.bytes());
    assert_eq!(end_reason(&s), Some(StreamEndReason::DestinationFull));
    assert_eq!(s.end.as_ref().unwrap().at_frame, 5 * u64::from(PERIOD));
    assert_eq!(s.frames_delivered, 5 * u64::from(PERIOD));
    assert_eq!(s.blocks, Some(5));
    assert_eq!(s.tail.verdict, "ended");
}

#[test]
fn a_destination_that_never_returns_at_stop_is_write_stalled_within_the_bound() {
    let dest = MemDest::new();
    let mut session = Session::start(&dest, &StepClock::new());
    session.periods(3);
    dest.until_writes(4);
    dest.close();
    session.periods(3);
    let ran = session.stop();
    let bytes = dest.bytes();
    dest.open();
    let (reason, detail) = ran.failure();
    assert_eq!(reason, RecordFailure::WriteStalled);
    assert!(detail.contains("for its reader to say"), "{detail}");
    assert!(
        ran.elapsed < BOUND + Duration::from_secs(1),
        "{:?}",
        ran.elapsed
    );
    let s = summary_of(&bytes);
    assert_eq!(s.end, None);
    assert_eq!(s.tail.verdict, "unterminated");
}

#[test]
fn a_stop_held_in_the_final_sync_is_write_stalled_with_the_end_in_the_log() {
    let dest = MemDest::new();
    dest.0.sync_held.store(true, Ordering::SeqCst);
    let mut session = Session::start(&dest, &StepClock::new());
    session.periods(3);
    let ran = session.stop();
    dest.0.sync_held.store(false, Ordering::SeqCst);
    let (reason, detail) = ran.failure();
    assert_eq!(reason, RecordFailure::WriteStalled);
    assert!(!detail.contains("no end"), "{detail}");
    let s = summary_of(&dest.bytes());
    assert_eq!(end_reason(&s), Some(StreamEndReason::Stopped));
    assert_eq!(s.tail.verdict, "ended");
}

#[test]
fn a_copy_taken_mid_run_reads_back_without_error() {
    let dest = MemDest::new();
    let mut session = Session::start(&dest, &StepClock::new());
    session.periods(20);
    // The header, then the twenty blocks.
    dest.until_writes(21);
    let copy = dest.bytes();
    session.periods(20);
    session.stop();
    for cut in [copy.len(), copy.len() - 1, copy.len() - 7] {
        let s = summary_of(&copy[..cut]);
        assert!(
            matches!(s.tail.verdict, "unterminated" | "torn"),
            "cut at {cut}: {}",
            s.tail.verdict
        );
        assert!(s.blocks.unwrap() > 0);
        assert_eq!(s.end, None);
    }
}

#[test]
fn a_wall_clock_step_is_a_step_and_not_a_gap() {
    let dest = MemDest::new();
    let clock = StepClock::new();
    let mut session = Session::start(&dest, &clock);
    session.periods(5);
    clock.offset.fetch_add(3_000_000, Ordering::SeqCst);
    session.periods(5);
    session.stop();
    let s = summary_of(&dest.bytes());
    assert!(s.discontinuities.is_empty());
    let steps = s.wall_steps.as_ref().unwrap();
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].at_frame, 100);
    assert_eq!(steps[0].step_us, 3_000_000);
}

#[test]
fn an_audio_frame_s_time_is_its_first_frame_s_capture_time() {
    // A 20-frame read at 1 kHz with 40 frames behind it began 60 ms before
    // the read returned.
    let dest = MemDest::new();
    let mut session = Session::start(&dest, &StepClock::new());
    session.read(20, 40);
    session.stop();
    let bytes = dest.bytes();
    let (steps, _) = steps(&bytes);
    let read_mono = steps
        .iter()
        .find_map(|s| match s {
            Step::Read { mono_us, .. } => Some(*mono_us),
            _ => None,
        })
        .unwrap();
    let audio_ts = steps
        .iter()
        .find_map(|s| match s {
            Step::Audio(a) => Some(a.device_ts_us),
            _ => None,
        })
        .unwrap();
    assert_eq!(audio_ts, read_mono - 60_000);
    assert_eq!(summary_of(&bytes).segments[0].base_frame, 0);
}

#[test]
fn the_queue_holds_two_seconds_of_periods() {
    assert_eq!(queue_capacity(&granted(16_000, 6, 320)), 100);
    assert_eq!(queue_capacity(&granted(100, 1, 1000)), 1);
}

#[test]
fn the_floor_is_five_seconds_of_capture_and_a_mebibyte() {
    assert_eq!(
        free_space_floor(&granted(16_000, 6, 320)),
        5 * 16_000 * 12 + FLOOR_EXTRA_BYTES
    );
}

#[test]
fn a_file_reports_free_space_and_syncs() {
    let dir = tempfile::tempdir().unwrap();
    let file = create(&dir.path().join("r")).unwrap();
    assert!(file.free_bytes().unwrap() > 0);
    file.sync().unwrap();
}

#[test]
fn a_record_id_is_32_lowercase_hex_digits_and_not_repeated() {
    let a = record_id();
    let b = record_id();
    assert_eq!(a.len(), 32);
    assert!(
        a.chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    );
    assert_ne!(a, b);
}

#[test]
fn a_block_is_queued_dropped_or_refused_as_the_writer_stands() {
    let dest = MemDest::new();
    let mut session = held_writer(&dest);
    for _ in 0..100 {
        assert_eq!(session.read(u64::from(PERIOD), 0), Offered::Queued);
    }
    assert_eq!(session.read(u64::from(PERIOD), 0), Offered::Dropped);
    assert_eq!(session.read(u64::from(PERIOD), 0), Offered::Dropped);
    assert_eq!(session.rec.backlog_gaps(), 1);
    dest.open();
    dest.until_writes(102);
    // The backlog gap goes first, then the block behind it.
    assert_eq!(session.read(u64::from(PERIOD), 0), Offered::Queued);
    assert_eq!(session.queued.len(), 1);
    assert_eq!(session.stop().end, RecordEnd::Ended);

    let dest = MemDest::new();
    dest.0.free.store(1 << 20, Ordering::SeqCst);
    let mut session = Session::start(&dest, &StepClock::new());
    dest.until_writes(2);
    // The writer ended the log at its first free-space reading; a block meets
    // its closed queue once the thread has gone.
    let deadline = Instant::now() + Duration::from_secs(5);
    while session.read(u64::from(PERIOD), 0) != Offered::WriterGone {
        assert!(Instant::now() < deadline, "the writer never went");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(session.rec.writer_ended());
    assert_eq!(session.read(u64::from(PERIOD), 0), Offered::WriterGone);
    let ran = session.stop();
    assert_eq!(ran.failure().0, RecordFailure::DestinationFull);
}

#[test]
fn a_misplaced_gap_ends_the_log_with_write_failed() {
    let dest = MemDest::new();
    let mut session = Session::start(&dest, &StepClock::new());
    session.periods(5);
    session.gap_at(50);
    let ran = session.stop();
    let (reason, detail) = ran.failure();
    assert_eq!(reason, RecordFailure::WriteFailed);
    assert!(
        detail.contains("a loss at index 50 where the stream's position is 100"),
        "{detail}"
    );
    assert!(detail.contains("ends with End{write_failed}"), "{detail}");
    let s = summary_of(&dest.bytes());
    assert!(s.discontinuities.is_empty());
    assert_eq!(end_reason(&s), Some(StreamEndReason::WriteFailed));
    assert_eq!(s.end.as_ref().unwrap().at_frame, 100);
    assert_eq!(s.tail.verdict, "ended");
}

#[test]
fn a_block_of_another_stream_than_the_grant_is_refused() {
    let dest = MemDest::new();
    let mut session = Session::start(&dest, &StepClock::new());
    session.periods(1);
    dest.until_writes(2);
    let before = dest.bytes();
    let bytes = expected_bytes(session.position, u64::from(PERIOD));
    for (rate, format, roles) in [
        (RATE * 2, SampleFormat::S16Le, &ROLES[..]),
        (RATE, SampleFormat::S32Le, &ROLES[..3]),
        (RATE, SampleFormat::S16Le, &ROLES[..3]),
    ] {
        let spec = StreamSpec::new(rate, format, roles).unwrap();
        let block = InputBlock::new(spec, session.position, &bytes).unwrap();
        let read_at = session.clock.pair();
        let refused = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            session.rec.block(&block, 0, read_at, &mut |_| {})
        }));
        let message = *refused.unwrap_err().downcast::<String>().unwrap();
        assert_eq!(
            message,
            format!(
                "a block of {} channels of {format:?} at {rate} Hz offered to a recording of 6 \
                 channels of S16Le at {RATE} Hz",
                roles.len()
            )
        );
    }
    assert_eq!(session.rec.backlog_gaps(), 0);
    session.periods(1);
    let ran = session.stop();
    assert_eq!(ran.end, RecordEnd::Ended);
    let after = dest.bytes();
    assert_eq!(after[..before.len()], before[..]);
    let s = summary_of(&after);
    assert_eq!(s.blocks, Some(2));
    assert!(s.discontinuities.is_empty());
    assert_blocks_are_the_delivered_frames(&after);
}

#[test]
fn a_recording_finished_with_no_end_reports_it_ended_early() {
    let dest = MemDest::new();
    let mut session = Session::start(&dest, &StepClock::new());
    session.periods(3);
    let end = session.rec.finish(None, &mut |_| {});
    assert_eq!(end, RecordEnd::EndedEarly);
    let s = summary_of(&dest.bytes());
    assert_eq!(s.blocks, Some(3));
    assert_eq!(s.end, None);
    assert_eq!(s.tail.verdict, "unterminated");
}

#[test]
fn each_failure_is_named_with_the_legacy_text() {
    let failure = |end: RecordEnd| end.failure().unwrap();
    assert_eq!(RecordEnd::Ended.failure(), None);
    assert_eq!(
        failure(RecordEnd::EndedEarly),
        (
            RecordFailure::WriteFailed,
            "the writer finished before it was handed an end".to_owned()
        )
    );
    assert_eq!(
        failure(RecordEnd::WriteFailed {
            detail: "d".to_owned(),
            end_written: false
        }),
        (
            RecordFailure::WriteFailed,
            "d; the log has no end".to_owned()
        )
    );
    assert_eq!(
        failure(RecordEnd::Stalled {
            bound: Duration::from_millis(5000)
        })
        .1,
        "the writer had not reported 5000 ms after the stream stopped; it may be held on a \
         write or on the sync after its end, so whether the log ends is for its reader to say"
    );
    assert_eq!(
        failure(RecordEnd::Lost),
        (
            RecordFailure::WriteFailed,
            "the writer thread ended without reporting; the log may have no end".to_owned()
        )
    );
}

fn display(path: &Path) -> String {
    path.display().to_string()
}

#[test]
fn an_occupied_destination_is_refused_and_a_free_one_created() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("there");
    std::fs::write(&file, b"kept").unwrap();
    let link = dir.path().join("dangling");
    std::os::unix::fs::symlink(dir.path().join("nowhere"), &link).unwrap();
    for path in [&file, &link] {
        assert_eq!(
            check_absent(path),
            Err(DestinationError::Exists(format!(
                "{} already exists; a capture never writes over a file",
                display(path)
            )))
        );
    }
    assert_eq!(std::fs::read(&file).unwrap(), b"kept");
    assert!(!dir.path().join("nowhere").exists());

    // Under a file the lookup fails with ENOTDIR: whether the path is free
    // cannot be told, so it is refused.
    let under_file = file.join("x");
    match check_absent(&under_file) {
        Err(DestinationError::Create(detail)) => assert!(
            detail.starts_with(&format!(
                "cannot tell whether {} exists: ",
                display(&under_file)
            )),
            "{detail}"
        ),
        other => panic!("{other:?}"),
    }

    // A free name in a directory that is not there: `create` would refuse it.
    let missing_dir = dir.path().join("no-such-dir");
    let in_missing = missing_dir.join("r");
    assert_eq!(
        check_absent(&in_missing),
        Err(DestinationError::Create(format!(
            "cannot create {}: {}: No such file or directory (os error 2)",
            display(&in_missing),
            display(&missing_dir)
        )))
    );

    let free = dir.path().join("free");
    assert_eq!(check_absent(&free), Ok(()));
    create(&free).unwrap();
    assert!(free.exists());
    match create(&file) {
        Err(DestinationError::Exists(detail)) => assert!(
            detail.starts_with(&format!(
                "{} appeared after it was checked: ",
                display(&file)
            )),
            "{detail}"
        ),
        other => panic!("{:?}", other.map(|_| ())),
    }
    let missing = dir.path().join("no-such-dir").join("r");
    match create(&missing) {
        Err(DestinationError::Create(detail)) => assert!(
            detail.starts_with(&format!("creating {} failed: ", display(&missing))),
            "{detail}"
        ),
        other => panic!("{:?}", other.map(|_| ())),
    }
}

/// A directory without write permission: the check refuses a free name in it
/// exactly when `create` does, whatever privileges the test runs with.
#[test]
fn a_free_name_in_a_read_only_directory_is_refused_when_create_would_be() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let ro = dir.path().join("ro");
    std::fs::create_dir(&ro).unwrap();
    std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555)).unwrap();
    let path = ro.join("r");
    let checked = check_absent(&path);
    let created = create(&ro.join("probe")).map(|_| ());
    std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o755)).unwrap();
    match (checked, created) {
        (Ok(()), Ok(())) => {}
        (Err(DestinationError::Create(detail)), Err(DestinationError::Create(_))) => assert_eq!(
            detail,
            format!(
                "cannot create {}: {}: Permission denied (os error 13)",
                display(&path),
                display(&ro)
            )
        ),
        other => panic!("the check and create disagree: {other:?}"),
    }
}

#[test]
fn a_log_file_is_a_destination_a_recorder_ends() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r.framelog");
    let clock = StepClock::new();
    let mut rec = Recorder::start(
        create(&path).unwrap(),
        &recording(),
        clock.pair(),
        clock.for_writer(),
        BOUND,
    )
    .unwrap();
    let bytes = expected_bytes(0, u64::from(PERIOD));
    let spec = StreamSpec::new(RATE, SampleFormat::S16Le, &ROLES).unwrap();
    let block = InputBlock::new(spec, 0, &bytes).unwrap();
    let mut none = |g: &BacklogGap| panic!("{g:?}");
    assert_eq!(
        rec.block(&block, 0, clock.pair(), &mut none),
        Offered::Queued
    );
    let end = StreamEnd {
        reason: StreamEndReason::Stopped,
        at_frame: u64::from(PERIOD),
        at: clock.pair(),
        detail: "told to stop".to_owned(),
    };
    assert_eq!(rec.finish(Some(end), &mut none), RecordEnd::Ended);
    let s = frame_log_file::summarize(&path).unwrap();
    assert_eq!(s.record_id.as_deref(), Some(RECORD_ID));
    assert_eq!(s.frames_delivered, u64::from(PERIOD));
    assert_eq!(s.tail.verdict, "ended");
}
