//! Test support for code that owns a card: a capture stream that turns a
//! script through the capture accounting, a playback device that follows a
//! script and records what it was given, a destination in memory that can
//! hold its writes, refuse its header or report itself under the floor, a
//! series' directory in memory whose one file is such a destination, records
//! over it or over a real directory, a real directory that counts the items
//! the recorder's writer has written, the recording's header and the device
//! states it carries, a consumer that counts what it is handed and can hold
//! items at a gate, [`Nothing`] beside the capture or behind it, a
//! [`Bench`] that records a capture into a series in a temporary directory
//! paced on its writes and refuses a deletion or a create when told, and a
//! recording read back and held to what the recorder writes.
//!
//! **Clocks.** A [`Scripted`] stream is one capture clock in one epoch:
//! its positions are frames counted by its accounting from its start, a gap
//! advancing the count by the frames it lost, and its readings are this
//! host's, through `//io/alsa_pcm`. The header's timebase is fixed: stream
//! [`STREAM_KEY`], clock [`CLOCK_ID`], epoch [`EPOCH_ID`] first seen at a
//! fixed wall time, boot [`BOOT_ID`]. A [`Pace`] counts blocks, frames and
//! items in the order handed, on no clock, and a [`Bench`] paces on those
//! counts and reads no clock. What is read back is held at the recording's
//! frame indices, the stream's. A [`FakeOut`] numbers nothing and
//! reads no clock: what it takes is counted in frames of no clock, in the
//! order offered.

mod bench;
mod dest;
mod header;
mod nothing;
mod pace;
mod read_back;
mod stream;

use std::collections::VecDeque;

use audio_output::{Drained, FramesOut, PlaybackFault};

pub use bench::{Bench, Refusals, record_behind, recordings, stop_flag};
pub use dest::{
    CountedDir, CountedFile, MEM_DIR, MemDest, MemDir, counted_dir_record, dir_record, held_writer,
    mem_record, unreached,
};
pub use header::{
    PROGRAM, cut_short_state, flex_location, flex_reading, read_state, recording_for,
    recording_read_as,
};
pub use nothing::{Nothing, no_front, no_play};
pub use pace::{Pace, PaceState, Paced};
pub use read_back::{
    assert_blocks_are_the_delivered_frames, audio_in, bytes_summary, end_reason, file_steps,
    file_summary, gaps, held, segments, steps,
};
pub use stream::{
    BOOT_ID, CLOCK_ID, COMMIT, EPOCH_ID, PERIOD, POD_ID, RATE, RECORD_ID, SIX, STREAM_KEY,
    Scripted, TWO, Turn, act, die, late, overrun, periods, periods_of, scripted, scripted_at,
};

/// What a [`FakeOut`] write does.
#[derive(Debug, Clone, Copy)]
pub enum OutWrite {
    /// Take at most this many frames.
    Take(usize),
    /// Report a recovered underrun, taking nothing.
    Underrun,
    /// Die with a reason.
    Fatal(&'static str),
}

/// A playback device that records what it was given and follows a script: a
/// write takes what its script says, and everything offered once the script
/// is spent; a drain answers its script, and `Idle` once it is spent.
// TODO(reuse-third-scripted-frames-out-fake): one scripted seam for this
// suite and `reply_playback`'s.
#[derive(Default)]
pub struct FakeOut {
    pub written: Vec<i16>,
    pub writes: VecDeque<OutWrite>,
    pub drains: VecDeque<Result<Drained, PlaybackFault>>,
    pub stop_fails: bool,
    pub write_calls: usize,
    pub drain_calls: usize,
    pub stops: usize,
    /// Writes between a drain's start and the next `Idle` or stop: a caller
    /// that broke the seam's contract.
    pub written_while_draining: usize,
    draining: bool,
}

impl FramesOut for FakeOut {
    fn write_frames(&mut self, samples: &[i16]) -> Result<usize, PlaybackFault> {
        self.write_calls += 1;
        if self.draining {
            self.written_while_draining += 1;
        }
        let offered = samples.len() / OUT_CHANNELS;
        let taken = match self.writes.pop_front() {
            None => offered,
            Some(OutWrite::Take(n)) => n.min(offered),
            Some(OutWrite::Underrun) => return Err(PlaybackFault::Underrun),
            Some(OutWrite::Fatal(why)) => return Err(PlaybackFault::Fatal(why.to_owned())),
        };
        self.written
            .extend_from_slice(&samples[..taken * OUT_CHANNELS]);
        Ok(taken)
    }

    fn drain(&mut self) -> Result<Drained, PlaybackFault> {
        self.drain_calls += 1;
        self.draining = true;
        let answer = self.drains.pop_front().unwrap_or(Ok(Drained::Idle));
        if answer == Ok(Drained::Idle) {
            self.draining = false;
        }
        answer
    }

    fn stop(&mut self) -> Result<(), PlaybackFault> {
        self.stops += 1;
        self.draining = false;
        if self.stop_fails {
            return Err(PlaybackFault::Fatal(
                "scripted: the stream would not stop".into(),
            ));
        }
        Ok(())
    }
}

/// The channels a [`FakeOut`] plays.
pub const OUT_CHANNELS: usize = 2;
