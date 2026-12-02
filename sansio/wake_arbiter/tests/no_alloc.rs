//! Ruling allocates nothing: after the arbiter and the sink's storage are
//! made, grants and refusals are counted by a global allocator that counts
//! this thread's allocations.

use brenn_stage::{Address, Addressed, EpochId, Span, StreamKey};
use counting_alloc::{Counting, allocations};
use wake_arbiter::{OneSource, Ruling, SourceId, Sourced};
use wake_claim::{Direction, WakeClaim};
use wake_policy::{Meaning, WakeRequest};

#[global_allocator]
static GLOBAL: Counting = Counting;

#[test]
fn grants_and_refusals_allocate_nothing() {
    let arbiter = OneSource::new(SourceId(1));
    let mut said: Vec<Ruling<'_>> = Vec::with_capacity(256);

    let ((), allocated) = allocations(|| {
        let mut sink = |m| said.push(m);
        for i in 0..200u64 {
            let request = Sourced {
                source: SourceId((i % 3) as u32),
                request: Addressed {
                    address: Address {
                        stream: StreamKey(1),
                        epoch: EpochId(9),
                        span: Span::from_len(i * 160_000, 31_840).unwrap(),
                    },
                    body: WakeRequest {
                        claim: WakeClaim {
                            word: "hey_brenn",
                            channel: 0,
                            score: 0.8,
                            level: 1e-4,
                            direction: Direction::FixedBeam { angle: 0.0 },
                            wake_end: i * 160_000 + 30_560,
                        },
                        meaning: Meaning::Command,
                        claims: 5,
                    },
                },
            };
            arbiter.request(request, &mut sink);
        }
    });

    assert_eq!(allocated, 0);
    assert_eq!(said.len(), 200);
    let granted = said
        .iter()
        .filter(|r| matches!(r, Ruling::Granted(_)))
        .count();
    assert_eq!(granted, 67);
}
