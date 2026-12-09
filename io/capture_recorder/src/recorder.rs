//! The recorder: the caller's side of the queue, and the writer thread on the
//! other.

use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError};
use std::thread;
use std::time::{Duration, Instant};

use audio_input::{ClockPair, DropCause, InputBlock};
use frame_log::HostMicros;
use frame_log::capture_stream::{Block, End, Event, Gap, Granted, OpenError};
use wire_frames::wide::{FrontEndDropCause, LossCause, StreamEndReason};

use crate::series::{RollError, Series, SeriesDir, SeriesEvent, SeriesWriter};
use crate::{Destination, free_space_floor, queue_capacity};

/// How often the writer reads the destination's free space.
const FREE_SPACE_INTERVAL: Duration = Duration::from_secs(1);

/// How often the ending hand-over retries a full queue.
const HAND_OVER_POLL: Duration = Duration::from_millis(2);

const BACKLOG_DETAIL: &str = "the destination was not taking blocks fast enough; the device \
    delivered these frames and they were dropped before reaching the log";

/// Why a recording could not start. Either way no log with a header exists.
#[derive(Debug)]
pub enum StartError {
    /// The grant or the layout is one a hello cannot state; nothing was
    /// written.
    Params(String),
    /// Writing the log's header failed, or the header was refused.
    Destination(String),
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Params(detail) | Self::Destination(detail) => f.write_str(detail),
        }
    }
}

impl std::error::Error for StartError {}

/// Blocks the queue did not take: delivered by the source, dropped before the
/// log. Handed to the caller once, when the gap enters the queue and its
/// length is final.
///
/// A loss of known length and not a break: the index skips `frames` and
/// still tracks time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BacklogGap {
    /// A frame index of the capture clock in the recording's epoch.
    pub at_frame: u64,
    /// A count of frames of that clock.
    pub frames: u64,
    /// When its first block was read, on this host's clocks.
    pub at: ClockPair,
    pub detail: &'static str,
}

/// The end the caller hands the recorder: why the stream ended, at which
/// index, and when. `at_frame` is a frame index of the capture clock in the
/// recording's epoch; `at` is this host's pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamEnd {
    pub reason: StreamEndReason,
    pub at_frame: u64,
    pub at: ClockPair,
    pub detail: String,
}

/// What became of a block offered to the recorder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offered {
    /// In the queue: the log will hold it, if the writer writes it.
    Queued,
    /// Its frames are in a `writer_backlog` gap, a loss of known length.
    Dropped,
    /// The writer ended the log; the block is in neither.
    WriterGone,
}

/// How a recording ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordEnd {
    /// The end handed over is written and the log synced.
    Ended,
    /// The queue was closed with no end handed over: the writer wrote what
    /// it held and stopped, and the log has no end.
    EndedEarly,
    /// Free space fell under the floor; `End{destination_full}` was written.
    DestinationFull { detail: String },
    /// A write, a free-space reading or the log's cut-back failed, or an item
    /// was refused. The log was cut back to its last whole item and one
    /// attempt made to end it with `End{write_failed}`.
    WriteFailed { detail: String, end_written: bool },
    /// The end handed over was written, and syncing the log then failed.
    SyncFailed { detail: String },
    /// The next file of the series could not be created or given its head;
    /// one attempt was made to end the current file with `End{write_failed}`.
    RollFailed { detail: String, end_written: bool },
    /// A recording the budget asked to delete at a roll could not be deleted;
    /// one attempt was made to end the current file with
    /// `End{destination_full}`.
    PruneFailed { detail: String, end_written: bool },
    /// The writer had not reported within the stop bound.
    Stalled { bound: Duration },
    /// The writer thread ended without reporting.
    Lost,
}

/// Why a recording failed, as a capture's terminal line names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordFailure {
    DestinationFull,
    WriteFailed,
    WriteStalled,
    RollFailed,
    PruneFailed,
}

