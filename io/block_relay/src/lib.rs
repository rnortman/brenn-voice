//! Hands a capture's blocks and gaps to a consumer on a thread of its own,
//! without ever waiting for it, and states which blocks it dropped and why.
//!
//! The capture's thread offers each block and gap to a [`Relay`]. A block is
//! copied once into a bounded queue when the queue has room and nothing is
//! waiting before it; otherwise it is dropped, and the consumer is handed a
//! [`Handed::Dropped`] of exactly that block's frames in its place, in order,
//! with its cause: [`DropCause::QueueFull`] when the queue had no free place,
//! [`DropCause::CatchingUp`] when events before it were still waiting.
//! Neither [`Relay::block`] nor [`Relay::gap`] waits: there is no blocking
//! send, no lock and no sleep on the capture's side. The consumer runs on the
//! thread `block-relay-consumer`, which also reads the monotonic clock either
//! side of each block it hands over.
//!
//! A consumer for which the relay takes no block for `stall_frames` of offered
//! blocks, because it is blocked or does not keep up with the capture, is
//! given up while the capture goes on: the relay ends [`End::Stalled`], answers
//! every later block [`Offered::Ended`] and leaves the thread to itself.
//!
//! An I/O library: it starts a thread and reads the monotonic clock. It
//! allocates per block taken, the copy of the block's bytes.
//!
//! # Catching up
//!
//! Every block dropped and every gap is one small entry in a pending list
//! until the queue takes it. A turn queues as many pending events as the
//! queue has places free and takes the turn's block only if none is then
//! left and a place is still free. Against a consumer that has caught up,
//! the list therefore shrinks by at least `queue_blocks - 1` a turn, and each
//! of those turns' blocks is dropped, [`DropCause::CatchingUp`]: a consumer
//! that fell behind by `k` events loses at most about `k / (queue_blocks - 1)`
//! further blocks before one is taken again. Such a block may have found a
//! free place in the queue; it is dropped to keep the capture's order. A gap
//! the capture reported that finds the queue full is pending too, so the
//! block after it is dropped catching up though no block was dropped before
//! it. With one place the list would never shrink, so the
//! queue has at least [`MIN_QUEUE_BLOCKS`].
//!
//! The stall count is set back to zero only when a block is taken; an event
//! the queue accepts leaves it as it is. While the relay has not ended, no
//! `stall_frames` of offered blocks therefore pass without one of them taken,
//! whether the consumer is held in a call, takes items more slowly than
//! blocks are offered, or keeps pace on loss notices and never lets the
//! pending list empty.
//!
//! The stretch counted runs from the first block dropped to the next block
//! taken, so it holds the call that held the consumer and the catching up
//! after it: a consumer whose call and catching up together reach
//! `stall_frames` is given up. One that is slower than the capture on blocks
//! and quick on loss notices fills the queue, loses a stretch, catches up and
//! has blocks taken again; it is not given up as long as each stretch is
//! under the bound.
//!
//! The stretch can begin, and reach the bound, while the consumer is still
//! being handed blocks the queue took before it. A consumer that works
//! through a full queue more slowly than blocks are offered frees a place
//! now and then, each freed place goes to a pending loss notice, and no block
//! is taken: it is given up while it is handed blocks older than the stretch,
//! none of whose capture would have reached it.
//!
//! The pending list holds at most one entry for each block of
//! `stall_frames`, and the capture's gaps among them: a block is taken only
//! when the list is empty, so every block dropped in the list was dropped
//! since the last block taken.
//!
//! # Clocks
//!
//! Every index and span here is of the capture stream's clock, in the epoch
//! the capturing process is in, as [`InputBlock`] and [`Gap`] state them. The
//! relay adds no index, reads no capture clock and names no stream key or
//! epoch: whoever holds the stream holds them. It assumes the blocks and
//! gaps offered to it are in the capture's own order, and hands them over in
//! that order, a block dropped replaced by a loss of known length over its
//! frames. Times it reads are microseconds of this host's monotonic clock and
//! measure only how long the consumer took.
//!
//! `stall_frames` is a length in frames of the capture stream's clock, counted
//! from the lengths of the blocks dropped since a block was last taken. A
//! gap adds nothing to it. The bound is in capture frames,
//! not host time, because what a stalled consumer costs is capture frames it
//! does not hear; the relay reads no clock to keep it.

