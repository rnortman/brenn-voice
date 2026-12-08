use super::*;
use brenn_stage::StreamKey;
use own_playback::{Figures as OwnFigures, Mode, PORTED_TAIL_FRAMES};

const BLOCK: u64 = 1_600;
const GUARD: u64 = 4_800;
const T0: Duration = Duration::from_secs(1_700_000);

fn rule() -> Rule {
    Rule::new(OwnFigures {
        mode: Mode::Mute,
        tail_frames: PORTED_TAIL_FRAMES,
    })
    .unwrap()
}

fn hz() -> NonZeroU32 {
    NonZeroU32::new(16_000).unwrap()
}

fn history() -> Room {
    Room::new(Figures::PORTED, rule(), hz()).unwrap()
}

fn span(start: u64, end: u64) -> Span {
    Span::new(start, end).unwrap()
}

/// One block's level as the meter would state it: room, or the device
/// playing over it.
#[derive(Clone, Copy)]
struct B {
    dbfs: f32,
    playing: bool,
}

fn block(dbfs: f32) -> B {
    B {
        dbfs,
        playing: false,
    }
}

fn playing(dbfs: f32) -> B {
    B {
        dbfs,
        playing: true,
    }
}

fn reading_at(start: u64, len: u64, dbfs: f32) -> Message<Reading> {
    Message {
        stream: StreamKey(1),
        span: Span::from_len(start, len).unwrap(),
        body: Reading {
            mean_square: 10f64.powf(f64::from(dbfs) / 10.0) as f32,
        },
    }
}

fn statement(span: Span, active: bool) -> Message<Playing> {
    Message {
        stream: StreamKey(2),
        span,
        body: Playing { active },
    }
}

/// Hands `levels` as readings `from..` and the statement over the same
/// spans, active where a block is playing.
fn run(room: &mut Room, from: u64, levels: &[B]) {
    for (i, b) in (from..).zip(levels) {
        let start = i * BLOCK;
        room.reading(reading_at(start, BLOCK, b.dbfs)).unwrap();
        room.playing(statement(Span::from_len(start, BLOCK).unwrap(), b.playing))
            .unwrap();
    }
}

/// The level of speech starting at `speech_lo`, heard with no wake word.
fn read(room: &mut Room, speech_lo: u64, now: Duration) -> Level {
    room.level(
        Asked::Listen {
            utterance: span(speech_lo, speech_lo + BLOCK),
        },
        now,
    )
}

/// A history of `levels` as blocks `0..`, read for speech starting right after
/// the last block plus the guard.
fn read_after(levels: &[B]) -> (Room, Option<Ambient>) {
    let mut room = history();
    run(&mut room, 0, levels);
    let speech_lo = levels.len() as u64 * BLOCK + GUARD;
    let ambient = read(&mut room, speech_lo, T0).ambient;
    (room, ambient)
}

#[test]
fn steady_blocks_read_their_level_on_a_full_window_and_a_small_age() {
    let (_, r) = read_after(&[block(-70.0); 150]);
    let r = r.expect("a reading");
    assert_eq!(r.dbfs, -70.0);
    assert_eq!(r.blocks, 100);
    assert_eq!(r.age_ms, 300, "the guard is the only gap");
    assert!(!r.carried);
}

/// The median's two sides: noise present less than half the time does not
/// move it, noise present more than half the time sets it.
#[test]
fn the_median_follows_what_is_present_more_than_half_the_time() {
    let mixed = |loud_every: &dyn Fn(usize) -> bool| -> Vec<B> {
        (0..100)
            .map(|i| block(if loud_every(i) { -50.0 } else { -70.0 }))
            .collect()
    };
    let (_, forty) = read_after(&mixed(&|i| i % 10 < 4));
    assert_eq!(forty.unwrap().dbfs, -70.0);
    let (_, seventy) = read_after(&mixed(&|i| i % 10 < 7));
    assert_eq!(seventy.unwrap().dbfs, -50.0);
}

#[test]
fn a_burst_barely_moves_the_reading() {
    let mut levels = vec![block(-70.0); 100];
    let (_, quiet) = read_after(&levels);
    levels[50] = block(-40.0);
    let (_, burst) = read_after(&levels);
    assert!((burst.unwrap().dbfs - quiet.unwrap().dbfs).abs() < 0.5);
}