/// `detail`, and whether the log ends with `End{<end>}`.
fn with_end(detail: &str, end: StreamEndReason, end_written: bool) -> String {
    if end_written {
        format!("{detail}; the log ends with End{{{}}}", end.name())
    } else {
        format!("{detail}; the log has no end")
    }
}

impl RecordEnd {
    /// The failure and its detail; `None` for a recording that ended as told.
    pub fn failure(&self) -> Option<(RecordFailure, String)> {
        Some(match self {
            Self::Ended => return None,
            Self::EndedEarly => (
                RecordFailure::WriteFailed,
                "the writer finished before it was handed an end".to_owned(),
            ),
            Self::DestinationFull { detail } => (
                RecordFailure::DestinationFull,
                format!("{detail}; the log ends with End{{destination_full}}"),
            ),
            Self::WriteFailed {
                detail,
                end_written,
            } => (
                RecordFailure::WriteFailed,
                with_end(detail, StreamEndReason::WriteFailed, *end_written),
            ),
            Self::RollFailed {
                detail,
                end_written,
            } => (
                RecordFailure::RollFailed,
                with_end(detail, StreamEndReason::WriteFailed, *end_written),
            ),
            Self::PruneFailed {
                detail,
                end_written,
            } => (
                RecordFailure::PruneFailed,
                with_end(detail, StreamEndReason::DestinationFull, *end_written),
            ),
            Self::SyncFailed { detail } => (
                RecordFailure::WriteFailed,
                format!(
                    "{detail}; the log holds its end, which may not have reached the storage \
                     device"
                ),
            ),
            Self::Stalled { bound } => (
                RecordFailure::WriteStalled,
                format!(
                    "the writer had not reported {} ms after the stream stopped; it may be \
                     held on a write or on the sync after its end, so whether the log ends \
                     is for its reader to say",
                    bound.as_millis()
                ),
            ),
            Self::Lost => (
                RecordFailure::WriteFailed,
                "the writer thread ended without reporting; the log may have no end".to_owned(),
            ),
        })
    }
}

/// What the caller hands the writer.
enum Item {
    Block(Block),
    Event { mono_us: u64, event: Event },
}

/// A recording in progress: the caller's end of the queue.
pub struct Recorder {
    /// The stream the log's header states; every block must be of it.
    granted: Granted,
    tx: SyncSender<Item>,
    done: Receiver<RecordEnd>,
    /// What the writer did to the series' directory, in order.
    series: Receiver<SeriesEvent>,
    /// Events not yet queued, in order. A block is never here: a block that
    /// finds the queue full, or this list non-empty, is dropped into the
    /// `writer_backlog` gap at its tail. Every `writer_backlog` gap here is
    /// one `drop_block` made: `loss_cause` maps no source cause to
    /// `writer_backlog`, so `drop_block` and `queue_pending` know the
    /// recorder's own gaps by that cause.
    pending: VecDeque<Item>,
    /// A send found the writer gone: it ended the log itself.
    writer_gone: bool,
    backlog_gaps: u64,
    stop_bound: Duration,
}

impl Recorder {
    /// Write the head of `series`' first file, with `started_at` as the
    /// stream's start pair, and start the writer thread, which rolls the
    /// series from file to file. `stop_bound` is
    /// [`STOP_BOUND`](crate::STOP_BOUND) outside tests.
    ///
    /// # Panics
    ///
    /// If the operating system refuses to start a thread.
    pub fn start<S: SeriesDir>(
        series: Series<S>,
        started_at: ClockPair,
        stop_bound: Duration,
    ) -> Result<Recorder, StartError> {
        let granted = series.recording().granted.clone();
        let sw = series.start(started_at).map_err(|e| match e {
            OpenError::Params(detail) => StartError::Params(detail),
            OpenError::Write(e) => {
                StartError::Destination(format!("writing the log's header failed: {e}"))
            }
        })?;
        let (tx, rx) = mpsc::sync_channel(queue_capacity(&granted));
        let (done_tx, done) = mpsc::channel();
        let (events, series) = mpsc::channel();
        let writer = Writer {
            sw,
            floor: free_space_floor(&granted),
            events,
        };
        thread::Builder::new()
            .name("capture-recorder-writer".to_owned())
            .spawn(move || writer.run(rx, done_tx))
            .expect("the OS refused to start the writer thread");
        Ok(Recorder {
            granted,
            tx,
            done,
            series,
            pending: VecDeque::new(),
            writer_gone: false,
            backlog_gaps: 0,
            stop_bound,
        })
    }