use std::collections::VecDeque;
use std::fmt;
use std::io;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError, TrySendError};
use std::thread;
use std::time::{Duration, Instant};

use audio_input::{ChannelRole, DropCause, Gap, InputBlock, SampleFormat, StreamSpec};
use brenn_stage::Span;

#[cfg(test)]
mod tests;

/// The shortest queue a relay runs with, in places, each a block or an
/// event.
///
/// A block is taken only when no event is pending before it. With one place,
/// a turn that finds one event pending puts it in that place, and the block
/// that follows finds the place full before the consumer has taken the
/// event, so it becomes the next pending event: one leaves and one arrives
/// every turn, and a consumer that fell behind once would never be handed a
/// block again, however fast it became. With two or more places the pending
/// list shrinks every turn.
pub const MIN_QUEUE_BLOCKS: usize = 2;

/// How often [`Relay::finish`] retries a full queue.
const HAND_OVER_POLL: Duration = Duration::from_millis(2);

/// The text of [`End::Failed`] when the consumer's thread ended without
/// saying why, which only a panic in the consumer does.
const LOST: &str = "the consumer's thread ended without reporting; the consumer panicked";

/// What the consumer is handed, in the capture's order.
///
/// Indices and spans are of the capture stream's clock in the capturing
/// process's epoch. A [`Dropped`](Self::Dropped) span is exactly the frames
/// of one block the relay dropped: a loss of known length to the consumer,
/// though not to the capture, which delivered them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Handed<'a> {
    /// A block, rebuilt over the relay's copy of its bytes and the spec the
    /// relay was started with.
    Block(InputBlock<'a>),
    /// A gap the capture reported, as reported.
    Gap(Gap),
    /// A block's frames the relay dropped, and why: only
    /// [`DropCause::QueueFull`] or [`DropCause::CatchingUp`].
    Dropped(Span, DropCause),
}

/// The relay's consumer, run on the relay's thread.
pub trait Consumer: Send + 'static {
    type Error: fmt::Display + Send + 'static;

    /// One block, gap or loss, in the capture's order. An error ends the
    /// relay's thread; [`Relay::ended`] then gives its text.
    fn handed(&mut self, handed: Handed<'_>) -> Result<(), Self::Error>;

    /// After each block `handed` took without error: `frames` is the block's
    /// length, a count of the capture's clock; `spent_us` is how long
    /// `handed` took, in microseconds of this host's monotonic clock, read
    /// either side of the call.
    fn spent(&mut self, frames: u64, spent_us: u64);

    /// Once, when the relay is told to stop and everything before the stop
    /// has been handed. Not called once `handed` has failed. An error ends
    /// the relay's thread as one from `handed` does; [`Relay::ended`] then
    /// gives its text.
    fn finish(&mut self) -> Result<(), Self::Error>;
}

/// What became of an offered block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offered {
    /// Its bytes are in the queue.
    Taken,
    /// Dropped, [`DropCause::QueueFull`] or [`DropCause::CatchingUp`]: the
    /// consumer is handed [`Handed::Dropped`] of its frames instead.
    Dropped(DropCause),
    /// The relay's thread has ended; nothing was copied and nothing will
    /// reach the consumer.
    Ended,
}

/// How the relay's thread ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// Told to stop, it handed over everything before the stop and the
    /// consumer's `finish` succeeded.
    Stopped,
    /// The consumer's `handed` or `finish` failed, with its text.
    Failed(String),
    /// The relay took no block for its `stall_frames` of offered
    /// blocks, or [`Relay::finish`]'s bound passed before the thread ended. In
    /// both the thread is left to itself.
    Stalled,
}