/// The four after a run are the statement's tail, 6 400 frames.
#[test]
fn playing_blocks_and_the_four_after_them_are_excluded() {
    // 20 room blocks at -70, then 10 playing, then 4 tail blocks at -40 (the
    // device's echo), then 6 room blocks at -60.
    let mut levels = vec![block(-70.0); 20];
    levels.extend(vec![playing(-30.0); 10]);
    levels.extend(vec![block(-40.0); 4]);
    levels.extend(vec![block(-60.0); 6]);
    let (_, r) = read_after(&levels);
    let r = r.unwrap();
    assert_eq!(r.blocks, 26);
    assert_eq!(r.dbfs, -70.0);
    // The fifth block after the playback is room again.
    let mut levels = vec![playing(-30.0)];
    levels.extend(vec![block(-40.0); 4]);
    levels.push(block(-65.0));
    let (_, r) = read_after(&levels);
    assert_eq!((r.unwrap().blocks, r.unwrap().dbfs), (1, -65.0));
}

#[test]
fn an_addressed_span_is_excluded() {
    let mut room = history();
    let mut levels = vec![block(-70.0); 30];
    levels[10..20].fill(block(-30.0));
    run(&mut room, 0, &levels);
    // The utterance covered blocks 10..20 exactly; a span touching a block
    // by one frame excludes it.
    room.addressed(span(10 * BLOCK, 20 * BLOCK - 1));
    let r = read(&mut room, 30 * BLOCK + GUARD, T0).ambient.unwrap();
    assert_eq!((r.blocks, r.dbfs), (20, -70.0));
    // A longer span of the same start extends it.
    room.addressed(span(10 * BLOCK, 25 * BLOCK));
    let r = read(&mut room, 30 * BLOCK + GUARD, T0).ambient.unwrap();
    assert_eq!(r.blocks, 15);
    assert_eq!(room.addressed_len, 1);
}

#[test]
fn three_usable_blocks_are_a_reading() {
    let mut levels = vec![playing(-30.0); 50];
    levels.extend(vec![block(-40.0); 4]);
    levels.extend([block(-71.0), block(-72.0), block(-73.0)]);
    let (_, r) = read_after(&levels);
    let r = r.unwrap();
    assert_eq!((r.blocks, r.dbfs), (3, -72.0));
}

#[test]
fn dead_blocks_are_not_room() {
    let (_, r) = read_after(&[block(-100.0); 50]);
    assert_eq!(r, None);
    let mut levels = vec![block(-96.0); 50];
    levels.push(block(-75.0));
    let (_, r) = read_after(&levels);
    assert_eq!(r.unwrap().blocks, 1);
}

/// Blocks inside the guard before the speech, or past it, are not read.
#[test]
fn the_guard_keeps_the_speech_onset_out() {
    let mut room = history();
    let mut levels = vec![block(-70.0); 40];
    levels.extend(vec![block(-20.0); 10]);
    run(&mut room, 0, &levels);
    // Speech at block 43: blocks 40..43 lie inside the 3-block guard, and
    // the ones after it are the speech itself.
    let r = read(&mut room, 43 * BLOCK, T0).ambient.unwrap();
    assert_eq!((r.blocks, r.dbfs), (40, -70.0));
}

/// The room as last heard: read before the last reading's end, no guard.
fn latest(room: &mut Room, now: Duration) -> Level {
    room.level(Asked::Latest, now)
}

/// The room as last heard reads the readings a guard before speech starting
/// at the last reading's end would leave out, and has no speech.
#[test]
fn the_room_as_last_heard_reads_up_to_the_last_reading_with_no_guard() {
    let mut room = history();
    let mut levels = vec![block(-70.0); 40];
    levels.extend(vec![block(-60.0); 3]);
    run(&mut room, 0, &levels);
    let listen = read(&mut room, 43 * BLOCK, T0);
    assert_eq!(listen.ambient.unwrap().blocks, 40);
    let level = latest(&mut room, T0);
    assert_eq!(level.speech_dbfs, None);
    assert_eq!(level.survey.held, 43);
    let r = level.ambient.unwrap();
    assert_eq!(
        (r.dbfs, r.blocks, r.age_ms, r.carried),
        (-70.0, 43, 0, false)
    );
    assert_eq!(
        room.windows(Asked::Latest),
        (span(43 * BLOCK, 43 * BLOCK), 43 * BLOCK, 0)
    );
}

/// Its age runs from the newest reading used to the last reading's end.
#[test]
fn the_room_as_last_heard_is_aged_to_the_last_reading() {
    let mut levels = vec![block(-70.0); 20];
    levels.extend(vec![playing(-30.0); 10]);
    let mut room = history();
    run(&mut room, 0, &levels);
    let level = latest(&mut room, T0);
    let r = level.ambient.unwrap();
    assert_eq!((r.blocks, r.dbfs), (20, -70.0));
    // Ten playing, the last of them the last reading taken.
    assert_eq!(r.age_ms, 1_000);
    assert_eq!(level.survey.playing, 10);
    assert_eq!(level.speech_dbfs, None, "the playback is not speech");
}

