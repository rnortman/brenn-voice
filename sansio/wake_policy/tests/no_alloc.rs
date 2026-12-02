//! Deciding sayings allocates nothing: after the state and the sink's storage
//! are made, rounds of claims on five channels, bounds that decide them, a
//! late claim, a level floor and a discontinuity are counted by a global
//! allocator that counts this thread's allocations.

use brenn_stage::{Message, Span, StreamKey};
use counting_alloc::{Counting, allocations};
use wake_claim::{Direction, WakeClaim};
use wake_policy::{Meaning, Pending, Policy, Said, WordPolicy};

#[global_allocator]
static GLOBAL: Counting = Counting;

const WINDOW: u64 = 9600;

fn claim(end: u64, channel: usize, score: f32, level: f32) -> Message<WakeClaim<'static>> {
    Message {
        stream: StreamKey(1),
        span: Span::new(end - 31_840, end).unwrap(),
        body: WakeClaim {
            word: "hey_brenn",
            channel,
            score,
            level,
            direction: Direction::FixedBeam { angle: 0.0 },
            wake_end: end - 1280,
        },
    }
}

#[test]
fn claims_bounds_and_a_discontinuity_allocate_nothing() {
    let words = [WordPolicy {
        word: "hey_brenn",
        meaning: Meaning::Address { route: "assistant" },
        level_floor: Some(1e-5),
    }];
    let policy = Policy::new(&words, WINDOW).unwrap();
    let mut state = Pending::<64>::new();
    let mut said: Vec<Said<'_>> = Vec::with_capacity(1024);
    let mut requests = 0;

    let ((), allocated) = allocations(|| {
        let mut sink = |m| said.push(m);
        for round in 0..20u64 {
            let base = 100_000 + round * 160_000;
            for channel in 0..5 {
                let level = if channel == 4 { 1e-7 } else { 1e-4 };
                let c = claim(base + channel as u64 * 1280, channel, 0.6, level);
                state.claim(policy, c, &mut sink).unwrap();
            }
            state
                .heard_through(policy, base + WINDOW, &mut sink)
                .unwrap();
            state
                .claim(policy, claim(base, 0, 0.9, 1e-4), &mut sink)
                .unwrap();
        }
        state
            .claim(policy, claim(10_000_000, 2, 0.7, 1e-4), &mut sink)
            .unwrap();
        state.discontinuity(policy, &mut sink).unwrap();
    });

    assert_eq!(allocated, 0);
    for s in &said {
        if let Said::Request(_) = s {
            requests += 1;
        }
    }
    assert_eq!(requests, 21);
    assert_eq!(said.len(), 20 * 6 + 1);
}