impl fmt::Display for End {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stopped => f.write_str("stopped"),
            Self::Failed(detail) => write!(f, "failed: {detail}"),
            Self::Stalled => f.write_str("stalled"),
        }
    }
}

/// What [`Relay::finish`] reports.
///
/// Counts are of blocks and of frames of the capture's clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finished {
    pub end: End,
    /// Every call of [`Relay::block`], whatever it answered.
    pub blocks_offered: u64,
    /// Blocks answered [`Offered::Dropped`] with [`DropCause::QueueFull`].
    pub blocks_dropped_queue_full: u64,
    /// Blocks answered [`Offered::Dropped`] with [`DropCause::CatchingUp`].
    pub blocks_dropped_catching_up: u64,
    /// The frames of every block dropped.
    pub frames_dropped: u64,
}

/// An event waiting to be queued. A block is never here.
enum Pending {
    Gap(Gap),
    Dropped(Span, DropCause),
}

/// What crosses the queue.
enum Item {
    Block { first_frame: u64, bytes: Vec<u8> },
    Pending(Pending),
    Stop,
}

/// The capture's end of a relay.
pub struct Relay {
    rate_hz: u32,
    format: SampleFormat,
    roles: Box<[ChannelRole]>,
    tx: SyncSender<Item>,
    done: Receiver<End>,
    /// Events not yet queued, in order.
    pending: VecDeque<Pending>,
    /// Set once the thread is known to have ended, or has been given up.
    end: Option<End>,
    /// Frames of the capture's clock of blocks dropped, since a block was
    /// last taken, at which the consumer is given up.
    stall_frames: u64,
    /// Frames of blocks dropped since a block was last taken.
    frames_since_taken: u64,
    blocks_offered: u64,
    blocks_dropped_queue_full: u64,
    blocks_dropped_catching_up: u64,
    frames_dropped: u64,
}

