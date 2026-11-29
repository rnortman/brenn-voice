//! A whole play allocates nothing: a play of a thousand periods through a
//! seam that takes short writes, underruns and drains is counted by a global
//! allocator that counts the measuring thread's allocations.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use audio_output::{Drained, FramesOut, Play, PlayTurn, PlaybackFault, expand_mono_to_stereo};

struct Counting;

thread_local! {
    static MEASURING: Cell<bool> = const { Cell::new(false) };
    static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

fn count() {
    // A thread being torn down has no thread-locals left; it is not measured.
    let _ = MEASURING.try_with(|m| {
        if m.get() {
            ALLOCATIONS.with(|a| a.set(a.get() + 1));
        }
    });
}

// SAFETY: every call is passed to the system allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count();
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count();
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

const PERIOD: usize = 320;

/// Takes at most a period per write, underruns every 97th write, and plays a
/// drain out over three calls. Holds only counters.
struct Paced {
    writes: usize,
    taken: usize,
    drains: usize,
}

impl FramesOut for Paced {
    fn write_frames(&mut self, samples: &[i16]) -> Result<usize, PlaybackFault> {
        self.writes += 1;
        if self.writes.is_multiple_of(97) {
            return Err(PlaybackFault::Underrun);
        }
        let n = (samples.len() / 2).min(PERIOD);
        self.taken += n;
        Ok(n)
    }

    fn drain(&mut self) -> Result<Drained, PlaybackFault> {
        self.drains += 1;
        Ok(if self.drains < 3 {
            Drained::Playing
        } else {
            Drained::Idle
        })
    }

    fn stop(&mut self) -> Result<(), PlaybackFault> {
        Ok(())
    }
}

#[test]
fn a_whole_play_allocates_nothing() {
    let mono: Vec<i16> = (0..1000 * PERIOD).map(|i| (i % 30_000) as i16).collect();
    let mut stereo = vec![0i16; mono.len() * 2];
    let mut out = Paced {
        writes: 0,
        taken: 0,
        drains: 0,
    };

    MEASURING.with(|m| m.set(true));
    expand_mono_to_stereo(&mono, &mut stereo);
    let mut play = Play::new(&stereo, 2).unwrap();
    while play.turn(&mut out).unwrap() != PlayTurn::Ended {}
    let first_writes = out.writes;
    let mut second = Play::new(&stereo[..2 * PERIOD], 2).unwrap();
    second.turn(&mut out).unwrap();
    second.stop(&mut out).unwrap();
    MEASURING.with(|m| m.set(false));

    assert_eq!(ALLOCATIONS.with(Cell::get), 0);
    assert_eq!(play.frames_taken(), 1000 * PERIOD);
    assert_eq!(out.drains, 3);
    assert_eq!(play.underruns(), (first_writes / 97) as u64);
    assert!(play.underruns() > 0);
}
