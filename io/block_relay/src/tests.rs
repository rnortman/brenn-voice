use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use audio_input::{ChannelRole, Gap, InputBlock, LossCause, SampleFormat, StreamSpec};
use brenn_stage::Span;

use super::*;

const ROLES: [ChannelRole; 2] = [
    ChannelRole::Microphone { index: 0 },
    ChannelRole::PlaybackReference,
];
const RATE: u32 = 16_000;
const FRAMES: usize = 4;
/// Long enough for any wait in these tests on a loaded machine; a test that
/// reaches it has failed.
const PATIENCE: Duration = Duration::from_secs(10);

/// What a consumer saw, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Got {
    Block { first_frame: u64, bytes: Vec<u8> },
    Gap(Gap),
    NotTaken(Span),
    Spent { frames: u64 },
    Finish,
}

/// A consumer that records what it is handed. Before each `handed` it says
/// so on `entered`, then waits for a permit on `gate`; a closed gate lets
/// everything through. It fails on the block starting at `fail_at`.
struct Recording {
    got: Arc<Mutex<Vec<Got>>>,
    entered: Sender<()>,
    gate: Receiver<()>,
    fail_at: Option<u64>,
}

struct Harness {
    got: Arc<Mutex<Vec<Got>>>,
    entered: Receiver<()>,
    /// Dropping it opens the gate for good.
    permits: Option<Sender<()>>,
}

impl Harness {
    fn got(&self) -> Vec<Got> {
        self.got.lock().unwrap().clone()
    }

    /// Wait until the consumer is inside a `handed` call.
    fn wait_entered(&self) {
        self.entered
            .recv_timeout(PATIENCE)
            .expect("the consumer was handed something");
    }

    fn open(&mut self) {
        self.permits = None;
    }