impl Relay {
    /// Start the thread `block-relay-consumer`, running `consumer` behind a
    /// queue of `queue_blocks` places, each a block or an event, and giving it
    /// up once no block has been taken for it for `stall_frames` of offered
    /// blocks.
    ///
    /// `rate_hz`, `format` and `roles` are the stream's spec: the rate is the
    /// capture clock's nominal rate, taken to rebuild each block on the
    /// consumer's side. `stall_frames` is a length in frames of the capture's
    /// clock. A spec [`StreamSpec::new`] refuses, a `queue_blocks` below
    /// [`MIN_QUEUE_BLOCKS`] and a `stall_frames` of zero are refused as
    /// [`io::ErrorKind::InvalidInput`] before the thread is started; an
    /// operating system that will not start the thread, with its own error.
    pub fn start<C: Consumer>(
        rate_hz: u32,
        format: SampleFormat,
        roles: &[ChannelRole],
        queue_blocks: usize,
        stall_frames: u64,
        consumer: C,
    ) -> io::Result<Relay> {
        StreamSpec::new(rate_hz, format, roles)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        if queue_blocks < MIN_QUEUE_BLOCKS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("a queue of {queue_blocks} blocks is not at least {MIN_QUEUE_BLOCKS}"),
            ));
        }
        if stall_frames == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a stall bound of 0 frames is not above 0",
            ));
        }
        let roles: Box<[ChannelRole]> = roles.into();
        let (tx, rx) = mpsc::sync_channel(queue_blocks);
        let (done_tx, done) = mpsc::channel();
        let thread_roles = roles.clone();
        thread::Builder::new()
            .name("block-relay-consumer".to_owned())
            .spawn(move || run(consumer, rate_hz, format, &thread_roles, rx, done_tx))?;
        Ok(Relay {
            rate_hz,
            format,
            roles,
            tx,
            done,
            pending: VecDeque::new(),
            end: None,
            stall_frames,
            frames_since_taken: 0,
            blocks_offered: 0,
            blocks_dropped_queue_full: 0,
            blocks_dropped_catching_up: 0,
            frames_dropped: 0,
        })
    }

    /// Offer one block. Every pending event is offered first, in order; the
    /// block's bytes are copied only if none is left pending, and are
    /// [`Offered::Taken`] if the queue takes them. Otherwise it is dropped:
    /// [`DropCause::CatchingUp`] when an event was still pending, without
    /// being copied; [`DropCause::QueueFull`] when the queue refused it. The
    /// consumer will be handed [`Handed::Dropped`] of exactly the block's
    /// frames, at its own indices of the capture's clock, with that cause,
    /// after every event before it. Never waits.
    ///
    /// A block dropped adds its length to the frames dropped since a block
    /// was last taken; the one that brings them to `stall_frames` is answered
    /// [`Offered::Dropped`] and gives the consumer up: the relay ends [`End::Stalled`], drops what is pending and answers
    /// every later block [`Offered::Ended`].
    ///
    /// # Panics
    ///
    /// If the block's rate, format or roles are not the relay's. Nothing
    /// changes first.
    pub fn block(&mut self, block: &InputBlock<'_>) -> Offered {
        let spec = block.spec();
        assert!(
            spec.rate_hz() == self.rate_hz
                && spec.format() == self.format
                && spec.roles() == &*self.roles,
            "a block of {:?} at {} Hz with roles {:?} offered to a relay of {:?} at {} Hz with \
             roles {:?}",
            spec.format(),
            spec.rate_hz(),
            spec.roles(),
            self.format,
            self.rate_hz,
            self.roles
        );
        self.blocks_offered += 1;
        self.queue_pending();
        if self.ended().is_some() {
            return Offered::Ended;
        }
        let cause = if self.pending.is_empty() {
            let item = Item::Block {
                first_frame: block.first_frame(),
                bytes: block.bytes().to_vec(),
            };
            match self.tx.try_send(item) {
                Ok(()) => {
                    self.frames_since_taken = 0;
                    return Offered::Taken;
                }
                Err(TrySendError::Full(_)) => DropCause::QueueFull,
                Err(TrySendError::Disconnected(_)) => {
                    self.thread_gone();
                    return Offered::Ended;
                }
            }
        } else {
            DropCause::CatchingUp
        };
        let span = Span::new(block.first_frame(), block.end_frame())
            .expect("a block's end is not before its start");
        if cause == DropCause::QueueFull {
            self.blocks_dropped_queue_full += 1;
        } else {
            self.blocks_dropped_catching_up += 1;
        }
        self.frames_dropped += span.len();
        self.pending.push_back(Pending::Dropped(span, cause));
        self.frames_since_taken = self.frames_since_taken.saturating_add(span.len());
        if self.frames_since_taken >= self.stall_frames {
            self.set_end(End::Stalled);
        }
        Offered::Dropped(cause)
    }

    /// The `stall_frames` the relay was started with, frames of the
    /// capture's clock.
    pub fn stall_frames(&self) -> u64 {
        self.stall_frames
    }

    /// Offer a gap the capture reported, behind every pending event. Never
    /// waits. Does nothing once the thread has ended.
    pub fn gap(&mut self, gap: &Gap) {
        if self.ended().is_some() {
            return;
        }
        self.pending.push_back(Pending::Gap(*gap));
        self.queue_pending();
    }

    /// How the thread ended, or [`End::Stalled`] once the consumer has been
    /// given up; `None` while it runs. Never waits.
    pub fn ended(&mut self) -> Option<&End> {
        if self.end.is_none() {
            match self.done.try_recv() {
                Ok(end) => self.set_end(end),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.set_end(End::Failed(LOST.to_owned())),
            }
        }
        self.end.as_ref()
    }

    /// Hand over every pending event, retrying a full queue, then tell the
    /// thread to stop and wait for it to end; all within `bound` from now,
    /// which is time of this host's monotonic clock. Call it once nothing
    /// more will be offered. [`End::Stalled`] when the bound passes first;
    /// the thread is then left to itself. A relay already ended, its consumer
    /// given up included, returns at once with that end.
    pub fn finish(mut self, bound: Duration) -> Finished {
        let deadline = Instant::now() + bound;
        let end = self.hand_over_and_wait(deadline);
        Finished {
            end,
            blocks_offered: self.blocks_offered,
            blocks_dropped_queue_full: self.blocks_dropped_queue_full,
            blocks_dropped_catching_up: self.blocks_dropped_catching_up,
            frames_dropped: self.frames_dropped,
        }
    }

    fn hand_over_and_wait(&mut self, deadline: Instant) -> End {
        loop {
            self.queue_pending();
            if let Some(end) = self.ended() {
                return end.clone();
            }
            if self.pending.is_empty() {
                break;
            }
            if Instant::now() >= deadline {
                return End::Stalled;
            }
            thread::sleep(HAND_OVER_POLL);
        }
        let mut stop = Item::Stop;
        loop {
            match self.tx.try_send(stop) {
                Ok(()) => break,
                Err(TrySendError::Full(item)) => stop = item,
                Err(TrySendError::Disconnected(_)) => {
                    self.thread_gone();
                    break;
                }
            }
            if Instant::now() >= deadline {
                return End::Stalled;
            }
            thread::sleep(HAND_OVER_POLL);
        }
        if let Some(end) = &self.end {
            return end.clone();
        }
        match self
            .done
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            Ok(end) => end,
            Err(mpsc::RecvTimeoutError::Timeout) => End::Stalled,
            Err(mpsc::RecvTimeoutError::Disconnected) => End::Failed(LOST.to_owned()),
        }
    }

    /// Queue the pending events in order, as far as the queue takes them.
    fn queue_pending(&mut self) {
        while let Some(event) = self.pending.pop_front() {
            match self.tx.try_send(Item::Pending(event)) {
                Ok(()) => {}
                Err(TrySendError::Full(Item::Pending(event))) => {
                    self.pending.push_front(event);
                    return;
                }
                Err(TrySendError::Full(_)) => unreachable!("the item sent was an event"),
                Err(TrySendError::Disconnected(_)) => {
                    self.thread_gone();
                    return;
                }
            }
        }
    }

    /// The queue's receiver is gone, so the thread has ended and has said
    /// how, or panicked.
    fn thread_gone(&mut self) {
        if self.end.is_none() {
            let end = self
                .done
                .try_recv()
                .unwrap_or_else(|_| End::Failed(LOST.to_owned()));
            self.set_end(end);
        }
    }

    /// Nothing pending will be handed over once the thread has ended.
    fn set_end(&mut self, end: End) {
        self.end = Some(end);
        self.pending = VecDeque::new();
    }
}

