//! A consumer that counts what it is handed and can hold items at a gate,
//! and the counts a [`CountedDir`](crate::CountedDir) keeps of what the
//! recorder's writer has written.

use std::sync::{Arc, Condvar, Mutex};

use block_relay::{Consumer, Handed};

use crate::stream::{Turn, act};

#[derive(Default)]
pub struct PaceState {
    pub open: bool,
    /// While the gate is closed, items are let through it until `events`
    /// reaches this.
    pub admitted: u64,
    /// An item taken from the relay's queue is held at the gate.
    pub waiting: bool,
    /// Blocks handed on.
    pub blocks: u64,
    /// The frames of the blocks handed on.
    pub frames: u64,
    /// Blocks, gaps and losses handed on.
    pub events: u64,
    /// The consumer is handed nothing more: an item it was handed failed, or
    /// it was finished.
    pub ended: bool,
    /// Items, blocks and events, the recorder's writer has written to a
    /// [`CountedDir`](crate::CountedDir)'s files.
    pub written: u64,
    /// Files a [`CountedDir`](crate::CountedDir) has created.
    pub creates: u32,
    /// Files of a [`CountedDir`](crate::CountedDir) not yet dropped.
    pub files_open: u32,
    /// The last open file of a [`CountedDir`](crate::CountedDir) has been
    /// dropped: a roll creates the next file before it drops the last, so
    /// the series writing to it is gone and its writer writes nothing more.
    pub writer_ended: bool,
    /// Bytes written to the file a [`CountedDir`](crate::CountedDir) created
    /// last.
    pub newest_bytes: u64,
    /// A directory over a [`CountedDir`](crate::CountedDir) refused an
    /// operation as its test asked.
    pub refused: bool,
}

/// What a [`Paced`] consumer has been handed, the gate it waits at while
/// closed, and what the recorder's writer has written to a
/// [`CountedDir`](crate::CountedDir); its clones share it. A wait on the
/// consumer's counts also ends once the consumer has ended, by failing an
/// item, by being finished or by a panic on the relay's thread, and a wait
/// on the writer's once the writer has, so a failure reaches the test's
/// assertions instead of holding the run.
#[derive(Clone, Default)]
pub struct Pace(Arc<(Mutex<PaceState>, Condvar)>);

impl Pace {
    /// A pace whose gate is open from the start.
    pub fn open() -> Pace {
        let pace = Pace::default();
        pace.change(|s| s.open = true);
        pace
    }

    pub fn wait_until(&self, done: impl Fn(&PaceState) -> bool) {
        let (state, changed) = &*self.0;
        let mut s = state.lock().unwrap();
        while !done(&s) {
            s = changed.wait(s).unwrap();
        }
    }

    pub fn change(&self, f: impl FnOnce(&mut PaceState)) {
        let (state, changed) = &*self.0;
        f(&mut state.lock().unwrap());
        changed.notify_all();
    }

    /// `f` applied to the current state.
    pub fn read<T>(&self, f: impl FnOnce(&PaceState) -> T) -> T {
        f(&self.0.0.lock().unwrap())
    }

    /// A turn that waits until `blocks` blocks have been handed or the
    /// consumer has ended.
    pub fn handed(&self, blocks: u64) -> Turn {
        let pace = self.clone();
        act(move || pace.wait_until(|s| s.blocks >= blocks || s.ended))
    }

    /// A turn that, the gate closed, lets items through it until `events`
    /// blocks, gaps and losses have been handed, then waits until they have
    /// and the next item is held at the gate: the consumer then takes nothing
    /// from the relay's queue until the gate admits more. The wait also ends
    /// once the consumer has ended.
    pub fn admit_until_held(&self, events: u64) -> Turn {
        let pace = self.clone();
        act(move || {
            pace.change(|s| s.admitted = events);
            pace.wait_until(|s| (s.events >= events && s.waiting) || s.ended);
        })
    }

    /// A turn that waits until the recorder's writer has written `items`
    /// blocks and events to a [`CountedDir`](crate::CountedDir) or has
    /// ended.
    pub fn written(&self, items: u64) -> Turn {
        let pace = self.clone();
        act(move || pace.wait_until(|s| s.written >= items || s.writer_ended))
    }
}

/// A consumer that holds each item, block, gap or loss, at the gate while it
/// is closed and admits none, counts the blocks and events it has handed on,
/// and marks its end.
pub struct Paced<K> {
    pub inner: K,
    pub pace: Pace,
}

impl<K: Consumer> Consumer for Paced<K> {
    type Error = K::Error;

    fn handed(&mut self, handed: Handed<'_>) -> Result<(), K::Error> {
        let frames = match &handed {
            Handed::Block(block) => Some(block.frames() as u64),
            Handed::Gap(_) | Handed::NotTaken(_) => None,
        };
        self.pace.change(|s| s.waiting = true);
        self.pace.wait_until(|s| s.open || s.events < s.admitted);
        self.pace.change(|s| s.waiting = false);
        let result = self.inner.handed(handed);
        self.pace.change(|s| {
            s.events += 1;
            if let Some(frames) = frames {
                s.blocks += 1;
                s.frames += frames;
            }
            s.ended |= result.is_err();
        });
        result
    }

    fn spent(&mut self, frames: u64, spent_us: u64) {
        self.inner.spent(frames, spent_us);
    }

    fn finish(&mut self) -> Result<(), K::Error> {
        let finished = self.inner.finish();
        self.pace.change(|s| s.ended = true);
        finished
    }
}

/// A consumer dropped has ended, whether it was finished, failed an item, or
/// its thread unwound from a panic; the pace's lock is not held while the
/// inner consumer runs, so a panic there leaves it usable.
impl<K> Drop for Paced<K> {
    fn drop(&mut self) {
        self.pace.change(|s| s.ended = true);
    }
}
