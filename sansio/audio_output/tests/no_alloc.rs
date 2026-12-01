//! A whole play allocates nothing: a play of a thousand periods through a
//! seam that takes short writes, underruns and drains is counted by a global
//! allocator that counts the measuring thread's allocations.

use audio_output::{Drained, FramesOut, Play, PlayTurn, PlaybackFault, expand_mono_to_stereo};
use counting_alloc::{Counting, allocations};

#[global_allocator]
static GLOBAL: Counting = Counting;

const PERIOD: usize = 320;

/// Takes at most a period per write, underruns every 97th write, and plays a
/// drain out over three calls. Holds only counters.
struct Paced {
    writes: usize,
    taken: usize,
    drains: usize,
}

impl FramesOut for Paced {
    fn write_frames(&mut self, samples: &[i16]) -> Result<usize, PlaybackFault> {
        self.writes += 1;
        if self.writes.is_multiple_of(97) {
            return Err(PlaybackFault::Underrun);
        }
        let n = (samples.len() / 2).min(PERIOD);
        self.taken += n;
        Ok(n)
    }

    fn drain(&mut self) -> Result<Drained, PlaybackFault> {
        self.drains += 1;
        Ok(if self.drains < 3 {
            Drained::Playing
        } else {
            Drained::Idle
        })
    }

    fn stop(&mut self) -> Result<(), PlaybackFault> {
        Ok(())
    }
}

#[test]
fn a_whole_play_allocates_nothing() {
    let mono: Vec<i16> = (0..1000 * PERIOD).map(|i| (i % 30_000) as i16).collect();
    let mut stereo = vec![0i16; mono.len() * 2];
    let mut out = Paced {
        writes: 0,
        taken: 0,
        drains: 0,
    };

    let ((frames_taken, underruns, first_writes), allocated) = allocations(|| {
        expand_mono_to_stereo(&mono, &mut stereo);
        let mut play = Play::new(&stereo, 2).unwrap();
        while play.turn(&mut out).unwrap() != PlayTurn::Ended {}
        let first_writes = out.writes;
        let mut second = Play::new(&stereo[..2 * PERIOD], 2).unwrap();
        second.turn(&mut out).unwrap();
        second.stop(&mut out).unwrap();
        (play.frames_taken(), play.underruns(), first_writes)
    });

    assert_eq!(allocated, 0);
    assert_eq!(frames_taken, 1000 * PERIOD);
    assert_eq!(out.drains, 3);
    assert_eq!(underruns, (first_writes / 97) as u64);
    assert!(underruns > 0);
}