    /// Offer one block, read at `read_at` with `backlog_frames` waiting behind
    /// it. Its bytes are copied only if the queue may take it. `queued` is
    /// handed each `writer_backlog` gap as it enters the queue.
    ///
    /// The block's own `first_frame` is its index; `read_at` is the pair read
    /// after it.
    ///
    /// `front_end_dropped` says why the capturing process's front end dropped
    /// this block, if it did: every one of its frames, at its own indices of
    /// the capture clock in the recording's epoch. The record then names the
    /// block and the cause in the same item as its audio; it is not a loss of
    /// the record and moves no position. A process with no front end passes
    /// `None`. A block the recorder drops takes the cause with it.
    ///
    /// # Panics
    ///
    /// If the block's rate, sample format or channel count is not the
    /// recording's grant, which its log's header states, or if
    /// `front_end_dropped` is a cause only a replay states. Nothing changes
    /// first.
    pub fn block(
        &mut self,
        block: &InputBlock<'_>,
        backlog_frames: u32,
        read_at: ClockPair,
        front_end_dropped: Option<DropCause>,
        queued: &mut dyn FnMut(&BacklogGap),
    ) -> Offered {
        let spec = block.spec();
        let g = &self.granted;
        assert!(
            spec.rate_hz() == g.rate_hz
                && spec.format() == g.sample_format
                && spec.channels() == g.channels as usize,
            "a block of {} channels of {:?} at {} Hz offered to a recording of {} channels of \
             {:?} at {} Hz",
            spec.channels(),
            spec.format(),
            spec.rate_hz(),
            g.channels,
            g.sample_format,
            g.rate_hz
        );
        let front_end_dropped = front_end_dropped.map(drop_cause);
        self.queue_pending(queued);
        if self.writer_gone {
            return Offered::WriterGone;
        }
        if self.pending.is_empty() {
            let item = Item::Block(Block {
                mono_us: read_at.mono_us,
                wall_us: HostMicros(read_at.wall_us),
                first_frame: block.first_frame(),
                backlog_frames,
                pcm: block.bytes().to_vec(),
                front_end_dropped,
            });
            match self.tx.try_send(item) {
                Ok(()) => return Offered::Queued,
                Err(TrySendError::Full(_)) => {}
                Err(TrySendError::Disconnected(_)) => {
                    self.writer_gone = true;
                    return Offered::WriterGone;
                }
            }
        }
        self.drop_block(block.first_frame(), block.frames() as u64, read_at);
        Offered::Dropped
    }

    /// The block's frames join the `writer_backlog` gap at the tail of the
    /// pending list when they follow it, or start a new one there.
    fn drop_block(&mut self, first_frame: u64, frames: u64, read_at: ClockPair) {
        if let Some(Item::Event {
            event:
                Event::Gap(Gap {
                    cause: LossCause::WriterBacklog,
                    at_frame,
                    frames: Some(n),
                    ..
                }),
            ..
        }) = self.pending.back_mut()
            && at_frame.checked_add(*n) == Some(first_frame)
        {
            *n += frames;
            return;
        }
        self.backlog_gaps += 1;
        self.pending.push_back(Item::Event {
            mono_us: read_at.mono_us,
            event: Event::Gap(Gap {
                cause: LossCause::WriterBacklog,
                at_frame: first_frame,
                frames: Some(frames),
                wall_us: HostMicros(read_at.wall_us),
                detail: BACKLOG_DETAIL.to_owned(),
            }),
        });
    }

