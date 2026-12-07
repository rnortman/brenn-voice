use std::time::Duration;

use brenn_stage::{Address, EpochId, Span, StreamKey, saved};

use crate::AudibleEnd;

const REFERENCE: StreamKey = StreamKey(1);
const EPOCH: EpochId = EpochId(0xfeed);
const QUIET: u64 = 4_000;
const WAIT: Duration = Duration::from_secs(2);

fn at(start: u64, end: u64) -> Address {
    at_in(REFERENCE, EPOCH, start, end)
}

fn at_in(stream: StreamKey, epoch: EpochId, start: u64, end: u64) -> Address {
    Address {
        stream,
        epoch,
        span: Span::new(start, end).unwrap(),
    }
}

fn secs(s: u64) -> Duration {
    Duration::from_secs(s)
}

/// `blocks` inactive blocks of 1 000 frames from `start`, counted as settled.
fn quiet_blocks(end: &mut AudibleEnd, start: u64, blocks: u64) {
    for i in 0..blocks {
        let from = start + i * 1_000;
        end.block(at(from, from + 1_000), false, true);
    }
}

#[test]
fn with_no_block_handed_there_is_no_span_and_the_audio_is_not_over_without_a_reading() {
    let end = AudibleEnd::new();
    assert_eq!(end.span(), None);
    assert!(!end.over(QUIET, WAIT, None));
    assert!(!end.over(QUIET, WAIT, Some(secs(100))));
}

#[test]
fn an_active_block_begins_the_span_and_a_later_one_extends_it_to_its_end() {
    let mut end = AudibleEnd::new();
    end.block(at(100, 300), true, false);
    assert_eq!(end.span(), Some(at(100, 300)));
    end.block(at(300, 500), true, false);
    assert_eq!(end.span(), Some(at(100, 500)));
    end.block(at(900, 1_000), true, true);
    assert_eq!(end.span(), Some(at(100, 1_000)));
}

#[test]
fn an_active_block_that_ends_before_the_span_s_end_leaves_it() {
    let mut end = AudibleEnd::new();
    end.block(at(100, 1_000), true, false);
    end.block(at(200, 400), true, false);
    assert_eq!(end.span(), Some(at(100, 1_000)));
}

#[test]
fn an_active_block_of_another_epoch_begins_the_span_anew() {
    let mut end = AudibleEnd::new();
    end.block(at(100, 1_000), true, false);
    let next = at_in(REFERENCE, EpochId(0xbeef), 5, 50);
    end.block(next, true, false);
    assert_eq!(end.span(), Some(next));
}

#[test]
fn an_active_block_of_another_stream_begins_the_span_anew() {
    let mut end = AudibleEnd::new();
    end.block(at(100, 1_000), true, false);
    let other = at_in(StreamKey(2), EPOCH, 2_000, 2_100);
    end.block(other, true, false);
    assert_eq!(end.span(), Some(other));
}

#[test]
fn inactive_blocks_are_counted_only_when_settled() {
    let mut end = AudibleEnd::new();
    for i in 0..10 {
        end.block(at(i * 1_000, (i + 1) * 1_000), false, false);
    }
    assert!(!end.over(QUIET, WAIT, None));
    assert_eq!(end.span(), None);
}

#[test]
fn the_audio_is_over_exactly_when_the_count_reaches_quiet_frames() {
    let mut end = AudibleEnd::new();
    end.block(at(0, 500), true, false);
    quiet_blocks(&mut end, 500, 3);
    end.block(at(3_500, 4_499), false, true);
    assert!(!end.over(QUIET, WAIT, None), "one frame short");
    end.block(at(4_499, 4_500), false, true);
    assert!(end.over(QUIET, WAIT, None));
    assert_eq!(end.span(), Some(at(0, 500)));
}

#[test]
fn an_active_block_returns_the_count_to_zero() {
    let mut end = AudibleEnd::new();
    quiet_blocks(&mut end, 0, 3);
    end.block(at(3_000, 3_100), true, true);
    quiet_blocks(&mut end, 3_100, 3);
    assert!(!end.over(QUIET, WAIT, None));
    quiet_blocks(&mut end, 6_100, 1);
    assert!(end.over(QUIET, WAIT, None));
}

