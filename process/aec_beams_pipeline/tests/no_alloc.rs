//! After construction the pipeline allocates nothing: a run of blocks with a
//! break, a block dropped and a capture's loss among them, the reference's
//! activity stage saying its blocks and one cut short, through a tap
//! that reads the beams at each `wrote`, is counted by a global allocator
//! that counts this thread's allocations. So are a save of the pipeline into
//! a vector with room and a restore from it.

mod signals;

use aec_beams_pipeline::{Config, Pipeline, Rings, Said, Tap};
use audio_input::{DropCause, Gap, InputBlock, LossCause};
use brenn_stage::saved::{Put, Take};
use brenn_stage::{EpochId, FrameSource, MessageSink, Span, chunks};
use counting_alloc::{Counting, allocations};
use signals::*;

#[global_allocator]
static GLOBAL: Counting = Counting;

const FRAMES: usize = 32_000;
const BLOCK: usize = 320;

/// Keeps what is said in storage made before the count, and sums the beams'
/// new frames at every `wrote`.
struct Reading<'a> {
    said: &'a mut Vec<Said>,
    beams_read_to: u64,
    sum: f64,
    calls: usize,
}

impl MessageSink<Said> for Reading<'_> {
    fn emit(&mut self, said: Said) {
        self.said.push(said);
    }
}

impl Tap for Reading<'_> {
    fn wrote(&mut self, rings: Rings<'_>) {
        self.calls += 1;
        let held = rings.beams.held();
        let from = self.beams_read_to.max(held.start());
        if from < held.end() {
            let span = Span::new(from, held.end()).unwrap();
            for c in 0..rings.beams.channels() {
                for piece in chunks(rings.beams, c, span) {
                    self.sum += piece.iter().map(|v| f64::from(*v)).sum::<f64>();
                }
            }
        }
        self.beams_read_to = held.end().max(from);
    }
}

#[test]
fn a_run_with_discontinuities_allocates_nothing() {
    let scene = echo_scene(FRAMES);
    let bytes = interleave(&scene, &FLEX_ROLES);
    let spec = spec(&FLEX_ROLES);
    let fb = spec.frame_bytes();
    // A retention shorter than a block, so blocks are cut into pieces too,
    // and a reference block of 300 frames, so a block of the reference's is
    // filling at the break.
    let config = Config {
        reference_block: 300,
        ..config(&ANGLES, 300)
    };
    let mut pipeline = Pipeline::new(config, spec).unwrap();
    pipeline.epoch_began(EpochId(7), &mut |_| {}).unwrap();
    let mut said: Vec<Said> = Vec::with_capacity(4 * FRAMES);
    let mut discontinuities = 0;
    let mut sink = Reading {
        said: &mut said,
        beams_read_to: 0,
        sum: 0.0,
        calls: 0,
    };

    let ((), allocated) = allocations(|| {
        let mut at = 0;
        while at < FRAMES {
            let n = at / BLOCK;
            let first = at as u64;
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
                    pipeline
                        .dropped(span, DropCause::QueueFull, &mut sink)
                        .unwrap();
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

    // A save into a vector with room and a restore from it allocate nothing.
    let mut fresh = Pipeline::new(config, spec).unwrap();
    let mut probe = Vec::new();
    pipeline.save(&mut Put::new(&mut probe)).unwrap();
    let mut saved = Vec::with_capacity(probe.len());
    let ((), allocated) = allocations(|| {
        pipeline.save(&mut Put::new(&mut saved)).unwrap();
        let mut take = Take::new(&saved);
        fresh.restore(&mut take).unwrap();
        take.finish().unwrap();
    });
    assert_eq!(allocated, 0);
    assert_eq!(saved, probe);
    assert_eq!(fresh.expected(), pipeline.expected());
    assert_eq!(fresh.beams().held(), pipeline.beams().held());

    assert_eq!(discontinuities, 3);
    assert!(sink.calls > FRAMES / BLOCK);
    assert!(sink.sum != 0.0);
    let observed = said
        .iter()
        .filter(|s| matches!(s, Said::Observation(_)))
        .count();
    let referenced = said
        .iter()
        .filter(|s| matches!(s, Said::Reference(_)))
        .count();
    assert!(observed > 0);
    assert!(referenced > 0);
    assert_eq!(said.len() - observed - referenced, 3);
    // 6 400 frames is no whole number of the reference's blocks: the break
    // said one cut short.
    assert!(said.iter().any(|s| match s {
        Said::Reference(r) => r.address.span.len() < 300,
        _ => false,
    }));
}