/// Playing, addressed and dead readings are set aside and counted as for an
/// utterance, the ones a guard would leave out included.
#[test]
fn the_room_as_last_heard_counts_a_mixed_history() {
    let mut room = history();
    let mut levels = vec![block(-70.0); 40];
    levels[2] = playing(-30.0);
    levels[20] = playing(-30.0);
    levels[30] = block(-100.0);
    levels[31] = block(-100.0);
    levels[38] = block(-100.0);
    run(&mut room, 0, &levels);
    room.addressed(span(18 * BLOCK, 20 * BLOCK + 1));
    room.addressed(span(31 * BLOCK, 33 * BLOCK));
    let level = latest(&mut room, T0);
    assert_eq!(
        level.survey,
        Survey {
            held: 40,
            playing: 1 + 4 + 1 + 4,
            addressed: 2 + 2,
            dead: 1 + 1,
        }
    );
    assert_eq!(level.ambient.unwrap().blocks, 40 - 10 - 4 - 2);
}

/// Readings the statement has not reached the end of are not read, and the
/// age runs over them.
#[test]
fn the_room_as_last_heard_leaves_out_unsettled_readings_and_ages_over_them() {
    let mut room = history();
    run_readings(&mut room, 0, 20, -70.0);
    room.playing(statement(span(0, 10 * BLOCK + 800), false))
        .unwrap();
    let level = latest(&mut room, T0);
    assert_eq!(level.survey.held, 10);
    let r = level.ambient.unwrap();
    assert_eq!((r.blocks, r.age_ms), (10, 1_000));
}

/// With nothing usable the carried level is said and aged by the host's
/// clock; with nothing ever read, none. The room as last heard becomes the
/// carried level an utterance's read falls back on.
#[test]
fn the_room_as_last_heard_carries_and_is_carried() {
    let mut room = history();
    assert_eq!(latest(&mut room, T0).ambient, None, "nothing ever read");
    run(&mut room, 0, &[block(-66.0); 20]);
    let first = latest(&mut room, T0).ambient.unwrap();
    assert!(!first.carried);
    run(&mut room, 20, &vec![playing(-20.0); 600]);
    let later = T0 + Duration::from_secs(45);
    let r = latest(&mut room, later).ambient.unwrap();
    assert_eq!(
        r,
        Ambient {
            age_ms: first.age_ms + 45_000,
            carried: true,
            ..first
        }
    );
    let r = read(&mut room, 620 * BLOCK + GUARD, later).ambient.unwrap();
    assert_eq!((r.dbfs, r.blocks, r.carried), (-66.0, 20, true));
}

/// After a new epoch, and in a state handed no reading, nothing is held and
/// the carried level, if any, is said.
#[test]
fn the_room_as_last_heard_after_a_new_epoch_is_the_carried_level() {
    let mut room = history();
    run(&mut room, 0, &[block(-61.0); 10]);
    let first = latest(&mut room, T0).ambient.unwrap();
    room.forget();
    let level = latest(&mut room, T0 + Duration::from_secs(2));
    assert_eq!(level.survey, Survey::default());
    assert_eq!(
        level.ambient,
        Some(Ambient {
            age_ms: first.age_ms + 2_000,
            carried: true,
            ..first
        })
    );
    assert_eq!(room.windows(Asked::Latest), (span(0, 0), 0, 0));
    let mut fresh = history();
    fresh.forget();
    assert_eq!(latest(&mut fresh, T0).ambient, None);
}

/// A short reading cut by a discontinuity is not held, and moves the frame
/// the room is read before to its end.
#[test]
fn the_room_as_last_heard_reads_before_a_short_reading_s_end() {
    let mut room = history();
    run(&mut room, 0, &[block(-70.0); 10]);
    room.reading(reading_at(10 * BLOCK, BLOCK / 2, -20.0))
        .unwrap();
    let level = latest(&mut room, T0);
    assert_eq!(level.survey.held, 10);
    let r = level.ambient.unwrap();
    assert_eq!((r.dbfs, r.blocks, r.age_ms), (-70.0, 10, 50));
}

#[test]
fn with_nothing_usable_the_last_reading_is_carried_and_aged() {
    let mut room = history();
    run(&mut room, 0, &[block(-66.0); 20]);
    let first = read(&mut room, 20 * BLOCK + GUARD, T0).ambient.unwrap();
    assert!(!first.carried);
    // A long reply: every block since is the device's own voice.
    run(&mut room, 20, &vec![playing(-20.0); 600]);
    let later = T0 + Duration::from_secs(45);
    let r = read(&mut room, 620 * BLOCK + GUARD, later)
        .ambient
        .expect("the carried reading");
    assert_eq!(
        r,
        Ambient {
            dbfs: -66.0,
            blocks: 20,
            age_ms: first.age_ms + 45_000,
            carried: true,
        }
    );
    // A host clock behind the measurement grows nothing.
    let r = read(
        &mut room,
        620 * BLOCK + GUARD,
        T0 - Duration::from_micros(5),
    )
    .ambient
    .unwrap();
    assert_eq!(r.age_ms, first.age_ms);
}

