//! The recorder through its seams: blocks fed as a capture would feed them, a
//! stepped clock, and an in-memory destination that can block, refuse or tear
//! writes, run out of space and fail or hold its sync. Every log is read back
//! with the walker and the summary, and every summary is held to what a
//! continuous capture writes: no audio unsent or resent between segments, no
//! break inside one, and no tail but `ended`, `unterminated` or `torn`.

use std::fmt;
use std::fs::File;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use audio_input::{ChannelRole, ClockPair, DropCause, InputBlock, SampleFormat, StreamSpec};
use frame_log::capture_stream::{Granted, Limits, Recording, Truncate};
use frame_log::{
    BuildSource, Cause, Device, DeviceControl, Epoch, FrameLogReader, Step, Summary, Timebase,
    WriterBuild, WriterInfo, summarize, walk,
};
use frame_log_file::LogFile;
use wire_frames::wide::{FrontEndDropCause, LossCause, StreamEndReason};
use wire_frames::wire::{ChannelSource, EndReason};

use crate::{
    BacklogGap, Clock, Destination, FLOOR_EXTRA_BYTES, Offered, RecordDir, RecordEnd,
    RecordFailure, Recorder, Series, SeriesDir, StreamEnd, epoch_id, free_space_floor, open_series,
    queue_capacity, record_id,
};

pub(super) const RATE: u32 = 1000;
const PERIOD: u32 = 20;
pub(super) const RECORD_ID: &str = "0123456789abcdef0123456789abcdef";
// TODO(quality-stall-bound-rationale-lives-at-a-foreign-call-site): say here
// why this bound is short and which bound a run expecting no stall stops under.
pub(super) const BOUND: Duration = Duration::from_millis(400);
pub(super) static ROLES: [ChannelRole; 6] = [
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
pub(super) struct StepClock {
    mono: Arc<AtomicU64>,
    offset: Arc<AtomicU64>,
}

const MONO_START: u64 = 5_000_000;
const WALL_OFFSET: u64 = 1_794_000_000_000_000;

impl StepClock {
    pub(super) fn new() -> Self {
        StepClock {
            mono: Arc::new(AtomicU64::new(MONO_START)),
            offset: Arc::new(AtomicU64::new(WALL_OFFSET)),
        }
    }

    pub(super) fn pair(&self) -> ClockPair {
        let mono_us = self.mono.fetch_add(1000, Ordering::SeqCst);
        ClockPair {
            mono_us,
            wall_us: mono_us + self.offset.load(Ordering::SeqCst),
        }
    }

    pub(super) fn for_writer(&self) -> impl Clock {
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

pub(super) fn recording() -> Recording {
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
        device_state: None,
        timebase: Timebase {
            stream_key: 7,
            clock_id: 3,
            epoch: Epoch::new(0x0123_4567_89ab_cdef, 1_794_000_000_000_000),
            host_boot_id: "6f0c1d2e-3f40-4162-8384-95a6b7c8d9e0".to_owned(),
        },
    }
}

/// The bytes of frames `first_frame..first_frame + frames` of the fed stream:
/// every byte is its index in the stream modulo 251, so a block's bytes say
/// which frames they are.
pub(super) fn expected_bytes(first_frame: u64, frames: u64) -> Vec<u8> {
    let start = first_frame as usize * FRAME_BYTES;
    (start..start + frames as usize * FRAME_BYTES)
        .map(|i| (i % 251) as u8)
        .collect()
}

/// A directory that lists nothing and whose one file is the destination it
/// was given: a series that never rolls, over an in-memory destination.
struct OneFile(Option<MemDest>);

impl fmt::Display for OneFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("mem:/one")
    }
}

impl SeriesDir for OneFile {
    type File = MemDest;

    fn list(&self) -> io::Result<Vec<(String, Option<u64>)>> {
        Ok(Vec::new())
    }

    fn create(&mut self, _name: &str) -> io::Result<MemDest> {
        self.0
            .take()
            .ok_or_else(|| io::Error::other("scripted: one file only"))
    }

    fn remove(&mut self, _name: &str) -> io::Result<()> {
        Err(io::Error::other("scripted: nothing to remove"))
    }
}

/// Limits no test reaches.
pub(super) fn unreached() -> Limits {
    Limits::new(1 << 40, 1 << 41).unwrap()
}

