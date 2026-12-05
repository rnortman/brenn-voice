//! Keeping the statement allocates nothing: after the state is made, blocks
//! that begin, join and forget runs, the questions asked of them, a refused
//! block, a save into reserved room, a restore and a loss are counted by a global allocator that counts this
//! thread's allocations.

use brenn_stage::{Message, Span, StreamKey, saved};
use counting_alloc::{Counting, allocations};
use own_playback::{Figures, Mode, PORTED_TAIL_FRAMES, Playing, Rule, Sounding};

#[global_allocator]
static GLOBAL: Counting = Counting;

const BLOCK: u64 = 256;

fn block(start: u64, active: bool) -> Message<Playing> {
    Message {
        stream: StreamKey(2),
        span: Span::from_len(start, BLOCK).unwrap(),
        body: Playing { active },
    }
}

#[test]
fn blocks_questions_and_a_loss_allocate_nothing() {
    let rule = Rule::new(Figures {
        mode: Mode::Mute,
        tail_frames: PORTED_TAIL_FRAMES,
    })
    .unwrap();
    let mut state = Sounding::<16>::new();
    let mut sounding = 0u64;
    let mut played = 0u64;
    let mut out = Vec::with_capacity(1024);
    let mut back = Sounding::<16>::new();

    let ((), allocated) = allocations(|| {
        for i in 0..4_000u64 {
            let start = i * BLOCK;
            // Runs of 20 blocks, with pauses of 10 blocks, which join, and of
            // 50, which do not, by turns.
            let active = (i % 100) < 20 || ((i % 100) >= 30 && (i % 100) < 50);
            state.block(&rule, block(start, active)).unwrap();
            if state.sounds_at(&rule, start) {
                sounding += 1;
            }
            let reach = Span::new(start.saturating_sub(32_000), start + BLOCK).unwrap();
            if state.plays_in(reach) && state.sounds_in(&rule, reach) {
                played += 1;
            }
        }
        state.save(&mut saved::Put::new(&mut out));
        back.restore(&mut saved::Take::new(&out)).unwrap();
        assert!(state.block(&rule, block(0, true)).is_err());
        state.lost();
        state.block(&rule, block(0, true)).unwrap();
    });

    assert_eq!(allocated, 0);
    assert!(sounding > 0 && sounding < 4_000);
    assert!(played > 0);
    assert_eq!(state.through(), Some(BLOCK));
    assert_eq!(back.through(), Some(4_000 * BLOCK));
}