    /// Wait until the consumer has returned from `n` calls of `handed`.
    fn wait_handed(&self, n: usize) {
        let handed = || {
            self.got
                .lock()
                .unwrap()
                .iter()
                .filter(|g| !matches!(g, Got::Spent { .. } | Got::Finish))
                .count()
        };
        let deadline = Instant::now() + PATIENCE;
        while handed() < n {
            assert!(
                Instant::now() < deadline,
                "the consumer saw {:?}",
                self.got()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Wait until the consumer has seen `n` things.
    fn wait_got(&self, n: usize) {
        let deadline = Instant::now() + PATIENCE;
        while self.got.lock().unwrap().len() < n {
            assert!(
                Instant::now() < deadline,
                "the consumer saw {:?}",
                self.got()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

fn recording(fail_at: Option<u64>) -> (Recording, Harness) {
    let got = Arc::new(Mutex::new(Vec::new()));
    let (entered_tx, entered) = mpsc::channel();
    let (permits, gate) = mpsc::channel();
    (
        Recording {
            got: Arc::clone(&got),
            entered: entered_tx,
            gate,
            fail_at,
        },
        Harness {
            got,
            entered,
            permits: Some(permits),
        },
    )
}

impl Consumer for Recording {
    type Error = String;

    fn handed(&mut self, handed: Handed<'_>) -> Result<(), String> {
        let _ = self.entered.send(());
        let _ = self.gate.recv();
        let got = match handed {
            Handed::Block(block) => {
                if Some(block.first_frame()) == self.fail_at {
                    return Err(format!("refused the block at {}", block.first_frame()));
                }
                assert_eq!(block.spec(), spec());
                Got::Block {
                    first_frame: block.first_frame(),
                    bytes: block.bytes().to_vec(),
                }
            }
            Handed::Gap(gap) => Got::Gap(gap),
            Handed::NotTaken(span) => Got::NotTaken(span),
        };
        self.got.lock().unwrap().push(got);
        Ok(())
    }

    fn spent(&mut self, frames: u64, _spent_us: u64) {
        self.got.lock().unwrap().push(Got::Spent { frames });
    }

    fn finish(&mut self) -> Result<(), String> {
        self.got.lock().unwrap().push(Got::Finish);
        Ok(())
    }
}

fn spec() -> StreamSpec<'static> {
    StreamSpec::new(RATE, SampleFormat::S16Le, &ROLES).unwrap()
}

/// The bytes of block `n`: distinct per block, `FRAMES` frames from
/// `n * FRAMES`.
fn bytes(n: u64) -> Vec<u8> {
    (0..FRAMES * ROLES.len())
        .flat_map(|i| ((n * 100 + i as u64) as i16).to_le_bytes())
        .collect()
}

fn first(n: u64) -> u64 {
    n * FRAMES as u64
}

fn offer(relay: &mut Relay, n: u64) -> Offered {
    let bytes = bytes(n);
    relay.block(&InputBlock::new(spec(), first(n), &bytes).unwrap())
}

fn start(consumer: Recording, queue: usize) -> Relay {
    Relay::start(RATE, SampleFormat::S16Le, &ROLES, queue, consumer).unwrap()
}

/// What the consumer must see for `offers`: each block taken as itself and
/// its spend, each not taken as a loss over its frames, each gap as itself.
fn expected(offers: &[(u64, Option<Offered>, Option<Gap>)]) -> Vec<Got> {
    let mut out = Vec::new();
    for (n, offered, gap) in offers {
        match (offered, gap) {
            (Some(Offered::Taken), None) => {
                out.push(Got::Block {
                    first_frame: first(*n),
                    bytes: bytes(*n),
                });
                out.push(Got::Spent {
                    frames: FRAMES as u64,
                });
            }
            (Some(Offered::NotTaken), None) => {
                out.push(Got::NotTaken(
                    Span::from_len(first(*n), FRAMES as u64).unwrap(),
                ));
            }
            (None, Some(gap)) => out.push(Got::Gap(*gap)),
            other => panic!("not an offer: {other:?}"),
        }
    }
    out
}

fn overrun(at_frame: u64, frames: Option<u64>) -> Gap {
    Gap {
        at_frame,
        frames,
        cause: LossCause::Overrun,
    }
}

#[test]
fn blocks_and_gaps_arrive_in_order() {
    let (consumer, mut h) = recording(None);
    h.open();
    let mut relay = start(consumer, 8);
    let gap = overrun(first(2), None);
    let mut offers = Vec::new();
    for n in 0..2 {
        offers.push((n, Some(offer(&mut relay, n)), None));
    }
    relay.gap(&gap);
    offers.push((2, None, Some(gap)));
    for n in 2..4 {
        offers.push((n, Some(offer(&mut relay, n)), None));
    }
    let finished = relay.finish(PATIENCE);
    assert!(offers.iter().all(|(_, o, _)| *o != Some(Offered::NotTaken)));
    let mut want = expected(&offers);
    want.push(Got::Finish);
    assert_eq!(h.got(), want);
    assert_eq!(
        finished,
        Finished {
            end: End::Stopped,
            blocks_offered: 4,
            blocks_not_taken: 0,
            frames_not_taken: 0,
        }
    );
}

#[test]
fn blocks_beyond_a_full_queue_are_not_taken_and_arrive_as_losses_in_place() {
    let (consumer, mut h) = recording(None);
    let mut relay = start(consumer, 2);
    // Block 0 is with the consumer, held at the gate; blocks 1 and 2 fill
    // the queue. Every call returns while the consumer is held.
    assert_eq!(offer(&mut relay, 0), Offered::Taken);
    h.wait_entered();
    assert_eq!(offer(&mut relay, 1), Offered::Taken);
    assert_eq!(offer(&mut relay, 2), Offered::Taken);
    assert_eq!(offer(&mut relay, 3), Offered::NotTaken);
    let gap = overrun(first(4), Some(FRAMES as u64));
    relay.gap(&gap);
    // Block 5 finds an event pending, so it is not taken even if the queue
    // had room: nothing overtakes what waits before it.
    assert_eq!(offer(&mut relay, 5), Offered::NotTaken);
    let mut offers = vec![
        (0, Some(Offered::Taken), None),
        (1, Some(Offered::Taken), None),
        (2, Some(Offered::Taken), None),
        (3, Some(Offered::NotTaken), None),
        (4, None, Some(gap)),
        (5, Some(Offered::NotTaken), None),
    ];

    // Open the gate, let the queue drain, and offer more: whatever each
    // answer, the consumer sees exactly the offers in order.
    h.open();
    h.wait_got(expected(&offers[..3]).len());
    for n in 6..12 {
        offers.push((n, Some(offer(&mut relay, n)), None));
    }
    let finished = relay.finish(PATIENCE);
    let mut want = expected(&offers);
    want.push(Got::Finish);
    assert_eq!(h.got(), want);

    let not_taken = offers
        .iter()
        .filter(|(_, o, _)| *o == Some(Offered::NotTaken))
        .count() as u64;
    assert!(not_taken >= 2);
    assert_eq!(
        finished,
        Finished {
            end: End::Stopped,
            blocks_offered: 11,
            blocks_not_taken: not_taken,
            frames_not_taken: not_taken * FRAMES as u64,
        }
    );
}

#[test]
fn a_relay_at_the_least_queue_catches_up() {
    const BEHIND: u64 = 6;
    let (consumer, mut h) = recording(None);
    let mut relay = start(consumer, MIN_QUEUE_BLOCKS);
    let mut offers = Vec::new();
    // Block 0 is with the consumer, held at the gate; the queue fills behind
    // it, and the next `BEHIND` blocks become pending events.
    offers.push((0, Some(offer(&mut relay, 0)), None));
    h.wait_entered();
    for n in 1..=MIN_QUEUE_BLOCKS as u64 {
        offers.push((n, Some(offer(&mut relay, n)), None));
    }
    let behind_from = offers.len() as u64;
    for n in behind_from..behind_from + BEHIND {
        offers.push((n, Some(offer(&mut relay, n)), None));
    }
    assert!(
        offers[..behind_from as usize]
            .iter()
            .all(|(_, o, _)| *o == Some(Offered::Taken))
    );
    assert!(
        offers[behind_from as usize..]
            .iter()
            .all(|(_, o, _)| *o == Some(Offered::NotTaken))
    );
    assert_eq!(relay.pending.len() as u64, BEHIND);

    // Opened, and before each offer the consumer has been handed everything
    // queued, so the queue is empty at every offer.
    h.open();
    let caught_up_from = behind_from + BEHIND;
    for n in caught_up_from..caught_up_from + BEHIND + 4 {
        h.wait_handed(offers.len() - relay.pending.len());
        offers.push((n, Some(offer(&mut relay, n)), None));
    }
    let after = &offers[caught_up_from as usize..];
    let not_taken = after
        .iter()
        .filter(|(_, o, _)| *o == Some(Offered::NotTaken))
        .count() as u64;
    assert!(not_taken < BEHIND, "{after:?}");
    let first_taken = after
        .iter()
        .position(|(_, o, _)| *o == Some(Offered::Taken))
        .expect("a block was taken again");
    assert!(
        after[first_taken..]
            .iter()
            .all(|(_, o, _)| *o == Some(Offered::Taken)),
        "{after:?}"
    );

    let finished = relay.finish(PATIENCE);
    let mut want = expected(&offers);
    want.push(Got::Finish);
    assert_eq!(h.got(), want);
    assert_eq!(finished.end, End::Stopped);
    assert_eq!(finished.blocks_not_taken, BEHIND + not_taken);
}

#[test]
fn start_refuses_a_queue_shorter_than_the_least() {
    for queue in 0..MIN_QUEUE_BLOCKS {
        let (consumer, h) = recording(None);
        let refused = Relay::start(RATE, SampleFormat::S16Le, &ROLES, queue, consumer)
            .err()
            .expect("the queue is refused");
        assert_eq!(refused.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(
            refused.to_string(),
            format!("a queue of {queue} blocks is not at least {MIN_QUEUE_BLOCKS}")
        );
        // The consumer was dropped unstarted: handed nothing, not finished.
        assert!(h.entered.recv_timeout(Duration::ZERO).is_err());
        assert_eq!(h.got(), Vec::new());
    }
}

#[test]
fn spent_follows_each_block_taken_and_nothing_else() {
    let (consumer, mut h) = recording(None);
    let mut relay = start(consumer, MIN_QUEUE_BLOCKS);
    assert_eq!(offer(&mut relay, 0), Offered::Taken);
    h.wait_entered();
    // As many blocks as the queue has places are taken behind the held one;
    // the next is not.
    let queue = MIN_QUEUE_BLOCKS as u64;
    for n in 1..=queue {
        assert_eq!(offer(&mut relay, n), Offered::Taken);
    }
    assert_eq!(offer(&mut relay, queue + 1), Offered::NotTaken);
    relay.gap(&overrun(first(queue + 2), None));
    h.open();
    relay.finish(PATIENCE);
    let got = h.got();
    let spent: Vec<_> = got
        .iter()
        .enumerate()
        .filter(|(_, g)| matches!(g, Got::Spent { .. }))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(spent.len() as u64, queue + 1);
    for i in spent {
        assert!(matches!(got[i - 1], Got::Block { .. }), "{got:?}");
    }
}

#[test]
fn a_failing_consumer_ends_the_relay() {
    let (consumer, mut h) = recording(Some(first(1)));
    h.open();
    let mut relay = start(consumer, 4);
    assert_eq!(offer(&mut relay, 0), Offered::Taken);
    assert_eq!(offer(&mut relay, 1), Offered::Taken);
    let deadline = Instant::now() + PATIENCE;
    let end = loop {
        if let Some(end) = relay.ended() {
            break end.clone();
        }
        assert!(Instant::now() < deadline, "the relay did not end");
        std::thread::sleep(Duration::from_millis(1));
    };
    assert_eq!(end, End::Failed("refused the block at 4".to_owned()));
    assert_eq!(offer(&mut relay, 2), Offered::Ended);
    relay.gap(&overrun(first(3), None));
    assert_eq!(offer(&mut relay, 3), Offered::Ended);
    let finished = relay.finish(PATIENCE);
    assert_eq!(
        finished,
        Finished {
            end,
            blocks_offered: 4,
            blocks_not_taken: 0,
            frames_not_taken: 0,
        }
    );
    // Neither the gap nor `finish` reached the consumer.
    assert_eq!(h.got(), expected(&[(0, Some(Offered::Taken), None)]));
}

#[test]
fn finish_reports_a_consumer_that_never_returns_as_stalled_within_its_bound() {
    let (consumer, h) = recording(None);
    let mut relay = start(consumer, MIN_QUEUE_BLOCKS);
    assert_eq!(offer(&mut relay, 0), Offered::Taken);
    h.wait_entered();
    let queue = MIN_QUEUE_BLOCKS as u64;
    for n in 1..=queue {
        assert_eq!(offer(&mut relay, n), Offered::Taken);
    }
    assert_eq!(offer(&mut relay, queue + 1), Offered::NotTaken);
    let bound = Duration::from_millis(100);
    let before = Instant::now();
    let finished = relay.finish(bound);
    let took = before.elapsed();
    assert!(took >= bound, "{took:?}");
    assert!(took < bound + PATIENCE / 2, "{took:?}");
    assert_eq!(
        finished,
        Finished {
            end: End::Stalled,
            blocks_offered: queue + 2,
            blocks_not_taken: 1,
            frames_not_taken: FRAMES as u64,
        }
    );
    // Held to the end: the consumer saw nothing whole.
    assert_eq!(h.got(), Vec::new());
    drop(h);
}

#[test]
fn finish_waits_for_a_stop_once_everything_is_handed_over() {
    let (consumer, h) = recording(None);
    let mut relay = start(consumer, MIN_QUEUE_BLOCKS);
    assert_eq!(offer(&mut relay, 0), Offered::Taken);
    h.wait_entered();
    // Everything is queued; only the stop waits behind a held consumer.
    let finished = relay.finish(Duration::from_millis(50));
    assert_eq!(finished.end, End::Stalled);
}

#[test]
fn a_panicking_consumer_is_reported_as_failed() {
    struct Panics;
    impl Consumer for Panics {
        type Error = String;
        fn handed(&mut self, _: Handed<'_>) -> Result<(), String> {
            panic!("the consumer's own defect");
        }
        fn spent(&mut self, _: u64, _: u64) {}
        fn finish(&mut self) -> Result<(), String> {
            Ok(())
        }
    }
    let mut relay = Relay::start(RATE, SampleFormat::S16Le, &ROLES, 4, Panics).unwrap();
    assert_eq!(offer(&mut relay, 0), Offered::Taken);
    let finished = relay.finish(PATIENCE);
    assert_eq!(finished.end, End::Failed(LOST.to_owned()));
}

#[test]
fn a_consumer_whose_finish_fails_ends_the_relay_failed_with_its_text() {
    /// [`Recording`], whose `finish` fails after it is recorded.
    struct FailsAtFinish(Recording);
    impl Consumer for FailsAtFinish {
        type Error = String;
        fn handed(&mut self, handed: Handed<'_>) -> Result<(), String> {
            self.0.handed(handed)
        }
        fn spent(&mut self, frames: u64, spent_us: u64) {
            self.0.spent(frames, spent_us);
        }
        fn finish(&mut self) -> Result<(), String> {
            self.0.finish()?;
            Err("an input left over was refused".to_owned())
        }
    }
    let (consumer, mut h) = recording(None);
    h.open();
    let mut relay = Relay::start(
        RATE,
        SampleFormat::S16Le,
        &ROLES,
        4,
        FailsAtFinish(consumer),
    )
    .unwrap();
    let offers = [(0, Some(offer(&mut relay, 0)), None)];
    let finished = relay.finish(PATIENCE);
    assert_eq!(
        finished,
        Finished {
            end: End::Failed("an input left over was refused".to_owned()),
            blocks_offered: 1,
            blocks_not_taken: 0,
            frames_not_taken: 0,
        }
    );
    let mut want = expected(&offers);
    want.push(Got::Finish);
    assert_eq!(h.got(), want);
}

#[test]
fn start_refuses_a_spec_with_no_roles() {
    let (consumer, _h) = recording(None);
    let refused = Relay::start(RATE, SampleFormat::S16Le, &[], MIN_QUEUE_BLOCKS, consumer);
    assert_eq!(
        refused.err().map(|e| e.kind()),
        Some(io::ErrorKind::InvalidInput)
    );
}

#[test]
#[should_panic(expected = "offered to a relay")]
fn a_block_of_another_spec_panics() {
    let (consumer, mut h) = recording(None);
    h.open();
    let mut relay = start(consumer, MIN_QUEUE_BLOCKS);
    let roles = [ChannelRole::Microphone { index: 0 }];
    let other = StreamSpec::new(RATE, SampleFormat::S16Le, &roles).unwrap();
    let bytes = [0u8; 2];
    relay.block(&InputBlock::new(other, 0, &bytes).unwrap());
}