/// The relay's thread: hand each item to the consumer until told to stop,
/// the consumer fails, or the relay is dropped.
fn run<C: Consumer>(
    mut consumer: C,
    rate_hz: u32,
    format: SampleFormat,
    roles: &[ChannelRole],
    rx: Receiver<Item>,
    done: Sender<End>,
) {
    let spec = StreamSpec::new(rate_hz, format, roles).expect("the spec was checked at start");
    while let Ok(item) = rx.recv() {
        let handed = match item {
            Item::Block { first_frame, bytes } => {
                let block = InputBlock::new(spec, first_frame, &bytes)
                    .expect("a block's bytes, copied whole, of the relay's spec");
                let frames = block.frames() as u64;
                let before = Instant::now();
                let handed = consumer.handed(Handed::Block(block));
                if handed.is_ok() {
                    let spent_us = u64::try_from(before.elapsed().as_micros()).unwrap_or(u64::MAX);
                    consumer.spent(frames, spent_us);
                }
                handed
            }
            Item::Pending(Pending::Gap(gap)) => consumer.handed(Handed::Gap(gap)),
            Item::Pending(Pending::Dropped(span, cause)) => {
                consumer.handed(Handed::Dropped(span, cause))
            }
            Item::Stop => {
                let end = match consumer.finish() {
                    Ok(()) => End::Stopped,
                    Err(e) => End::Failed(e.to_string()),
                };
                let _ = done.send(end);
                return;
            }
        };
        if let Err(e) = handed {
            let _ = done.send(End::Failed(e.to_string()));
            return;
        }
    }
}