    /// A gap the source reported, at `at`, with the source's own `detail`.
    /// It is queued behind every pending event, and recorded as reported: a
    /// break of the capture clock when its length is `None`.
    pub fn gap(
        &mut self,
        gap: &audio_input::Gap,
        detail: &str,
        at: ClockPair,
        queued: &mut dyn FnMut(&BacklogGap),
    ) {
        self.pending.push_back(Item::Event {
            mono_us: at.mono_us,
            event: Event::Gap(Gap {
                cause: loss_cause(gap.cause),
                at_frame: gap.at_frame,
                frames: gap.frames,
                wall_us: HostMicros(at.wall_us),
                detail: detail.to_owned(),
            }),
        });
        self.queue_pending(queued);
    }

    /// The writer has ended the log itself; nothing more will reach it.
    pub fn writer_ended(&self) -> bool {
        self.writer_gone
    }

    /// `writer_backlog` gaps made so far, queued or not: losses of known
    /// length, no break among them.
    pub fn backlog_gaps(&self) -> u64 {
        self.backlog_gaps
    }

    /// Hand `each` every roll and deletion the writer has made since the last
    /// call, in order.
    pub fn series_events(&mut self, each: &mut dyn FnMut(&SeriesEvent)) {
        while let Ok(event) = self.series.try_recv() {
            each(&event);
        }
    }

    /// Hand over every pending event and `end`, if given one, retrying a full
    /// queue, then wait for the writer's report; both within the stop bound
    /// from now. Call it once the stream is stopped. With no end, a writer
    /// that has not ended the log itself reports `EndedEarly`. Returns the
    /// report and every roll and deletion not yet drained, in order, the last
    /// items' among them.
    pub fn finish(
        self,
        end: Option<StreamEnd>,
        queued: &mut dyn FnMut(&BacklogGap),
    ) -> (RecordEnd, Vec<SeriesEvent>) {
        let (ended, series) = self.hand_over_and_wait(end, queued);
        (ended, series.try_iter().collect())
    }

    /// [`Self::finish`]'s hand-over and wait; also gives back the series'
    /// events.
    fn hand_over_and_wait(
        mut self,
        end: Option<StreamEnd>,
        queued: &mut dyn FnMut(&BacklogGap),
    ) -> (RecordEnd, Receiver<SeriesEvent>) {
        let deadline = Instant::now() + self.stop_bound;
        if let Some(end) = end {
            self.pending.push_back(Item::Event {
                mono_us: end.at.mono_us,
                event: Event::End(End {
                    reason: end.reason,
                    at_frame: end.at_frame,
                    wall_us: HostMicros(end.at.wall_us),
                    detail: end.detail,
                }),
            });
        }
        // The stream is no longer read, so waiting on the queue costs no
        // capture period: the pending list is handed over, never dropped.
        loop {
            self.queue_pending(queued);
            if self.pending.is_empty() || self.writer_gone || Instant::now() >= deadline {
                break;
            }
            thread::sleep(HAND_OVER_POLL);
        }
        if !(self.pending.is_empty() || self.writer_gone) {
            let stalled = RecordEnd::Stalled {
                bound: self.stop_bound,
            };
            return (stalled, self.series);
        }
        // The writer drains what is queued, then sees the queue closed.
        drop(self.tx);
        let ended = match self
            .done
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            Ok(end) => end,
            Err(RecvTimeoutError::Timeout) => RecordEnd::Stalled {
                bound: self.stop_bound,
            },
            Err(RecvTimeoutError::Disconnected) => RecordEnd::Lost,
        };
        (ended, self.series)
    }

    /// Queue the pending events in order, as far as the queue takes them.
    fn queue_pending(&mut self, queued: &mut dyn FnMut(&BacklogGap)) {
        while let Some(item) = self.pending.pop_front() {
            let backlog = match &item {
                Item::Event {
                    mono_us,
                    event:
                        Event::Gap(Gap {
                            cause: LossCause::WriterBacklog,
                            at_frame,
                            frames: Some(frames),
                            wall_us,
                            ..
                        }),
                } => Some(BacklogGap {
                    at_frame: *at_frame,
                    frames: *frames,
                    at: ClockPair {
                        mono_us: *mono_us,
                        wall_us: wall_us.0,
                    },
                    detail: BACKLOG_DETAIL,
                }),
                _ => None,
            };
            match self.tx.try_send(item) {
                Ok(()) => {
                    if let Some(gap) = backlog {
                        queued(&gap);
                    }
                }
                Err(TrySendError::Full(item)) => {
                    self.pending.push_front(item);
                    return;
                }
                Err(TrySendError::Disconnected(item)) => {
                    self.pending.push_front(item);
                    self.writer_gone = true;
                    return;
                }
            }
        }
    }
}

