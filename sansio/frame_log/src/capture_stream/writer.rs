//! Writing a capture's frame log. The frames of one item go out in one write
//! and are flushed, so the file is always whole items and at most one torn
//! one. After a write fails the writer refuses everything until the file is
//! cut back to the end of the last whole item.

use std::io::{self, Write};

use crate::LogMeta;
use wire_frames::wide::{MAX_WIDE_FRAME_BYTES, encode_wide};

use super::Truncate;
use super::framer::{Block, Event, Framer, Misplaced, Stamped};

/// Writes one capture's frame log, framing each item with a [`Framer`].
///
/// One stream on one clock in one epoch, across every file it rolls to:
/// indices run on, and it reads no clock; every reading it writes is one it
/// was handed.
pub struct FrameWriter<D: Write> {
    dest: D,
    /// The segment state after the last item written whole.
    framer: Framer,
    /// The file offset just past the last item written whole.
    offset: u64,
    /// A write failed and may have left part of an item after `offset`.
    failed: bool,
    /// The capture's end has been written; nothing may follow it.
    ended: bool,
    /// One encoded frame, before it is put in its record.
    scratch: Vec<u8>,
}

fn invalid_input(msg: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg)
}

impl<D: Write> FrameWriter<D> {
    /// Write the header and the stream's prelude in one write, and flush. A
    /// header or frame that cannot be encoded is `InvalidData` or
    /// `InvalidInput`, and nothing is written.
    ///
    /// `dest` must be empty: [`truncate_to_last_item`](Self::truncate_to_last_item)
    /// cuts it back to offsets counted from the first byte written here.
    pub fn new(
        mut dest: D,
        meta: &LogMeta,
        prelude: &[Stamped],
        framer: Framer,
    ) -> io::Result<Self> {
        let mut scratch = vec![0; MAX_WIDE_FRAME_BYTES + 2];
        let offset = write_head(&mut dest, &mut scratch, meta, prelude)?;
        Ok(FrameWriter {
            dest,
            framer,
            offset,
            failed: false,
            ended: false,
            scratch,
        })
    }

    /// Carry the log on in `next`, which must be empty: write the header and
    /// the prelude to it in one write and flush, as [`new`](Self::new) does.
    /// On success the writer is on `next` with no segment open, the position
    /// and the next segment id run on, and the old destination is returned as
    /// it was after its last whole item: no segment end, no capture end.
    ///
    /// On failure the writer is unchanged and still on its old destination,
    /// and `next` is handed back with whatever part of the head reached it.
    /// Refused, with nothing written, after the capture's end and while a
    /// failed write has not been cut back.
    pub fn roll(
        &mut self,
        mut next: D,
        meta: &LogMeta,
        prelude: &[Stamped],
    ) -> Result<D, (io::Error, D)> {
        if let Err(e) = self
            .refuse_after_end()
            .and_then(|()| self.refuse_after_failure())
        {
            return Err((e, next));
        }
        match write_head(&mut next, &mut self.scratch, meta, prelude) {
            Ok(offset) => {
                self.offset = offset;
                self.framer.drop_open_segment();
                Ok(std::mem::replace(&mut self.dest, next))
            }
            Err(e) => Err((e, next)),
        }
    }

    /// Write one block's frames. A block whose PCM is not whole frames, one
    /// whose end overflows, or one after the capture's end, is `InvalidInput`
    /// and nothing is written.
    pub fn block(&mut self, block: Block) -> io::Result<()> {
        self.refuse_after_end()?;
        let frame_bytes = self.framer.frame_bytes();
        if !block.pcm.len().is_multiple_of(frame_bytes) {
            return Err(invalid_input(format!(
                "a block of {} bytes is not whole {frame_bytes}-byte frames",
                block.pcm.len()
            )));
        }
        let frames = (block.pcm.len() / frame_bytes) as u64;
        if block.first_frame.checked_add(frames).is_none() {
            return Err(invalid_input(format!(
                "a block of {frames} frames at index {} ends past the last index a log can state",
                block.first_frame
            )));
        }
        let mut next = self.framer;
        let frames = next.block(block);
        self.write(&frames)?;
        self.framer = next;
        Ok(())
    }

