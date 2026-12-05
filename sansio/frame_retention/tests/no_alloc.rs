//! Writing to and reading from a ring allocates nothing: after construction,
//! rounds that write a capacity's worth across the wrap and read it back are
//! counted by a global allocator that counts this thread's allocations.

use brenn_stage::{FrameSink, FrameSource, Span, StreamKey, chunks, saved, write_with};
use counting_alloc::{Counting, allocations};
use frame_retention::Retention;

#[global_allocator]
static GLOBAL: Counting = Counting;

const CHANNELS: usize = 4;
const CAPACITY: u64 = 1000;

#[test]
fn a_capacitys_worth_written_and_read_back_allocates_nothing() {
    let storage = vec![0.0f32; CHANNELS * CAPACITY as usize].into_boxed_slice();
    let mut ring = Retention::new(StreamKey(1), CHANNELS, storage, 37).unwrap();
    let mut sum = 0.0f64;

    let ((), allocated) = allocations(|| {
        for _ in 0..20 {
            let span = Span::from_len(ring.room().start(), CAPACITY).unwrap();
            for c in 0..CHANNELS {
                write_with(&mut ring, c, span, |i| (c + i) as f32);
            }
            ring.wrote(span).unwrap();
            assert_eq!(ring.held(), span);
            for c in 0..CHANNELS {
                for piece in chunks(&ring, c, span) {
                    sum += piece.iter().map(|&v| f64::from(v)).sum::<f64>();
                }
            }
        }
        ring.restart(5);
    });

    assert_eq!(allocated, 0);
    let per_channel = (0..CAPACITY).sum::<u64>() as f64;
    let expected = 20.0
        * (CHANNELS as f64 * per_channel + (0..CHANNELS).sum::<usize>() as f64 * CAPACITY as f64);
    assert_eq!(sum, expected);
}

#[test]
fn a_save_into_reserved_room_and_a_restore_allocate_nothing() {
    let storage = vec![0.0f32; CHANNELS * CAPACITY as usize].into_boxed_slice();
    let mut ring = Retention::new(StreamKey(1), CHANNELS, storage, 37).unwrap();
    let span = Span::from_len(37, CAPACITY + 300).unwrap();
    for piece in [
        Span::new(37, 337).unwrap(),
        Span::new(337, span.end()).unwrap(),
    ] {
        for c in 0..CHANNELS {
            write_with(&mut ring, c, piece, |i| (c + i) as f32);
        }
        ring.wrote(piece).unwrap();
    }
    let other = vec![0.0f32; CHANNELS * CAPACITY as usize].into_boxed_slice();
    let mut back = Retention::new(StreamKey(1), CHANNELS, other, 0).unwrap();
    let mut out = Vec::with_capacity(64 + CHANNELS * CAPACITY as usize * 4);

    let ((), allocated) = allocations(|| {
        ring.save(&mut saved::Put::new(&mut out));
        let mut take = saved::Take::new(&out);
        back.restore(&mut take).unwrap();
        take.finish().unwrap();
    });

    assert_eq!(allocated, 0);
    assert_eq!(back.held(), ring.held());
}
