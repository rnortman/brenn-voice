//! After construction the pipeline allocates nothing: a run of blocks with a
//! break, a loss not taken and a capture's loss among them is counted by a
//! global allocator that counts this thread's allocations.

mod signals;

use aec_beams_pipeline::Said;
use audio_input::{Gap, InputBlock, LossCause};
use brenn_stage::{EpochId, Span};
use counting_alloc::{Counting, allocations};
use signals::*;

#[global_allocator]
static GLOBAL: Counting = Counting;

const FRAMES: usize = 32_000;
const BLOCK: usize = 320;

#[test]
fn a_run_with_discontinuities_allocates_nothing() {
    let scene = echo_scene(FRAMES);
    let bytes = interleave(&scene, &FLEX_ROLES);
    let spec = spec(&FLEX_ROLES);
    let fb = spec.frame_bytes();
    // A retention shorter than a block, so blocks are cut into pieces too.
    let mut pipeline = pipeline(300, &FLEX_ROLES);
    pipeline.epoch_began(EpochId(7), &mut |_| {}).unwrap();
    let mut said: Vec<Said> = Vec::with_capacity(4 * FRAMES);
    let mut discontinuities = 0;

    let ((), allocated) = allocations(|| {
        let mut at = 0;
        while at < FRAMES {
            let n = at / BLOCK;
            let first = at as u64;
            let mut sink = |s: Said| said.push(s);
            match n {
                20 => {
                    let gap = Gap {
                        at_frame: first,
                        frames: None,
                        cause: LossCause::Suspend,
                    };
                    pipeline.gap(&gap, &mut sink).unwrap();
                    discontinuities += 1;
                }
                40 => {
                    let span = Span::from_len(first, BLOCK as u64).unwrap();
                    pipeline.not_taken(span, &mut sink).unwrap();
                    discontinuities += 1;
                    at += BLOCK;
                    continue;
                }
                60 => {
                    let gap = Gap {
                        at_frame: first,
                        frames: Some(BLOCK as u64),
                        cause: LossCause::Overrun,
                    };
                    pipeline.gap(&gap, &mut sink).unwrap();
                    discontinuities += 1;
                    at += BLOCK;
                    continue;
                }
                _ => {}
            }
            let block = InputBlock::new(spec, first, &bytes[at * fb..(at + BLOCK) * fb]).unwrap();
            pipeline.block(&block, &mut sink).unwrap();
            at += BLOCK;
        }
    });

    assert_eq!(allocated, 0);
    assert_eq!(discontinuities, 3);
    let observed = said
        .iter()
        .filter(|s| matches!(s, Said::Observation(_)))
        .count();
    assert!(observed > 0);
    assert_eq!(said.len() - observed, 3);
}