#[test]
fn nothing_usable_and_nothing_carried_is_no_reading() {
    let (_, r) = read_after(&[playing(-30.0); 20]);
    assert_eq!(r, None);
    assert_eq!(read(&mut history(), 1_000_000, T0).ambient, None);
}

#[test]
fn the_carried_reading_survives_a_new_connection_and_blocks_do_not() {
    let (mut room, first) = read_after(&[block(-61.0); 10]);
    room.addressed(span(0, 100));
    room.forget();
    assert!(room.len == 0 && room.addressed_len == 0);
    let r = read(&mut room, 5_000_000, T0).ambient.unwrap();
    assert!(r.carried);
    assert_eq!(r.dbfs, first.unwrap().dbfs);
}

/// After a long reply the room is what it was before the reply, and the
/// reading says how old that is.
#[test]
fn the_newest_usable_blocks_are_used_wherever_they_lie() {
    let mut levels = vec![block(-80.0); 50];
    levels.extend(vec![playing(-30.0); 200]);
    let (_, r) = read_after(&levels);
    let r = r.unwrap();
    assert_eq!((r.blocks, r.dbfs, r.carried), (50, -80.0, false));
    assert_eq!(r.age_ms, 20_000 + 300);
}

/// Readings are held in order, each index once, at most 600; one out of
/// order is refused and changes nothing.
#[test]
fn a_resent_run_replaces_and_the_history_is_bounded() {
    let mut room = history();
    run(&mut room, 0, &[block(-70.0); 10]);
    let before = room.clone();
    assert_eq!(
        room.reading(reading_at(5 * BLOCK, BLOCK, -50.0)),
        Err(RoomError::OutOfOrder {
            expected_from: 10 * BLOCK,
            got: 5 * BLOCK,
        })
    );
    assert_eq!(room, before);
    run(&mut room, 10, &[block(-50.0); 5]);
    assert_eq!(room.len, 15);
    assert!(
        (0..room.len)
            .zip(0u64..)
            .all(|(i, want)| room.at(i).start == want * BLOCK),
        "contiguous, ascending, each index once"
    );
    run(&mut room, 15, &vec![block(-70.0); 1_000]);
    assert_eq!(room.len, HELD);
    assert_eq!(room.at(HELD - 1).start, 1_014 * BLOCK);
}

#[test]
fn median_of_odd_and_even_counts() {
    assert_eq!(median(&mut [3.0, 1.0, 2.0]), 2.0);
    assert_eq!(median(&mut [4.0, 1.0, 2.0, 3.0]), 2.5);
}

/// The statement's run and its tail are set aside; the block that begins
/// on the tail's last frame lies past it and is room.
#[test]
fn a_played_span_and_its_tail_are_excluded_with_no_flag() {
    let mut room = history();
    let mut levels = vec![block(-70.0); 10];
    levels.extend(vec![playing(-30.0); 10]);
    // 400 ms of tail: blocks 20..24 begin inside it, block 24 begins where
    // it ends.
    levels.extend(vec![block(-40.0); 5]);
    levels.push(block(-65.0));
    run(&mut room, 0, &levels);
    let level = read(&mut room, 26 * BLOCK + GUARD, T0);
    let r = level.ambient.unwrap();
    assert_eq!((r.blocks, r.dbfs), (12, -70.0));
    assert_eq!(r.age_ms, 300, "the block past the tail is the newest used");
    assert_eq!(
        level.survey,
        Survey {
            held: 26,
            playing: 14,
            addressed: 0,
            dead: 0
        }
    );
}

/// A statement still active at the read sets aside every block from where
/// its run starts, whatever the blocks read.
#[test]
fn an_open_span_excludes_every_block_from_its_start() {
    let mut room = history();
    for i in 0..200 {
        let dbfs = if i < 10 { -70.0 } else { -71.0 };
        room.reading(reading_at(i * BLOCK, BLOCK, dbfs)).unwrap();
    }
    room.playing(statement(span(0, 10 * BLOCK + 1), false))
        .unwrap();
    room.playing(statement(span(10 * BLOCK + 1, 200 * BLOCK), true))
        .unwrap();
    let level = read(&mut room, 200 * BLOCK + GUARD, T0);
    let r = level.ambient.unwrap();
    assert_eq!((r.blocks, r.dbfs), (10, -70.0));
    assert_eq!((level.survey.held, level.survey.playing), (200, 190));
}