/// The source's cause, as the log names it. It never yields
/// `writer_backlog`: that cause is the recorder's own.
fn loss_cause(cause: audio_input::LossCause) -> LossCause {
    match cause {
        audio_input::LossCause::Overrun => LossCause::Overrun,
        audio_input::LossCause::Suspend => LossCause::Suspend,
        audio_input::LossCause::TransferError => LossCause::TransferError,
    }
}

/// A live front end's cause, as the log names it.
///
/// # Panics
///
/// On [`DropCause::CauseNotRecorded`] or [`DropCause::ByRecorder`], which
/// only a replay states and no capturing process hands a recorder.
fn drop_cause(cause: DropCause) -> FrontEndDropCause {
    match cause {
        DropCause::QueueFull => FrontEndDropCause::QueueFull,
        DropCause::CatchingUp => FrontEndDropCause::CatchingUp,
        DropCause::CauseNotRecorded | DropCause::ByRecorder => {
            panic!("a recorder was handed {cause}, which only a replay states")
        }
    }
}

/// The writer thread: writes each item through the series' frame writer, and
/// rolls the series to its next file after an item that leaves the current
/// one due to close.
struct Writer<S: SeriesDir> {
    sw: SeriesWriter<S>,
    floor: u64,
    events: Sender<SeriesEvent>,
}

impl<S: SeriesDir> Writer<S> {
    /// Write until the log ends or the queue closes, then report how.
    fn run(mut self, rx: Receiver<Item>, done: Sender<RecordEnd>) {
        let end = self.write(rx);
        // The caller may have stopped listening (a stalled stop); there is no
        // one left to tell.
        let _ = done.send(end);
    }

    fn write(&mut self, rx: Receiver<Item>) -> RecordEnd {
        let mut checked: Option<Instant> = None;
        loop {
            if checked.is_none_or(|t| t.elapsed() >= FREE_SPACE_INTERVAL) {
                checked = Some(Instant::now());
                match self.sw.writer_ref().get_ref().free_bytes() {
                    Ok(free) if free < self.floor => return self.end_full(free, rx),
                    Ok(_) => {}
                    Err(e) => {
                        return self.fail(
                            format!("reading the destination's free space failed: {e}"),
                            rx,
                        );
                    }
                }
            }
            let item = match rx.recv_timeout(FREE_SPACE_INTERVAL) {
                Ok(item) => item,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return RecordEnd::EndedEarly,
            };
            match item {
                Item::Block(block) => {
                    if let Err(e) = self.sw.writer().block(block) {
                        return self.fail(format!("writing a block failed: {e}"), rx);
                    }
                }
                Item::Event { mono_us, event } => {
                    let is_end = matches!(event, Event::End(_));
                    if let Err(e) = self.sw.writer().event(mono_us, event) {
                        return self.fail(format!("writing an event failed: {e}"), rx);
                    }
                    if is_end {
                        return match self.close_and_sync(rx) {
                            Ok(()) => RecordEnd::Ended,
                            Err(e) => RecordEnd::SyncFailed {
                                detail: format!("syncing the log failed: {e}"),
                            },
                        };
                    }
                }
            }
            if self.sw.roll_due()
                && let Err(e) = self.roll()
            {
                return self.roll_failed(e, rx);
            }
        }
    }

