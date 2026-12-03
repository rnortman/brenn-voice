//! A recording read back with the walker and the summary, and held to what a
//! continuous capture's recorder writes: no audio unsent or resent between
//! segments, no break inside one, and no tail but `ended`, `unterminated` or
//! `torn`.

use std::io::Read;
use std::path::Path;

use frame_log::{Cause, FrameLogReader, Step, Summary, walk};
use wire_frames::wide::{LossCause, StreamEndReason};
use wire_frames::wire::{ChannelSource, EndReason};

use crate::{POD_ID, Scripted};

/// `s`, held to what the recorder writes.
pub fn held(s: Summary) -> Summary {
    assert!(
        matches!(s.tail.verdict, "ended" | "unterminated" | "torn"),
        "{:?}",
        s.tail
    );
    assert_eq!(s.hello.channel_source, ChannelSource::Described);
    assert_eq!(s.hello.pod_id.as_str(), POD_ID);
    for seg in &s.segments {
        assert_eq!((seg.not_sent_frames, seg.resent_frames), (0, 0), "{seg:?}");
        assert!(seg.count_check.is_none_or(|c| c == "match"), "{seg:?}");
    }
    for d in &s.discontinuities {
        assert_eq!(d.kind, "loss", "only a Loss frame marks a loss: {d:?}");
    }
    s
}

/// The summary of the log at `path`, [`held`].
pub fn file_summary(path: &Path) -> Summary {
    held(frame_log_file::summarize(path).unwrap())
}

/// The summary of a log in memory, [`held`].
pub fn bytes_summary(bytes: &[u8]) -> Summary {
    held(frame_log::summarize(FrameLogReader::new(bytes).unwrap()).unwrap())
}

/// Every step the walker yields, then the tail's verdict.
pub fn steps<R: Read>(reader: FrameLogReader<R>) -> (Vec<Step>, &'static str) {
    let mut w = walk(reader);
    let steps: Vec<Step> = w.by_ref().map(|s| s.unwrap()).collect();
    (steps, w.tail().unwrap().verdict.name())
}

/// [`steps`] of the log at `path`.
pub fn file_steps(path: &Path) -> (Vec<Step>, &'static str) {
    steps(frame_log_file::open(path).unwrap())
}

/// Every audio frame's bytes are the frames its index names.
pub fn assert_blocks_are_the_delivered_frames(stream: &Scripted<'_>, path: &Path) {
    for step in &file_steps(path).0 {
        if let Step::Audio(a) = step {
            assert_eq!(
                a.pcm,
                stream.expected_bytes(a.first_frame, a.frames),
                "audio at {}",
                a.first_frame
            );
        }
    }
}

/// Every loss: its cause, where and how long.
pub fn gaps(s: &Summary) -> Vec<(LossCause, u64, Option<u64>)> {
    s.discontinuities
        .iter()
        .map(|d| match d.cause {
            Some(Cause::Loss(c)) => (c, d.at_frame, d.frames),
            other => panic!("a loss with cause {other:?}"),
        })
        .collect()
}

/// The stream end's reason, if the log has one.
pub fn end_reason(s: &Summary) -> Option<StreamEndReason> {
    s.end.as_ref().map(|e| e.reason)
}

/// Each segment's base, frames and end.
pub fn segments(s: &Summary) -> Vec<(u64, u64, Option<EndReason>)> {
    s.segments
        .iter()
        .map(|g| (g.base_frame, g.frames, g.end))
        .collect()
}

/// Every audio step of a log in memory: its first frame, frames and bytes.
pub fn audio_in(bytes: &[u8]) -> Vec<(u64, u64, Vec<u8>)> {
    steps(FrameLogReader::new(bytes).unwrap())
        .0
        .into_iter()
        .filter_map(|s| match s {
            Step::Audio(a) => Some((a.first_frame, a.frames, a.pcm.to_vec())),
            _ => None,
        })
        .collect()
}
