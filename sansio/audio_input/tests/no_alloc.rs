//! Steady-state capture accounting, conversion and level reading allocate
//! nothing: after set-up, a thousand rounds on one thread are counted by a
//! global allocator that counts that thread's allocations.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use audio_input::{
    CaptureAccounting, ChannelLevel, ChannelRole, LevelMeter, LossCause, SampleFormat, StreamSpec,
};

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

#[test]
fn a_thousand_blocks_accounted_converted_and_metered_allocate_nothing() {
    let roles = [
        ChannelRole::Beam { index: 0 },
        ChannelRole::Beam { index: 1 },
        ChannelRole::Microphone { index: 0 },
        ChannelRole::Microphone { index: 1 },
        ChannelRole::Microphone { index: 2 },
        ChannelRole::Microphone { index: 3 },
    ];
    let spec = StreamSpec::new(16000, SampleFormat::S16Le, &roles).unwrap();
    let mut accounting = CaptureAccounting::new(spec, PERIOD as u32, 20).unwrap();
    let mut storage = [ChannelLevel::default(); 6];
    let mut meter = LevelMeter::new(&mut storage, &spec, 16000).unwrap();
    let capture: Vec<u8> = (0..PERIOD * spec.frame_bytes())
        .map(|i| (i % 251) as u8)
        .collect();
    let mut planes = vec![vec![0.0f32; PERIOD]; 6];
    let mut completed = 0;

    MEASURING.with(|m| m.set(true));
    for round in 0..1000u32 {
        if round % 100 == 99 {
            accounting.recovered(LossCause::Overrun);
            accounting.timed_out();
        }
        let (block, _) = accounting
            .delivered(&capture, round % 400)
            .unwrap()
            .unwrap();
        let [a, b, c, d, e, f] = &mut planes[..] else {
            unreachable!()
        };
        block
            .to_planar_f32(&mut [
                &mut a[..],
                &mut b[..],
                &mut c[..],
                &mut d[..],
                &mut e[..],
                &mut f[..],
            ])
            .unwrap();
        if meter.add(&block).unwrap() {
            completed += 1;
            meter.reset();
        }
    }
    MEASURING.with(|m| m.set(false));

    assert_eq!(ALLOCATIONS.with(Cell::get), 0);
    assert_eq!(accounting.position(), 1000 * PERIOD as u64);
    assert_eq!(completed, 1000 * PERIOD / 16000);
}