    /// Write one event's frames. An event after the capture's end, a loss or
    /// end whose index is not the stream's position, and a measured loss
    /// whose end overflows are `InvalidInput`: nothing is written and the
    /// writer takes the next item. Before the first block or event any index
    /// is the position.
    pub fn event(&mut self, mono_us: u64, event: Event) -> io::Result<()> {
        self.refuse_after_end()?;
        let (ends, what) = match event {
            Event::Gap(_) => (false, "a loss"),
            Event::End(_) => (true, "an end"),
        };
        let mut next = self.framer;
        let frames = next.event(mono_us, event).map_err(|m| {
            invalid_input(match m {
                Misplaced::Index { expected, found } => {
                    format!("{what} at index {found} where the stream's position is {expected}")
                }
                Misplaced::Overflow { at_frame, frames } => format!(
                    "a loss of {frames} frames at index {at_frame} ends past the last index \
                     a log can state"
                ),
            })
        })?;
        self.write(&frames)?;
        self.framer = next;
        self.ended = ends;
        Ok(())
    }

    fn refuse_after_end(&self) -> io::Result<()> {
        if self.ended {
            return Err(invalid_input(
                "the capture's end has been written; nothing may follow it".to_owned(),
            ));
        }
        Ok(())
    }

    fn refuse_after_failure(&self) -> io::Result<()> {
        if self.failed {
            return Err(io::Error::other(
                "an earlier write failed; the log must be cut back to its last whole item \
                 before anything more is written",
            ));
        }
        Ok(())
    }

    /// The index after the last frame the log accounts for, a frame index of
    /// the capture clock in the recording's epoch.
    pub fn position(&self) -> u64 {
        self.framer.position()
    }

    /// The destination's length as written: the offset just past the last
    /// whole item, counted from the first byte of its header.
    pub fn bytes(&self) -> u64 {
        self.offset
    }

    pub fn get_ref(&self) -> &D {
        &self.dest
    }

    /// Encode `frames` as records and write them whole, then flush. A frame
    /// that cannot be encoded is `InvalidInput` and nothing is written; any
    /// error after that marks the writer failed, since part of the item may
    /// have reached the file.
    fn write(&mut self, frames: &[Stamped]) -> io::Result<()> {
        self.refuse_after_failure()?;
        let mut buf = Vec::new();
        for (stamp, frame) in frames {
            append(&mut buf, &mut self.scratch, *stamp, frame)?;
        }
        match self.dest.write_all(&buf).and_then(|()| self.dest.flush()) {
            Ok(()) => {
                self.offset += buf.len() as u64;
                Ok(())
            }
            Err(e) => {
                self.failed = true;
                Err(e)
            }
        }
    }
}

impl<D: Write + Truncate> FrameWriter<D> {
    /// Cut the file back to the end of the last whole item, dropping any part
    /// of one a failed write left, so the next item follows it directly. The
    /// writer accepts items again only once this succeeds.
    pub fn truncate_to_last_item(&mut self) -> io::Result<()> {
        self.dest.truncate(self.offset)?;
        self.failed = false;
        Ok(())
    }
}

/// Write the header and `prelude` to `dest` in one write, and flush. Returns
/// the bytes written. A header or frame that cannot be encoded writes nothing.
fn write_head<D: Write>(
    dest: &mut D,
    scratch: &mut [u8],
    meta: &LogMeta,
    prelude: &[Stamped],
) -> io::Result<u64> {
    let mut buf = Vec::new();
    crate::write_header(&mut buf, meta)?;
    for (stamp, frame) in prelude {
        append(&mut buf, scratch, *stamp, frame)?;
    }
    dest.write_all(&buf)?;
    dest.flush()?;
    Ok(buf.len() as u64)
}