#[test]
fn all_blocks_flagged_and_no_span_is_no_reading_and_says_so() {
    let mut room = history();
    run(&mut room, 0, &[playing(-75.0); 300]);
    let level = read(&mut room, 300 * BLOCK + GUARD, T0);
    assert_eq!(level.ambient, None);
    assert_eq!(level.survey.held, 300);
    assert_eq!(level.survey.held, level.survey.playing);
}

/// Each block counts once, under the first reason that applies, and
/// blocks inside the guard are not counted.
#[test]
fn the_survey_counts_a_mixed_history() {
    let mut room = history();
    let mut levels = vec![block(-70.0); 40];
    levels[2] = playing(-30.0); // blocks 3..7 are its tail
    levels[20] = playing(-30.0); // playing and addressed: playing
    levels[30] = block(-100.0); // dead
    levels[31] = block(-100.0); // dead and addressed: addressed
    run(&mut room, 0, &levels);
    room.addressed(span(18 * BLOCK, 20 * BLOCK + 1));
    room.addressed(span(31 * BLOCK, 33 * BLOCK));
    // Speech at block 40: blocks 37..40 are inside the guard.
    let level = read(&mut room, 40 * BLOCK, T0);
    assert_eq!(
        level.survey,
        Survey {
            held: 37,
            playing: 1 + 4 + 1 + 4,
            addressed: 2 + 2,
            dead: 1,
        }
    );
    let used = 37 - 10 - 4 - 1;
    assert_eq!(level.ambient.unwrap().blocks, used);
}

/// A history all playing, then the room on either side of a 2 s reply, the
/// follow-up 3 s after it. The reading comes from the room on both sides of
/// the reply.
#[test]
fn the_bench_run_reads_the_room_on_both_sides_of_the_reply() {
    let mut room = history();
    run(&mut room, 0, &[playing(-77.0); 300]);
    run(&mut room, 300, &[block(-78.0); 100]);
    run(&mut room, 400, &[playing(-30.0); 20]);
    run(&mut room, 420, &[block(-76.0); 30]);
    let level = read(&mut room, 450 * BLOCK, T0);
    let r = level.ambient.expect("a reading");
    assert!(!r.carried);
    // 100 blocks: the 23 between the reply's tail and the guard, then 77
    // before the reply.
    assert_eq!(r.blocks, 100);
    assert_eq!(r.dbfs, -78.0);
    assert_eq!(r.age_ms, 300);
    // The history and its tail; the reply and its tail.
    assert_eq!(level.survey.playing, 300 + 4 + 20 + 4);
}

/// A new epoch forgets readings, spans and the statement.
#[test]
fn a_new_connection_forgets_spans_the_position_and_the_pacing() {
    let mut room = history();
    run(&mut room, 0, &[playing(-70.0); 5]);
    room.addressed(span(0, BLOCK));
    room.forget();
    assert_eq!(room.len, 0);
    assert_eq!(room.addressed_len, 0);
    assert_eq!(room.sounding.through(), None);
    // Indices may start again.
    run(&mut room, 0, &[block(-70.0); 20]);
    let level = read(&mut room, 20 * BLOCK + GUARD, T0);
    assert_eq!(level.survey.playing, 0);
    assert_eq!(level.ambient.unwrap().blocks, 20);
}

#[test]
fn a_reading_is_settled_only_once_the_statement_reaches_its_end() {
    let mut room = history();
    for i in 0..20 {
        room.reading(reading_at(i * BLOCK, BLOCK, -70.0)).unwrap();
    }
    let level = read(&mut room, 20 * BLOCK + GUARD, T0);
    assert_eq!((level.ambient, level.survey), (None, Survey::default()));
    // Stated through the middle of block 10: blocks 0..10 are settled.
    room.playing(statement(span(0, 10 * BLOCK + 800), false))
        .unwrap();
    let level = read(&mut room, 20 * BLOCK + GUARD, T0);
    assert_eq!(level.survey.held, 10);
    assert_eq!(level.ambient.unwrap().blocks, 10);
    // A statement ahead of the readings settles each as it comes.
    room.playing(statement(span(10 * BLOCK + 800, 40 * BLOCK), false))
        .unwrap();
    for i in 20..30 {
        room.reading(reading_at(i * BLOCK, BLOCK, -70.0)).unwrap();
    }
    let level = read(&mut room, 30 * BLOCK + GUARD, T0);
    assert_eq!(level.survey.held, 30);
}

