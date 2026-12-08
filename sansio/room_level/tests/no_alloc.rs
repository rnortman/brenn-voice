//! Keeping the room's level allocates nothing: after the state is made,
//! readings, statement blocks, addressed spans, levels asked, a
//! discontinuity, a new epoch, a save into reserved room and a restore are
//! counted by a global allocator that counts this thread's allocations.

use std::num::NonZeroU32;
use std::time::Duration;

use brenn_stage::{Message, Span, StreamKey, saved};
use counting_alloc::{Counting, allocations};
use own_playback::{Figures as OwnFigures, Mode, PORTED_TAIL_FRAMES, Playing, Rule};
use room_level::{Asked, Figures, Reading, Room};

#[global_allocator]
static GLOBAL: Counting = Counting;

const BLOCK: u64 = 1_600;

fn reading(start: u64, mean_square: f32) -> Message<Reading> {
    Message {
        stream: StreamKey(1),
        span: Span::from_len(start, BLOCK).unwrap(),
        body: Reading { mean_square },
    }
}

fn statement(start: u64, active: bool) -> Message<Playing> {
    Message {
        stream: StreamKey(2),
        span: Span::from_len(start, BLOCK).unwrap(),
        body: Playing { active },
    }
}

#[test]
fn readings_statement_spans_and_levels_allocate_nothing() {
    let rule = Rule::new(OwnFigures {
        mode: Mode::Mute,
        tail_frames: PORTED_TAIL_FRAMES,
    })
    .unwrap();
    let hz = NonZeroU32::new(16_000).unwrap();
    let mut room = Room::new(Figures::PORTED, rule, hz).unwrap();
    let mut back = Room::new(Figures::PORTED, rule, hz).unwrap();
    let mut out = Vec::with_capacity(64 * 1024);
    let mut heard = 0u32;

    let ((), allocated) = allocations(|| {
        for i in 0..2_000u64 {
            let start = i * BLOCK;
            let level = 1e-7 * (1.0 + (i % 7) as f32);
            room.reading(reading(start, level)).unwrap();
            // A reply of 3 s every 20 s.
            room.playing(statement(start, i % 200 < 30)).unwrap();
            if i % 50 == 49 {
                room.addressed(Span::new(start - 10 * BLOCK, start).unwrap());
                let wake = room.level(
                    Asked::Wake {
                        wake_end: start,
                        claim_start: start - 8 * BLOCK,
                        utterance_start: start - 5 * BLOCK,
                    },
                    Duration::from_millis(i * 100),
                );
                let listen = room.level(
                    Asked::Listen {
                        utterance: Span::new(start - 10 * BLOCK, start).unwrap(),
                    },
                    Duration::from_millis(i * 100),
                );
                let latest = room.level(Asked::Latest, Duration::from_millis(i * 100));
                if wake.ambient.is_some()
                    && listen.speech_dbfs.is_some()
                    && latest.ambient.is_some()
                {
                    heard += 1;
                }
            }
        }
        room.discontinuity();
        room.reading(reading(2_100 * BLOCK, 1e-7)).unwrap();
        room.save(&mut saved::Put::new(&mut out));
        back.restore(&mut saved::Take::new(&out)).unwrap();
        room.forget();
        room.reading(reading(0, 1e-7)).unwrap();
    });

    assert_eq!(allocated, 0);
    assert!(heard > 0);
    // 600 held; the one after the discontinuity is not yet settled.
    let level = back.level(
        Asked::Listen {
            utterance: Span::new(2_200 * BLOCK, 2_210 * BLOCK).unwrap(),
        },
        Duration::ZERO,
    );
    assert_eq!(level.survey.held, 599);
}