#[test]
fn lost_returns_the_count_to_zero_and_keeps_the_span() {
    let mut end = AudibleEnd::new();
    end.block(at(0, 500), true, false);
    quiet_blocks(&mut end, 500, 3);
    end.lost();
    assert_eq!(end.span(), Some(at(0, 500)));
    quiet_blocks(&mut end, 90_000, 3);
    assert!(!end.over(QUIET, WAIT, None));
    quiet_blocks(&mut end, 93_000, 1);
    assert!(end.over(QUIET, WAIT, None));
}

#[test]
fn settled_at_keeps_the_first_reading_and_returns_true_once() {
    let mut end = AudibleEnd::new();
    assert!(end.settled_at(secs(10)));
    assert!(!end.settled_at(secs(11)));
    assert!(!end.over(QUIET, WAIT, Some(secs(11))));
    assert!(
        end.over(QUIET, WAIT, Some(secs(12))),
        "from the first reading"
    );
}

#[test]
fn with_a_reading_the_audio_is_over_from_audible_wait_after_the_one_kept_and_not_before() {
    let mut end = AudibleEnd::new();
    end.settled_at(secs(10));
    assert!(!end.over(QUIET, WAIT, Some(secs(12) - Duration::from_nanos(1))));
    assert!(end.over(QUIET, WAIT, Some(secs(12))));
    assert!(end.over(QUIET, WAIT, Some(secs(20))));
    assert!(
        !end.over(QUIET, WAIT, None),
        "never without a reading handed"
    );
}

#[test]
fn with_no_reading_kept_a_reading_handed_never_ends_the_audio() {
    let end = AudibleEnd::new();
    assert!(!end.over(QUIET, WAIT, Some(Duration::MAX)));
}

fn saved_bytes(end: &AudibleEnd) -> Vec<u8> {
    let mut bytes = Vec::new();
    end.save(&mut saved::Put::new(&mut bytes));
    bytes
}

#[test]
fn a_state_saved_and_restored_equals_the_one_saved() {
    let mut states = vec![AudibleEnd::new()];
    let mut end = AudibleEnd::new();
    end.block(at(0, 500), true, false);
    states.push(end);
    quiet_blocks(&mut end, 500, 2);
    end.settled_at(Duration::new(7, 123));
    states.push(end);
    for state in states {
        let bytes = saved_bytes(&state);
        let mut take = saved::Take::new(&bytes);
        assert_eq!(AudibleEnd::restore(&mut take), Ok(state));
        assert_eq!(take.left(), 0);
    }
}

#[test]
fn bytes_that_end_early_are_refused_and_nothing_is_consumed() {
    let mut end = AudibleEnd::new();
    end.block(at(0, 500), true, false);
    quiet_blocks(&mut end, 500, 2);
    end.settled_at(secs(3));
    let bytes = saved_bytes(&end);
    for cut in 0..bytes.len() {
        let mut take = saved::Take::new(&bytes[..cut]);
        assert!(
            matches!(
                AudibleEnd::restore(&mut take),
                Err(saved::Refused::Short { .. })
            ),
            "cut at {cut}"
        );
        assert_eq!(take.left(), cut, "cut at {cut}");
    }
}

#[test]
fn a_reading_s_nanoseconds_of_a_second_or_more_are_refused() {
    let mut end = AudibleEnd::new();
    end.settled_at(secs(3));
    let mut bytes = saved_bytes(&end);
    let nanos = bytes.len() - 4;
    bytes[nanos..].copy_from_slice(&1_000_000_000u32.to_le_bytes());
    let mut take = saved::Take::new(&bytes);
    assert_eq!(
        AudibleEnd::restore(&mut take),
        Err(saved::Refused::Value {
            what: "audio settled"
        })
    );
    assert_eq!(take.left(), bytes.len());
}