#[test]
fn a_discontinuity_keeps_what_is_settled_and_sets_aside_what_is_not() {
    let mut room = history();
    for i in 0..20 {
        room.reading(reading_at(i * BLOCK, BLOCK, -70.0)).unwrap();
    }
    room.playing(statement(span(0, 10 * BLOCK), false)).unwrap();
    room.discontinuity();
    assert_eq!(room.sounding.through(), None);
    let level = read(&mut room, 20 * BLOCK + GUARD, T0);
    assert_eq!(
        level.survey,
        Survey {
            held: 20,
            playing: 10,
            addressed: 0,
            dead: 0,
        }
    );
    assert_eq!(level.ambient.unwrap().blocks, 10);
    // Indices go on: a reading before the last one's end is still refused,
    // and the statement anchors anew where it is next stated.
    assert!(matches!(
        room.reading(reading_at(0, BLOCK, -70.0)),
        Err(RoomError::OutOfOrder { .. })
    ));
    room.playing(statement(span(25 * BLOCK, 40 * BLOCK), false))
        .unwrap();
    run_readings(&mut room, 25, 40, -60.0);
    let level = read(&mut room, 40 * BLOCK + GUARD, T0);
    assert_eq!(level.survey.held, 35);
    assert_eq!(level.ambient.unwrap().blocks, 25);
}

fn run_readings(room: &mut Room, from: u64, to: u64, dbfs: f32) {
    for i in from..to {
        room.reading(reading_at(i * BLOCK, BLOCK, dbfs)).unwrap();
    }
}

#[test]
fn a_short_reading_is_not_held() {
    let mut room = history();
    room.reading(reading_at(0, BLOCK / 2, -70.0)).unwrap();
    assert_eq!(room.len, 0);
    assert!(matches!(
        room.reading(reading_at(BLOCK / 4, BLOCK, -70.0)),
        Err(RoomError::OutOfOrder { .. })
    ));
    room.reading(reading_at(BLOCK / 2, BLOCK, -70.0)).unwrap();
    assert_eq!(room.len, 1);
}

#[test]
fn the_speech_level_is_the_80th_percentile_of_the_readings_in_its_window() {
    let mut room = history();
    let mut levels = vec![block(-70.0); 30];
    for (i, b) in levels[10..20].iter_mut().enumerate() {
        *b = block(-50.0 + i as f32);
    }
    run(&mut room, 0, &levels);
    // Ten readings from -50 to -41: rank 8 is -43.
    let listen = |room: &mut Room, from: u64, to: u64| {
        room.level(
            Asked::Listen {
                utterance: span(from, to),
            },
            T0,
        )
        .speech_dbfs
    };
    assert_eq!(listen(&mut room, 10 * BLOCK, 20 * BLOCK), Some(-43.0));
    // A reading counts by its first frame: block 10 is out, block 19 in,
    // nine readings from -49 to -41, and rank 8 is -42.
    assert_eq!(listen(&mut room, 10 * BLOCK + 1, 20 * BLOCK), Some(-42.0));
    assert_eq!(listen(&mut room, 40 * BLOCK, 50 * BLOCK), None, "empty");
    let mut dead = history();
    run(&mut dead, 0, &[block(-100.0); 10]);
    assert_eq!(listen(&mut dead, 0, 10 * BLOCK), None, "all dead");
    // A dead reading among live ones is read as it is.
    let mut some = history();
    run(&mut some, 0, &[block(-100.0), block(-60.0)]);
    assert_eq!(listen(&mut some, 0, 2 * BLOCK), Some(-60.0));
    assert_eq!(
        speech_level(&mut [-100.0, -60.0, -70.0, -80.0, -90.0]),
        Some(-70.0)
    );
}

/// The windows of a wake: its speech over the second before the word's end,
/// its room before the earliest of that second, the claim and the
/// utterance.
#[test]
fn a_wake_reads_its_speech_before_its_end_and_the_room_before_the_earliest_start() {
    let mut room = history();
    let mut levels = vec![block(-70.0); 60];
    levels[40..50].fill(block(-30.0));
    run(&mut room, 0, &levels);
    let mut wake = |claim: u64, utterance: u64| {
        room.level(
            Asked::Wake {
                wake_end: 50 * BLOCK,
                claim_start: claim * BLOCK,
                utterance_start: utterance * BLOCK,
            },
            T0,
        )
    };
    // The speech window's start, block 40, is the earliest.
    let level = wake(45, 47);
    assert_eq!(level.speech_dbfs, Some(-30.0));
    assert_eq!(level.survey.held, 37);
    // The claim's.
    assert_eq!(wake(30, 47).survey.held, 27);
    // The utterance's.
    assert_eq!(wake(45, 20).survey.held, 17);
    // A wake word ending before a second has passed reads from frame 0.
    let level = room.level(
        Asked::Wake {
            wake_end: 5 * BLOCK,
            claim_start: 3 * BLOCK,
            utterance_start: 4 * BLOCK,
        },
        T0,
    );
    assert_eq!(level.speech_dbfs, Some(-70.0));
    assert_eq!(level.survey.held, 0);
    assert_eq!(
        room.windows(Asked::Wake {
            wake_end: 5 * BLOCK,
            claim_start: 3 * BLOCK,
            utterance_start: 4 * BLOCK,
        }),
        (span(0, 5 * BLOCK), 0, GUARD)
    );
}