    /// Roll the series to its next file, sending each deletion and the roll
    /// to the caller as they happen.
    fn roll(&mut self) -> Result<(), RollError> {
        let events = &self.events;
        self.sw.roll(&mut |event| {
            // A caller that stopped listening (a stalled stop) has no use for
            // it; the directory holds what happened.
            let _ = events.send(event.clone());
        })
    }

    /// End the current file as the failed roll calls for: a failed sync is a
    /// failed write, a failed deletion `End{destination_full}`, and a next
    /// file that could not be made `End{write_failed}`.
    fn roll_failed(&mut self, error: RollError, rx: Receiver<Item>) -> RecordEnd {
        match error {
            RollError::Sync(detail) => self.fail(detail, rx),
            RollError::Prune(detail) => {
                let (detail, end_written) =
                    self.end_after_failure(StreamEndReason::DestinationFull, detail, rx);
                RecordEnd::PruneFailed {
                    detail,
                    end_written,
                }
            }
            RollError::Roll(detail) => {
                let (detail, end_written) =
                    self.end_after_failure(StreamEndReason::WriteFailed, detail, rx);
                RecordEnd::RollFailed {
                    detail,
                    end_written,
                }
            }
        }
    }

    /// Close the queue, so that the caller's next offer finds the writer gone,
    /// then sync the log, whose end is written.
    fn close_and_sync(&mut self, rx: Receiver<Item>) -> io::Result<()> {
        drop(rx);
        self.sw.writer_ref().get_ref().sync()
    }

    fn end_full(&mut self, free: u64, rx: Receiver<Item>) -> RecordEnd {
        let detail = format!(
            "{free} bytes free on the destination, under the floor of {} bytes",
            self.floor
        );
        let pair = self.sw.now();
        let end = Event::End(End {
            reason: StreamEndReason::DestinationFull,
            at_frame: self.sw.writer_ref().position(),
            wall_us: HostMicros(pair.wall_us),
            detail: detail.clone(),
        });
        if let Err(e) = self.sw.writer().event(pair.mono_us, end) {
            return self.fail(format!("writing the destination_full end failed: {e}"), rx);
        }
        let detail = match self.close_and_sync(rx) {
            Ok(()) => detail,
            Err(e) => format!("{detail}; syncing the log after its end failed: {e}"),
        };
        RecordEnd::DestinationFull { detail }
    }

    /// Cut the log back to its last whole item and make one attempt to end it
    /// with `write_failed`.
    fn fail(&mut self, detail: String, rx: Receiver<Item>) -> RecordEnd {
        let (detail, end_written) =
            self.end_after_failure(StreamEndReason::WriteFailed, detail, rx);
        RecordEnd::WriteFailed {
            detail,
            end_written,
        }
    }

    /// Cut the log back to its last whole item and make one attempt to end it
    /// with `reason`, then sync it. Returns the detail, with what else failed,
    /// and whether the end was written.
    fn end_after_failure(
        &mut self,
        reason: StreamEndReason,
        detail: String,
        rx: Receiver<Item>,
    ) -> (String, bool) {
        if let Err(e) = self.sw.writer().truncate_to_last_item() {
            return (format!("{detail}; cutting the log back failed: {e}"), false);
        }
        let pair = self.sw.now();
        let end = Event::End(End {
            reason,
            at_frame: self.sw.writer_ref().position(),
            wall_us: HostMicros(pair.wall_us),
            detail: detail.clone(),
        });
        match self.sw.writer().event(pair.mono_us, end) {
            Ok(()) => match self.close_and_sync(rx) {
                Ok(()) => (detail, true),
                Err(e) => (
                    format!("{detail}; syncing the log after its end failed: {e}"),
                    true,
                ),
            },
            Err(e) => (
                format!("{detail}; writing the {} end failed: {e}", reason.name()),
                false,
            ),
        }
    }
}
