//! Queueing, turning, cutting and stopping allocate nothing: clips are made
//! before measuring, and everything after is counted by a global allocator
//! that counts the measuring thread's allocations.

use std::sync::Arc;

use audio_output::{Drained, FramesOut, PlaybackFault};
use counting_alloc::{Counting, allocations};
use reply_playback::{Clip, Event, Gain, PORTED_WAITING, ReplyPlayback, Shape};

#[global_allocator]
static GLOBAL: Counting = Counting;

const PERIOD: usize = 320;

const STREAM: Shape = Shape {
    rate_hz: 16_000,
    channels: 2,
};

/// Takes at most a period per write, underruns every 97th write, and plays a
/// drain out over three calls. Holds only counters.
struct Paced {
    writes: usize,
    drains: usize,
    stops: usize,
}

impl FramesOut for Paced {
    fn write_frames(&mut self, samples: &[i16]) -> Result<usize, PlaybackFault> {
        self.writes += 1;
        if self.writes.is_multiple_of(97) {
            return Err(PlaybackFault::Underrun);
        }
        Ok((samples.len() / 2).min(PERIOD))
    }

    fn drain(&mut self) -> Result<Drained, PlaybackFault> {
        self.drains += 1;
        Ok(if self.drains.is_multiple_of(3) {
            Drained::Idle
        } else {
            Drained::Playing
        })
    }

    fn stop(&mut self) -> Result<(), PlaybackFault> {
        self.stops += 1;
        Ok(())
    }
}

fn clip(frames: usize) -> Clip {
    let mono: Arc<[i16]> = (0..frames).map(|i| (i % 30_000) as i16).collect();
    let of = Shape {
        rate_hz: 16_000,
        channels: 1,
    };
    Clip::for_stream(mono, of, STREAM, Gain::from_db(-6.0).unwrap()).unwrap()
}

#[test]
fn queueing_turning_cutting_and_stopping_allocate_nothing() {
    let clips: Vec<Clip> = (0..7).map(|_| clip(200 * PERIOD)).collect();
    let mut queue = ReplyPlayback::<u32>::new(STREAM, PORTED_WAITING).unwrap();
    let mut out = Paced {
        writes: 0,
        drains: 0,
        stops: 0,
    };

    let ((events, ended), allocated) = allocations(|| {
        let mut events = 0u32;
        let mut ended = 0u32;
        let mut said = |event: Event<'_, u32>| {
            events += 1;
            if matches!(event, Event::Ended { .. } | Event::Evicted { .. }) {
                ended += 1;
            }
        };
        let mut clips = clips.into_iter();
        // A whole play and into the next.
        queue.enqueue(1, clips.next().unwrap(), true).unwrap();
        queue.enqueue(2, clips.next().unwrap(), true).unwrap();
        while queue.playing().is_none_or(|p| *p.owner == 1) {
            queue.turn(&mut out, &mut said);
        }
        queue.turn(&mut out, &mut said);
        // A cut of the running owner, evicting its waiting play.
        queue.enqueue(2, clips.next().unwrap(), true).unwrap();
        queue.enqueue(3, clips.next().unwrap(), true).unwrap();
        queue.cut(&2, &mut out, &mut said).unwrap();
        // A cut of an owner with a waiting play only, another owner's running.
        queue.turn(&mut out, &mut said);
        queue.enqueue(5, clips.next().unwrap(), true).unwrap();
        queue.cut(&5, &mut out, &mut said).unwrap();
        // A stop with one running and one waiting.
        queue.enqueue(4, clips.next().unwrap(), true).unwrap();
        queue.stop(&mut out, &mut said);
        (events, ended)
    });

    assert_eq!(allocated, 0);
    assert_eq!(ended, 6, "every accepted play ended or was evicted");
    assert!(events > ended);
    assert!(out.writes >= 97, "the play ran through an underrun");
    assert_eq!(out.stops, 2);
}
