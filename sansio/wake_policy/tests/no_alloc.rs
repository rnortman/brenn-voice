//! Deciding sayings allocates nothing: after the state and the sink's storage
//! are made, rounds of claims on five channels, bounds that decide them, a
//! late claim, a level floor, the blocks of a playback statement, claims
//! dropped for playback under `Mute`, a save into reserved room, a restore
//! and a discontinuity are counted by a
//! global allocator that counts this thread's allocations.

use brenn_stage::{Message, Span, StreamKey, saved};
use counting_alloc::{Counting, allocations};
use own_playback::{Figures, Mode, PORTED_TAIL_FRAMES, Playing, Rule};
use wake_claim::{Direction, WakeClaim};
use wake_policy::{Meaning, Pending, Policy, Reason, Said, WordPolicy};

#[global_allocator]
static GLOBAL: Counting = Counting;

const WINDOW: u64 = 9600;
const BLOCK: u64 = 256;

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

/// Hands blocks of the reference stream from `*next` until the statement
/// reaches `upto`.
fn play(state: &mut Pending<64>, policy: Policy<'_>, next: &mut u64, upto: u64, active: bool) {
    while *next < upto {
        let block = Message {
            stream: StreamKey(2),
            span: Span::from_len(*next, BLOCK).unwrap(),
            body: Playing { active },
        };
        state.playback(policy, block).unwrap();
        *next += BLOCK;
    }
}

#[test]
fn claims_bounds_playback_and_a_discontinuity_allocate_nothing() {
    let words = [WordPolicy {
        word: "hey_brenn",
        meaning: Meaning::Address { route: "assistant" },
        level_floor: Some(1e-5),
    }];
    let rule = Rule::new(Figures {
        mode: Mode::Mute,
        tail_frames: PORTED_TAIL_FRAMES,
    })
    .unwrap();
    let policy = Policy::new(&words, WINDOW, Some(rule)).unwrap();
    let mut state = Pending::<64>::new();
    let mut said: Vec<Said<'_>> = Vec::with_capacity(1024);
    let mut next = 0;
    let mut out = Vec::with_capacity(16 * 1024);
    let mut back = Pending::<64>::new();

    let ((), allocated) = allocations(|| {
        let mut sink = |m| said.push(m);
        for round in 0..20u64 {
            let base = 100_000 + round * 160_000;
            // Every other round's claims are over playing audio.
            play(&mut state, policy, &mut next, base - 40_000, false);
            play(&mut state, policy, &mut next, base + 8_000, round % 2 == 1);
            for channel in 0..5 {
                let level = if channel == 4 { 1e-7 } else { 1e-4 };
                let c = claim(base + channel as u64 * 1280, channel, 0.6, level);
                state.claim(policy, c, &mut sink).unwrap();
            }
            play(&mut state, policy, &mut next, base + WINDOW, false);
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
        play(&mut state, policy, &mut next, 10_000_000, false);
        state.save(&mut saved::Put::new(&mut out));
        let mut take = saved::Take::new(&out);
        back.restore(&mut take).unwrap();
        take.finish().unwrap();
        state.discontinuity(policy, &mut sink).unwrap();
    });

    assert_eq!(allocated, 0);
    let requests = said
        .iter()
        .filter(|s| matches!(s, Said::Request(_)))
        .count();
    let muted = said
        .iter()
        .filter(|s| matches!(s, Said::Dropped(d) if d.body.reason == Reason::OwnPlayback))
        .count();
    assert_eq!(requests, 11);
    assert_eq!(muted, 50);
    assert_eq!(said.len(), 20 * 6 + 1);
    let mut restored = Vec::new();
    back.discontinuity(policy, &mut |m| restored.push(m))
        .unwrap();
    assert_eq!(restored.as_slice(), &said[said.len() - 1..]);
}