/// A series whose first and only file is `dest`.
fn one_file(dest: &MemDest, clock: &StepClock) -> Series<OneFile> {
    open_series(
        OneFile(Some(dest.clone())),
        unreached(),
        recording(),
        clock.for_writer(),
        &mut |e| panic!("{e:?}"),
    )
    .unwrap()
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
        let rec = Recorder::start(one_file(dest, clock), clock.pair(), BOUND).unwrap();
        Session {
            rec,
            clock: clock.clone(),
            position: 0,
            queued: Vec::new(),
        }
    }

    /// One read of `frames` with `backlog` frames waiting behind it.
    fn read(&mut self, frames: u64, backlog: u32) -> Offered {
        self.read_with(frames, backlog, None)
    }

    /// As [`Session::read`], the block's front-end drop as given.
    fn read_with(
        &mut self,
        frames: u64,
        backlog: u32,
        front_end_dropped: Option<DropCause>,
    ) -> Offered {
        let bytes = expected_bytes(self.position, frames);
        let spec = StreamSpec::new(RATE, SampleFormat::S16Le, &ROLES).unwrap();
        let block = InputBlock::new(spec, self.position, &bytes).unwrap();
        let read_at = self.clock.pair();
        let queued = &mut self.queued;
        let offered = self
            .rec
            .block(&block, backlog, read_at, front_end_dropped, &mut |g| {
                queued.push(g.clone())
            });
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
        let (end, events) = self.rec.finish(end, &mut |g| queued.push(g.clone()));
        assert!(events.is_empty(), "a series that never rolls: {events:?}");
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
pub(super) fn summary_of(bytes: &[u8]) -> Summary {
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
pub(super) fn assert_blocks_are_the_delivered_frames(bytes: &[u8]) {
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
#[should_panic(expected = "which only a replay states")]
fn a_cause_only_a_replay_states_is_refused() {
    let dest = MemDest::new();
    let mut s = Session::start(&dest, &StepClock::new());
    s.read_with(u64::from(PERIOD), 0, Some(DropCause::CauseNotRecorded));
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
fn a_block_the_front_end_dropped_is_named_with_its_cause_in_its_item_and_one_the_recorder_drops_takes_it()
 {
    let dest = MemDest::new();
    let period = u64::from(PERIOD);
    let mut session = held_writer(&dest);
    session.periods(49);
    assert_eq!(
        session.read_with(period, 0, Some(DropCause::QueueFull)),
        Offered::Queued
    );
    session.periods(50);
    // The queue is full: period 101 is dropped, cause and all.
    assert_eq!(
        session.read_with(period, 0, Some(DropCause::QueueFull)),
        Offered::Dropped
    );
    session.periods(4);
    dest.open();
    dest.until_writes(102);
    // Period 106 follows the backlog gap and is queued with its cause.
    assert_eq!(
        session.read_with(period, 0, Some(DropCause::CatchingUp)),
        Offered::Queued
    );
    let ran = session.stop();
    assert_eq!(ran.end, RecordEnd::Ended);
    let bytes = dest.bytes();
    let s = summary_of(&bytes);
    assert_eq!(
        gaps(&s),
        [(LossCause::WriterBacklog, 2020, Some(5 * period))]
    );
    let losses: Vec<_> = s
        .front_end_losses
        .iter()
        .map(|l| (l.at_frame, l.frames, l.cause))
        .collect();
    assert_eq!(
        losses,
        [
            (50 * period, period, Some(FrontEndDropCause::QueueFull)),
            (106 * period, period, Some(FrontEndDropCause::CatchingUp))
        ]
    );
    assert_eq!(s.frames_delivered, 107 * period);
    assert_eq!(s.frames_recorded + 5 * period, s.frames_delivered);
    // Each loss is the record directly before its audio, with the audio's
    // stamp: one item.
    let (steps, verdict) = steps(&bytes);
    assert_eq!(verdict, "ended");
    let mut named = 0;
    for pair in steps.windows(2) {
        if let Step::FrontEndDropped {
            stamp,
            first_frame,
            frames,
            ..
        } = &pair[0]
        {
            let Step::Audio(a) = &pair[1] else {
                panic!("{:?} follows a front-end drop", pair[1])
            };
            assert_eq!((a.first_frame, a.frames), (*first_frame, *frames));
            assert_eq!(a.stamp, *stamp);
            named += 1;
        }
    }
    assert_eq!(named, 2);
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
    assert_eq!(queue_capacity(&granted(100, 1, 1000)), 2);
}

#[test]
fn a_writer_that_fell_behind_at_the_least_queue_takes_blocks_again() {
    const LONG: u64 = 1500;
    let dest = MemDest::new();
    let clock = StepClock::new();
    let mut held = recording();
    // A period longer than a second of audio: two seconds of periods is one.
    held.granted = granted(RATE, 6, LONG as u32);
    assert_eq!(queue_capacity(&held.granted), 2);
    let series = open_series(
        OneFile(Some(dest.clone())),
        unreached(),
        held,
        clock.for_writer(),
        &mut |e| panic!("{e:?}"),
    )
    .unwrap();
    let mut session = Session {
        rec: Recorder::start(series, clock.pair(), BOUND).unwrap(),
        clock,
        position: 0,
        queued: Vec::new(),
    };
    dest.close();
    assert_eq!(session.read(LONG, 0), Offered::Queued);
    dest.until_blocked();
    // Two places behind the held block, then two blocks dropped.
    assert_eq!(session.read(LONG, 0), Offered::Queued);
    assert_eq!(session.read(LONG, 0), Offered::Queued);
    assert_eq!(session.read(LONG, 0), Offered::Dropped);
    assert_eq!(session.read(LONG, 0), Offered::Dropped);
    dest.open();
    // The header and the three blocks; then, before each offer, everything
    // queued is written: the gap and the block after it, then one block each.
    let mut writes = 4;
    for queued in [2, 1, 1] {
        dest.until_writes(writes);
        assert_eq!(session.read(LONG, 0), Offered::Queued);
        writes += queued;
    }
    let ran = session.stop();
    assert_eq!(ran.end, RecordEnd::Ended);
    assert_eq!(ran.backlog_gaps, 1);
    assert_eq!(ran.queued.len(), 1);
    let bytes = dest.bytes();
    let s = summary_of(&bytes);
    assert_eq!(
        gaps(&s),
        [(LossCause::WriterBacklog, 3 * LONG, Some(2 * LONG))]
    );
    assert_eq!(s.frames_recorded, 6 * LONG);
    assert_blocks_are_the_delivered_frames(&bytes);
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
    let file = LogFile(File::create_new(dir.path().join("r")).unwrap());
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
fn an_epoch_id_is_not_repeated() {
    let ids: Vec<u64> = (0..4).map(|_| epoch_id()).collect();
    for (i, a) in ids.iter().enumerate() {
        assert!(!ids[i + 1..].contains(a), "{ids:x?}");
    }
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
            session.rec.block(&block, 0, read_at, None, &mut |_| {})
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
    let (end, _) = session.rec.finish(None, &mut |_| {});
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
    for end_written in [true, false] {
        let (roll, prune) = if end_written {
            (
                "d; the log ends with End{write_failed}",
                "d; the log ends with End{destination_full}",
            )
        } else {
            ("d; the log has no end", "d; the log has no end")
        };
        assert_eq!(
            failure(RecordEnd::RollFailed {
                detail: "d".to_owned(),
                end_written
            }),
            (RecordFailure::RollFailed, roll.to_owned())
        );
        assert_eq!(
            failure(RecordEnd::PruneFailed {
                detail: "d".to_owned(),
                end_written
            }),
            (RecordFailure::PruneFailed, prune.to_owned())
        );
    }
}

#[test]
fn a_log_file_is_a_destination_a_recorder_ends() {
    let dir = tempfile::tempdir().unwrap();
    let clock = StepClock::new();
    let series = open_series(
        RecordDir::open(dir.path()).unwrap(),
        unreached(),
        recording(),
        clock.for_writer(),
        &mut |e| panic!("{e:?}"),
    )
    .unwrap();
    let path = dir.path().join(series.first_file());
    let mut rec = Recorder::start(series, clock.pair(), BOUND).unwrap();
    let bytes = expected_bytes(0, u64::from(PERIOD));
    let spec = StreamSpec::new(RATE, SampleFormat::S16Le, &ROLES).unwrap();
    let block = InputBlock::new(spec, 0, &bytes).unwrap();
    let mut none = |g: &BacklogGap| panic!("{g:?}");
    assert_eq!(
        rec.block(&block, 0, clock.pair(), None, &mut none),
        Offered::Queued
    );
    let end = StreamEnd {
        reason: StreamEndReason::Stopped,
        at_frame: u64::from(PERIOD),
        at: clock.pair(),
        detail: "told to stop".to_owned(),
    };
    assert_eq!(
        rec.finish(Some(end), &mut none),
        (RecordEnd::Ended, Vec::new())
    );
    let s = frame_log_file::summarize(&path).unwrap();
    assert_eq!(s.record_id.as_deref(), Some(RECORD_ID));
    assert_eq!(s.frames_delivered, u64::from(PERIOD));
    assert_eq!(s.tail.verdict, "ended");
}