#[test]
fn a_listen_reads_its_speech_over_its_span_and_the_room_before_its_start() {
    let mut room = history();
    let mut levels = vec![block(-70.0); 60];
    levels[40..50].fill(block(-30.0));
    run(&mut room, 0, &levels);
    let level = room.level(
        Asked::Listen {
            utterance: span(40 * BLOCK, 50 * BLOCK),
        },
        T0,
    );
    assert_eq!(level.speech_dbfs, Some(-30.0));
    assert_eq!(level.survey.held, 37);
    assert_eq!(level.ambient.unwrap().dbfs, -70.0);
}

#[test]
fn new_reading_and_playing_refuse_what_cannot_be() {
    let zero = |f: Figures| Room::new(f, rule(), hz()).err();
    assert_eq!(
        zero(Figures {
            block_frames: 0,
            ..Figures::PORTED
        }),
        Some(InvalidFigures::Block)
    );
    assert_eq!(
        zero(Figures {
            wake_speech_frames: 0,
            ..Figures::PORTED
        }),
        Some(InvalidFigures::WakeSpeech)
    );
    assert_eq!(
        zero(Figures {
            guard_frames: 0,
            ..Figures::PORTED
        }),
        None
    );
    let mut room = history();
    run(&mut room, 0, &[block(-70.0); 3]);
    let before = room.clone();
    for bad in [-1.0, f32::NAN, f32::INFINITY] {
        let mut r = reading_at(3 * BLOCK, BLOCK, -70.0);
        r.body.mean_square = bad;
        assert_eq!(room.reading(r), Err(RoomError::MeanSquare));
    }
    assert_eq!(
        room.playing(statement(span(5 * BLOCK, 6 * BLOCK), true)),
        Err(RoomError::Playing(SpanError::NotContinuous {
            expected: 3 * BLOCK,
            got: 5 * BLOCK,
        }))
    );
    assert_eq!(room, before);
    // Digital silence reads the floor.
    room.reading(Message {
        stream: StreamKey(1),
        span: Span::from_len(3 * BLOCK, BLOCK).unwrap(),
        body: Reading { mean_square: 0.0 },
    })
    .unwrap();
    assert_eq!(room.at(3).dbfs, FLOOR_DBFS);
}

/// A state saved part-way, settled and unsettled readings, spans, a run and
/// a carried level in it, and restored, goes on exactly as the original.
#[test]
fn a_save_and_a_restore_continue_exactly() {
    let mut room = history();
    run(&mut room, 0, &[block(-70.0); 30]);
    run(&mut room, 30, &[playing(-30.0); 10]);
    room.addressed(span(5 * BLOCK, 8 * BLOCK));
    read(&mut room, 40 * BLOCK + GUARD, T0);
    run_readings(&mut room, 40, 45, -65.0);
    let mut bytes = Vec::new();
    room.save(&mut saved::Put::new(&mut bytes));
    let mut back = history();
    let mut take = saved::Take::new(&bytes);
    back.restore(&mut take).unwrap();
    take.finish().unwrap();
    assert_eq!(back, room);
    let mut again = Vec::new();
    back.save(&mut saved::Put::new(&mut again));
    assert_eq!(again, bytes);
    for state in [&mut room, &mut back] {
        state
            .playing(statement(span(40 * BLOCK, 50 * BLOCK), false))
            .unwrap();
        run_readings(state, 45, 50, -64.0);
    }
    let later = T0 + Duration::from_secs(3);
    assert_eq!(
        read(&mut back, 50 * BLOCK + GUARD, later),
        read(&mut room, 50 * BLOCK + GUARD, later)
    );
}

#[test]
fn a_restore_refuses_another_block_length_and_changes_nothing() {
    let mut room = history();
    run(&mut room, 0, &[block(-70.0); 3]);
    let mut bytes = Vec::new();
    room.save(&mut saved::Put::new(&mut bytes));
    let mut other = Room::new(
        Figures {
            block_frames: 800,
            ..Figures::PORTED
        },
        rule(),
        hz(),
    )
    .unwrap();
    let before = other.clone();
    assert_eq!(
        other.restore(&mut saved::Take::new(&bytes)),
        Err(saved::Refused::Value {
            what: "block frames"
        })
    );
    assert_eq!(other, before);
    let mut fresh = history();
    assert!(matches!(
        fresh.restore(&mut saved::Take::new(&bytes[..bytes.len() - 1])),
        Err(saved::Refused::Short { .. })
    ));
    assert_eq!(fresh, history());
    let mut marked = bytes.clone();
    marked[0] ^= 1;
    assert!(matches!(
        fresh.restore(&mut saved::Take::new(&marked)),
        Err(saved::Refused::Mark { .. })
    ));
}

