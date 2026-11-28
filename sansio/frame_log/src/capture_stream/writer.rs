//! Writing a capture's frame log. The frames of one item go out in one write
//! and are flushed, so the file is always whole items and at most one torn
//! one. After a write fails the writer refuses everything until the file is
//! cut back to the end of the last whole item.

use std::io::{self, Write};

use crate::LogMeta;
use wire_frames::wide::{MAX_WIDE_FRAME_BYTES, encode_wide};

use super::Truncate;
use super::framer::{Block, Event, Framer, Stamped};

/// Writes one capture's frame log, framing each item with a [`Framer`].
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
        let mut buf = Vec::new();
        crate::write_header(&mut buf, meta)?;
        for (stamp, frame) in prelude {
            append(&mut buf, &mut scratch, *stamp, frame)?;
        }
        dest.write_all(&buf)?;
        dest.flush()?;
        Ok(FrameWriter {
            dest,
            framer,
            offset: buf.len() as u64,
            failed: false,
            ended: false,
            scratch,
        })
    }

    /// Write one block's frames. A block whose PCM is not whole frames, or
    /// one after the capture's end, is `InvalidInput` and nothing is written.
    pub fn block(&mut self, block: Block) -> io::Result<()> {
        self.refuse_after_end()?;
        let frame_bytes = self.framer.frame_bytes();
        if !block.pcm.len().is_multiple_of(frame_bytes) {
            return Err(invalid_input(format!(
                "a block of {} bytes is not whole {frame_bytes}-byte frames",
                block.pcm.len()
            )));
        }
        let mut next = self.framer;
        let frames = next.block(block);
        self.write(&frames)?;
        self.framer = next;
        Ok(())
    }

    /// Write one event's frames. An event after the capture's end is
    /// `InvalidInput` and nothing is written.
    // TODO(correctness-framer-writes-records-the-format-reader-refuses-as-corrupt):
    // a loss or end whose index is not the stream's position is written as
    // given.
    pub fn event(&mut self, mono_us: u64, event: Event) -> io::Result<()> {
        self.refuse_after_end()?;
        let ends = matches!(event, Event::End(_));
        let mut next = self.framer;
        let frames = next.event(mono_us, event);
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

    /// The index after the last frame the log accounts for.
    pub fn position(&self) -> u64 {
        self.framer.position()
    }

    pub fn get_ref(&self) -> &D {
        &self.dest
    }

    /// Encode `frames` as records and write them whole, then flush. A frame
    /// that cannot be encoded is `InvalidInput` and nothing is written; any
    /// error after that marks the writer failed, since part of the item may
    /// have reached the file.
    fn write(&mut self, frames: &[Stamped]) -> io::Result<()> {
        if self.failed {
            return Err(io::Error::other(
                "an earlier write failed; the log must be cut back to its last whole item \
                 before anything more is written",
            ));
        }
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
    use crate::capture_stream::framer::{End, prelude};
    use crate::capture_stream::granted::Granted;
    use crate::{HostMicros, LogItem};
    use audio_input::SampleFormat;
    use wire_frames::wide::StreamEndReason;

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
}