/// Encode `frame` and append it to `buf` as one record stamped `stamp`.
fn append(
    buf: &mut Vec<u8>,
    scratch: &mut [u8],
    stamp: crate::HostMicros,
    frame: &wire_frames::wide::WideFrame,
) -> io::Result<()> {
    let n = encode_wide(frame, scratch)
        .map_err(|e| invalid_input(format!("encoding a frame failed: {e:?}")))?;
    crate::write_record(buf, stamp, &scratch[..n])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture_stream::framer::{End, Gap, prelude};
    use crate::capture_stream::granted::Granted;
    use crate::{HostMicros, LogItem, Verdict};
    use audio_input::SampleFormat;
    use wire_frames::wide::{LossCause, StreamEndReason};

    fn granted() -> Granted {
        Granted {
            rate_hz: 1000,
            channels: 1,
            sample_format: SampleFormat::S16Le,
            period_frames: 10,
            buffer_frames: 160,
        }
    }

    fn meta() -> LogMeta {
        LogMeta {
            build_id: "b".to_owned(),
            created_epoch_us: HostMicros(1),
            conn_seq: 0,
            rolled_from: None,
            capture: None,
        }
    }

    /// A destination that takes `allow` writes, then refuses every one; that
    /// takes at most `bytes_left` bytes, the last of them as part of a write;
    /// and whose flush fails while `fail_flush` is set.
    #[derive(Debug)]
    struct Dest {
        bytes: Vec<u8>,
        allow: usize,
        bytes_left: usize,
        fail_flush: bool,
    }

    impl Write for Dest {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.allow == 0 || self.bytes_left == 0 {
                return Err(io::Error::other("refused"));
            }
            self.allow -= 1;
            let n = buf.len().min(self.bytes_left);
            self.bytes_left -= n;
            self.bytes.extend_from_slice(&buf[..n]);
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            if self.fail_flush {
                return Err(io::Error::other("flush refused"));
            }
            Ok(())
        }
    }

    impl Truncate for Dest {
        fn truncate(&mut self, len: u64) -> io::Result<()> {
            self.bytes.truncate(len as usize);
            Ok(())
        }
    }

    fn block(first_frame: u64, bytes: usize) -> Block {
        Block {
            mono_us: 100_000,
            wall_us: HostMicros(5),
            first_frame,
            backlog_frames: 0,
            pcm: vec![1; bytes],
            front_end_dropped: None,
        }
    }

    fn writer(allow: usize) -> FrameWriter<Dest> {
        let g = granted();
        let prelude = prelude("p", &g, &["m".to_owned()], 0, HostMicros(1)).unwrap();
        FrameWriter::new(
            Dest {
                bytes: Vec::new(),
                allow,
                bytes_left: usize::MAX,
                fail_flush: false,
            },
            &meta(),
            &prelude,
            Framer::new(&g),
        )
        .unwrap()
    }

    /// The records of the destination's bytes.
    fn records(bytes: &[u8]) -> usize {
        crate::FrameLogReader::new(bytes)
            .unwrap()
            .map(|i| match i.unwrap() {
                LogItem::Record { .. } => 1,
                LogItem::TornTail => panic!("torn"),
            })
            .sum()
    }

    #[test]
    fn the_header_and_prelude_are_one_write_and_each_item_another() {
        let mut w = writer(3);
        assert_eq!(records(&w.get_ref().bytes), 2);
        w.block(block(0, 20)).unwrap();
        w.block(block(10, 20)).unwrap();
        // start, audio, read; audio, read.
        assert_eq!(records(&w.get_ref().bytes), 7);
        assert_eq!(w.position(), 20);
    }

    #[test]
    fn a_frame_that_does_not_encode_writes_nothing_and_does_not_latch() {
        let mut w = writer(usize::MAX);
        let before = w.get_ref().bytes.len();
        let err = w.block(block(0, MAX_WIDE_FRAME_BYTES)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(w.get_ref().bytes.len(), before);
        // The refused block opened no segment: the next one opens it.
        w.block(block(0, 20)).unwrap();
        assert_eq!(records(&w.get_ref().bytes), 5);
    }

    #[test]
    fn a_failed_write_latches_until_the_log_is_cut_back_and_keeps_the_segment_state() {
        let mut w = writer(1);
        assert!(w.block(block(0, 20)).is_err());
        assert!(!w.get_ref().bytes.is_empty());
        w.dest.allow = usize::MAX;
        assert!(w.block(block(0, 20)).is_err(), "latched");
        w.truncate_to_last_item().unwrap();
        assert_eq!(records(&w.get_ref().bytes), 2);
        // The failed block's segment never reached the log, so the end opens
        // no segment end.
        w.event(
            9,
            Event::End(End {
                reason: StreamEndReason::WriteFailed,
                at_frame: w.position(),
                wall_us: HostMicros(9),
                detail: "refused".to_owned(),
            }),
        )
        .unwrap();
        assert_eq!(records(&w.get_ref().bytes), 3);
        assert_eq!(w.position(), 0);
    }

    #[test]
    fn a_torn_item_or_a_failed_flush_is_cut_back_to_the_last_whole_item() {
        let mut w = writer(usize::MAX);
        w.block(block(0, 20)).unwrap();
        let whole = w.get_ref().bytes.clone();
        w.dest.bytes_left = 7;
        assert!(w.block(block(10, 20)).is_err());
        assert_eq!(w.get_ref().bytes.len(), whole.len() + 7);
        w.dest.bytes_left = usize::MAX;
        assert!(w.block(block(10, 20)).is_err(), "latched");
        w.truncate_to_last_item().unwrap();
        assert_eq!(w.get_ref().bytes, whole);
        w.block(block(10, 20)).unwrap();
        assert_eq!(w.get_ref().bytes[..whole.len()], whole[..]);
        // prelude 2; start, audio, read; audio, read.
        assert_eq!(records(&w.get_ref().bytes), 7);
        assert_eq!(w.position(), 20);

        let whole = w.get_ref().bytes.clone();
        w.dest.fail_flush = true;
        assert!(w.block(block(20, 20)).is_err());
        w.dest.fail_flush = false;
        assert!(w.block(block(20, 20)).is_err(), "latched");
        w.truncate_to_last_item().unwrap();
        assert_eq!(w.get_ref().bytes, whole);
        w.block(block(20, 20)).unwrap();
        assert_eq!(records(&w.get_ref().bytes), 9);
        assert_eq!(w.position(), 30);
    }

    #[test]
    fn a_block_of_part_of_a_frame_is_refused_and_does_not_latch() {
        let mut w = writer(usize::MAX);
        let before = w.get_ref().bytes.len();
        let err = w.block(block(0, 21)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(
            err.to_string(),
            "a block of 21 bytes is not whole 2-byte frames"
        );
        assert_eq!(w.get_ref().bytes.len(), before);
        w.block(block(0, 20)).unwrap();
        assert_eq!(records(&w.get_ref().bytes), 5);
        assert_eq!(w.position(), 10);
    }

    #[test]
    fn nothing_is_written_after_the_end() {
        let end = |at_frame| {
            Event::End(End {
                reason: StreamEndReason::Stopped,
                at_frame,
                wall_us: HostMicros(9),
                detail: String::new(),
            })
        };
        let mut w = writer(usize::MAX);
        w.block(block(0, 20)).unwrap();
        w.event(9, end(10)).unwrap();
        let ended = w.get_ref().bytes.clone();
        let err = w.block(block(10, 20)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        let err = w.event(10, end(10)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(w.get_ref().bytes, ended);
        // prelude 2; start, audio, read; segment end, capture end.
        assert_eq!(records(&w.get_ref().bytes), 7);
    }

    fn loss(at_frame: u64, frames: Option<u64>) -> Event {
        Event::Gap(Gap {
            cause: if frames.is_some() {
                LossCause::WriterBacklog
            } else {
                LossCause::Overrun
            },
            at_frame,
            frames,
            wall_us: HostMicros(8),
            detail: String::new(),
        })
    }

    fn end(at_frame: u64) -> Event {
        Event::End(End {
            reason: StreamEndReason::Stopped,
            at_frame,
            wall_us: HostMicros(9),
            detail: String::new(),
        })
    }

    /// The verdict the format's reader gives the destination's bytes.
    fn verdict(bytes: &[u8]) -> Verdict {
        let mut walk = crate::walk(crate::FrameLogReader::new(bytes).unwrap());
        for step in walk.by_ref() {
            step.unwrap();
        }
        walk.tail().unwrap().verdict.clone()
    }

    #[test]
    fn a_loss_off_the_position_is_refused_and_nothing_is_written() {
        let mut w = writer(usize::MAX);
        w.block(block(0, 20)).unwrap();
        let before = w.get_ref().bytes.clone();
        for event in [loss(9, None), loss(11, None), loss(11, Some(5))] {
            let err = w.event(3, event).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
            assert!(err.to_string().starts_with("a loss at index "), "{err}");
        }
        let err = w.event(3, loss(9, None)).unwrap_err();
        assert_eq!(
            err.to_string(),
            "a loss at index 9 where the stream's position is 10"
        );
        assert_eq!(w.get_ref().bytes, before);
        assert_eq!(w.position(), 10);
    }

    #[test]
    fn an_end_off_the_position_is_refused_and_nothing_is_written() {
        let mut w = writer(usize::MAX);
        w.block(block(0, 20)).unwrap();
        w.event(3, loss(10, Some(5))).unwrap();
        let before = w.get_ref().bytes.clone();
        let err = w.event(4, end(10)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(
            err.to_string(),
            "an end at index 10 where the stream's position is 15"
        );
        assert_eq!(w.get_ref().bytes, before);
        // A refused end does not end the log.
        w.block(block(15, 20)).unwrap();
        assert_eq!(w.position(), 25);
    }

    #[test]
    fn a_first_loss_or_end_at_any_index_is_taken() {
        let mut w = writer(usize::MAX);
        w.event(3, loss(500, None)).unwrap();
        assert_eq!(w.position(), 500);
        w.event(4, loss(500, Some(20))).unwrap();
        assert_eq!(w.position(), 520);
        w.block(block(520, 20)).unwrap();
        w.event(5, end(530)).unwrap();
        assert_eq!(verdict(&w.get_ref().bytes), Verdict::Ended);

        let mut w = writer(usize::MAX);
        w.event(3, end(77)).unwrap();
        assert_eq!(verdict(&w.get_ref().bytes), Verdict::Ended);

        let mut w = writer(usize::MAX);
        w.event(3, loss(40, Some(10))).unwrap();
        assert_eq!(w.position(), 50);
        w.event(4, end(50)).unwrap();
        assert_eq!(verdict(&w.get_ref().bytes), Verdict::Ended);
    }

    #[test]
    fn a_measured_loss_that_overflows_is_refused() {
        let mut w = writer(usize::MAX);
        let before = w.get_ref().bytes.clone();
        let err = w.event(3, loss(u64::MAX - 1, Some(2))).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(
            err.to_string(),
            format!(
                "a loss of 2 frames at index {} ends past the last index a log can state",
                u64::MAX - 1
            )
        );
        assert_eq!(w.get_ref().bytes, before);
        // The refusal set no position: the next event's index is taken.
        w.event(4, loss(3, None)).unwrap();
        assert_eq!(w.position(), 3);
    }

    #[test]
    fn a_block_that_overflows_is_refused() {
        let mut w = writer(usize::MAX);
        let before = w.get_ref().bytes.clone();
        let err = w.block(block(u64::MAX - 9, 22)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(
            err.to_string(),
            format!(
                "a block of 11 frames at index {} ends past the last index a log can state",
                u64::MAX - 9
            )
        );
        assert_eq!(w.get_ref().bytes, before);
        // The refusal set no position and did not latch: a block ending at
        // the last index is taken.
        w.block(block(u64::MAX - 10, 20)).unwrap();
        assert_eq!(w.position(), u64::MAX);
    }

    fn dest(allow: usize) -> Dest {
        Dest {
            bytes: Vec::new(),
            allow,
            bytes_left: usize::MAX,
            fail_flush: false,
        }
    }

    fn head() -> [Stamped; 2] {
        prelude("p", &granted(), &["m".to_owned()], 0, HostMicros(1)).unwrap()
    }

    #[test]
    fn bytes_is_the_length_up_to_the_last_whole_item() {
        let mut w = writer(usize::MAX);
        assert_eq!(w.bytes(), w.get_ref().bytes.len() as u64);
        w.block(block(0, 20)).unwrap();
        let whole = w.get_ref().bytes.len() as u64;
        assert_eq!(w.bytes(), whole);
        w.dest.bytes_left = 7;
        assert!(w.block(block(10, 20)).is_err());
        assert_eq!(w.bytes(), whole);
        assert_eq!(w.get_ref().bytes.len() as u64, whole + 7);
    }

    #[test]
    fn a_roll_moves_to_the_next_destination_and_returns_the_old_one_whole() {
        let mut w = writer(usize::MAX);
        w.block(block(0, 20)).unwrap();
        let first = w.get_ref().bytes.clone();
        let old = w.roll(dest(usize::MAX), &meta(), &head()).unwrap();
        assert_eq!(old.bytes, first, "nothing is added to the old destination");
        assert_eq!(records(&w.get_ref().bytes), 2);
        assert_eq!(w.bytes(), w.get_ref().bytes.len() as u64);
        assert_eq!(w.position(), 10);
        // The new destination opens its own segment at the position.
        w.block(block(10, 20)).unwrap();
        assert_eq!(records(&w.get_ref().bytes), 5);
        w.event(9, end(20)).unwrap();
        assert_eq!(verdict(&w.get_ref().bytes), Verdict::Ended);
        assert_eq!(verdict(&old.bytes), Verdict::Unterminated);
    }

    #[test]
    fn a_roll_whose_head_fails_leaves_the_writer_on_the_old_destination() {
        let mut w = writer(usize::MAX);
        w.block(block(0, 20)).unwrap();
        let before = w.get_ref().bytes.clone();
        let (err, next) = w.roll(dest(0), &meta(), &head()).unwrap_err();
        assert_eq!(err.to_string(), "refused");
        assert!(next.bytes.is_empty());
        assert_eq!(w.get_ref().bytes, before);
        assert_eq!(w.bytes(), before.len() as u64);

        // A head cut short is handed back as it is.
        let mut short = dest(usize::MAX);
        short.bytes_left = 5;
        let (_, next) = w.roll(short, &meta(), &head()).unwrap_err();
        assert_eq!(next.bytes.len(), 5);

        // A failed flush fails the roll.
        let mut unflushed = dest(usize::MAX);
        unflushed.fail_flush = true;
        assert!(w.roll(unflushed, &meta(), &head()).is_err());

        // The old destination still takes the segment's items and an end.
        w.block(block(10, 20)).unwrap();
        w.event(9, end(20)).unwrap();
        assert_eq!(verdict(&w.get_ref().bytes), Verdict::Ended);
        // prelude 2; start, audio, read; audio, read; segment end, capture end.
        assert_eq!(records(&w.get_ref().bytes), 9);
    }

    #[test]
    fn a_roll_is_refused_after_the_end_and_while_a_failed_write_is_not_cut_back() {
        let mut w = writer(usize::MAX);
        w.block(block(0, 20)).unwrap();
        w.dest.bytes_left = 7;
        assert!(w.block(block(10, 20)).is_err());
        w.dest.bytes_left = usize::MAX;
        let (err, next) = w.roll(dest(usize::MAX), &meta(), &head()).unwrap_err();
        assert!(
            err.to_string().starts_with("an earlier write failed"),
            "{err}"
        );
        assert!(next.bytes.is_empty());
        w.truncate_to_last_item().unwrap();
        w.event(9, end(10)).unwrap();
        let (err, next) = w.roll(dest(usize::MAX), &meta(), &head()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(next.bytes.is_empty());
    }

    #[test]
    fn a_rightly_placed_item_after_a_refusal_is_written() {
        let mut w = writer(usize::MAX);
        w.block(block(0, 20)).unwrap();
        assert!(w.event(3, loss(4, None)).is_err());
        assert!(w.event(3, end(4)).is_err());
        w.event(3, loss(10, None)).unwrap();
        w.block(block(10, 20)).unwrap();
        w.event(4, loss(20, Some(10))).unwrap();
        w.block(block(30, 20)).unwrap();
        w.event(5, end(40)).unwrap();
        assert_eq!(verdict(&w.get_ref().bytes), Verdict::Ended);
    }
}