/// Bytes laid as [`Room::save`] lays them: the mark, the block length, then
/// what `body` puts.
fn laid(body: impl FnOnce(&mut saved::Put<'_>)) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut put = saved::Put::new(&mut bytes);
    put.mark(MARK);
    put.u64(BLOCK);
    body(&mut put);
    bytes
}

/// Where the last reading ended and the readings, each a start, a level and
/// its settled answer.
fn put_readings(put: &mut saved::Put<'_>, last_end: u64, held: &[(u64, f32, Option<bool>)]) {
    put.option(Some(last_end), |put, end| put.u64(end));
    put.usize(held.len());
    for &(start, dbfs, playing) in held {
        put.u64(start);
        put.f32(dbfs);
        put.option(playing, |put, playing| put.bool(playing));
    }
}

/// The addressed spans, an empty statement, and a carried level of `dbfs`
/// over `blocks` readings, if any.
fn put_rest(put: &mut saved::Put<'_>, addressed: &[Span], carried: Option<(f32, u32)>) {
    put.usize(addressed.len());
    for span in addressed {
        put.span(*span);
    }
    history().sounding.save(put);
    put.option(carried, |put, (dbfs, blocks)| {
        put.f32(dbfs);
        put.u32(blocks);
        put.u32(0);
        put.duration(T0);
    });
}

#[test]
fn a_restore_refuses_a_state_no_room_holds_and_changes_nothing() {
    let settled = |start, dbfs| (start, dbfs, Some(false));
    let whole = laid(|put| {
        put_readings(put, 2 * BLOCK, &[settled(0, -70.0), (BLOCK, -70.0, None)]);
        put_rest(put, &[span(0, BLOCK)], Some((-70.0, 2)));
    });
    let mut room = history();
    room.restore(&mut saved::Take::new(&whole)).unwrap();
    assert_eq!((room.len, room.addressed_len), (2, 1));

    let nine: Vec<Span> = (0..9).map(|i| span(i * BLOCK, i * BLOCK + 1)).collect();
    let cases: [(&str, Vec<u8>); 10] = [
        (
            "reading count",
            laid(|put| {
                put.option(Some(BLOCK), |put, end| put.u64(end));
                put.usize(HELD + 1);
            }),
        ),
        (
            "reading",
            laid(|put| put_readings(put, 2 * BLOCK, &[settled(BLOCK, -70.0), settled(0, -70.0)])),
        ),
        (
            "reading",
            laid(|put| put_readings(put, BLOCK - 1, &[settled(0, -70.0)])),
        ),
        (
            "reading level",
            laid(|put| put_readings(put, BLOCK, &[settled(0, f32::NAN)])),
        ),
        (
            "reading level",
            laid(|put| put_readings(put, BLOCK, &[settled(0, FLOOR_DBFS - 1.0)])),
        ),
        (
            "reading settled",
            laid(|put| put_readings(put, 2 * BLOCK, &[(0, -70.0, None), settled(BLOCK, -70.0)])),
        ),
        (
            "addressed count",
            laid(|put| {
                put_readings(put, BLOCK, &[settled(0, -70.0)]);
                put_rest(put, &nine, None);
            }),
        ),
        (
            "carried level",
            laid(|put| {
                put_readings(put, BLOCK, &[settled(0, -70.0)]);
                put_rest(put, &[], Some((-70.0, 0)));
            }),
        ),
        (
            "carried level",
            laid(|put| {
                put_readings(put, BLOCK, &[settled(0, -70.0)]);
                put_rest(put, &[], Some((-70.0, WINDOW as u32 + 1)));
            }),
        ),
        (
            "carried level",
            laid(|put| {
                put_readings(put, BLOCK, &[settled(0, -70.0)]);
                put_rest(put, &[], Some((f32::INFINITY, 2)));
            }),
        ),
    ];
    let mut room = history();
    run(&mut room, 0, &[block(-60.0); 3]);
    let before = room.clone();
    for (what, bytes) in cases {
        assert_eq!(
            room.restore(&mut saved::Take::new(&bytes)),
            Err(saved::Refused::Value { what }),
            "{what}"
        );
        assert_eq!(room, before, "{what}");
    }
}

#[test]
fn more_than_eight_addressed_spans_drop_the_oldest() {
    let mut room = history();
    run(&mut room, 0, &[block(-70.0); 40]);
    for i in 0..9 {
        room.addressed(span(i * 4 * BLOCK, (i * 4 + 1) * BLOCK));
    }
    let level = read(&mut room, 40 * BLOCK + GUARD, T0);
    assert_eq!(level.survey.addressed, 8);
    // An empty span is not kept.
    room.addressed(span(39 * BLOCK, 39 * BLOCK));
    assert_eq!(room.addressed_len, 8);
}
