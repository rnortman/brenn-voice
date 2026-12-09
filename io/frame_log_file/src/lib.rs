//! Frame logs as files.
//!
//! - [`FrameLogWriter`]: a frame log written to a file, renamed and rolled to
//!   a fresh file.
//! - [`open`]: a frame log read from a file by path.
//! - [`summarize`]: what the frame log at a path holds.
//! - [`list`], [`select`], [`walk_recording`] and [`summarize_recording`]: a
//!   recording of one or more files by path, read as one; a directory is
//!   listed without the recorder's lock.
//! - [`first_frame`]: the first index a recording's surviving files state.
//! - [`LogFile`]: a file as a capture writer's destination, which can be cut
//!   back.
//! - [`host_micros_now`]: the wall clock as a record's stamp.
//!
//! [`FrameLogWriter`] writes a frame log to a file and rolls it to a fresh
//! one. It is policy-free: *when* to roll or prune is the embedder's call
//! (rolls are legal only between segments, which needs session state this
//! writer must not know). Buffered writes are flushed by the embedder at
//! segment close and on roll/finish; there is no fsync — a frame log is a
//! debugging/training corpus, not a durable ledger. A crash of the process
//! loses at most the in-progress segment; power loss or a kernel crash also
//! loses whatever the kernel has not yet written back, closed segments and
//! newly created or renamed files included.
//!
//! The format, and the reader over any `Read`, are `frame_log`'s.
//!
//! **Clocks.** Every stamp here is the writing host's `CLOCK_REALTIME`,
//! which may step; nothing here reads or compares any other clock, and frame
//! indices pass through as bytes it does not read.

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

mod recording;

pub use recording::{
    FileOpener, RecordingWalk, RunFound, SelectFailure, Selected, first_frame, list, select,
    summarize_recording, walk_recording,
};

use frame_log::capture_stream::Truncate;
use frame_log::{
    FrameLogError, FrameLogReader, HostMicros, LogMeta, Summary, SummaryError, write_header,
    write_record,
};

/// Append-only writer for one frame log. Takes explicit paths and timestamps;
/// it reads no clock and makes no roll/prune decisions.
pub struct FrameLogWriter {
    writer: BufWriter<File>,
    path: PathBuf,
    bytes: u64,
    created: HostMicros,
    /// The connection's `Hello` record, retained so a roll can re-emit it as
    /// the first record of the new log — every rolled log replays standalone.
    hello: Option<(HostMicros, Vec<u8>)>,
}

impl FrameLogWriter {
    /// Create a new frame log at `path`, writing the header immediately.
    /// Uses `create_new`: a path collision surfaces as `AlreadyExists` rather
    /// than silently truncating an existing capture. A `meta` the format
    /// refuses is `InvalidData` and no file is made.
    pub fn create(path: &Path, meta: LogMeta) -> io::Result<Self> {
        let mut head = Vec::new();
        let bytes = write_header(&mut head, &meta)?;
        let writer = create_with(path, &head)?;
        let created = meta.created_epoch_us;
        Ok(FrameLogWriter {
            writer,
            path: path.to_path_buf(),
            bytes,
            created,
            hello: None,
        })
    }

    /// Append one framed wire frame's exact bytes with its host receive time,
    /// the host's wall clock.
    /// A payload outside `1..=65535` bytes is `InvalidInput` and nothing is
    /// written. After any other error part of the record may be in the file,
    /// and a record appended after it would not read back: do not append to
    /// this writer again.
    // TODO(errhandling-frame-log-writer-keeps-appending-after-a-torn-record):
    // refuse or cut back after a failed write instead of relying on the caller.
    pub fn append(&mut self, host_rx: HostMicros, payload: &[u8]) -> io::Result<()> {
        self.bytes += write_record(&mut self.writer, host_rx, payload)?;
        Ok(())
    }

    /// Retain the connection's `Hello` record for re-emission on roll. Does not
    /// itself write (the `Hello` is also captured by the normal `append` tap).
    /// A payload `append` would refuse is refused by the next roll.
    pub fn note_hello(&mut self, host_rx: HostMicros, payload: &[u8]) {
        self.hello = Some((host_rx, payload.to_vec()));
    }

    /// Rename the underlying file. The open handle keeps writing. A file
    /// already at `path` is replaced, as [`fs::rename`] replaces it.
    // TODO(correctness-rename-to-silently-replaces-an-existing-log): refuse an
    // existing destination, as `create` and `roll_to` do.
    pub fn rename_to(&mut self, path: &Path) -> io::Result<()> {
        fs::rename(&self.path, path)?;
        self.path = path.to_path_buf();
        Ok(())
    }

    /// Flush buffered writes to the file.
    pub fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }

    /// Close the current file and open a fresh one at `path`, writing a new
    /// header (with `rolled_from` set to the prior log's name) and re-emitting
    /// the retained `Hello` record first. Legal only between segments. Uses
    /// `create_new`, as `create` does. On any error no new file is left and
    /// the writer stays on the current log.
    pub fn roll_to(&mut self, path: &Path, mut meta: LogMeta) -> io::Result<()> {
        self.writer.flush()?;
        meta.rolled_from = Some(file_name_string(&self.path));

        let mut head = Vec::new();
        let mut bytes = write_header(&mut head, &meta)?;
        if let Some((host_rx, payload)) = &self.hello {
            bytes += write_record(&mut head, *host_rx, payload)?;
        }
        let writer = create_with(path, &head)?;
        let created = meta.created_epoch_us;

        self.writer = writer;
        self.path = path.to_path_buf();
        self.created = created;
        self.bytes = bytes;
        Ok(())
    }

    /// Total bytes written to the current file (header + records).
    pub fn bytes_written(&self) -> u64 {
        self.bytes
    }

    /// Microseconds since this log was created, per the caller-supplied `now`.
    /// A `now` earlier than creation (NTP step) clamps to 0. Both are the
    /// host's wall clock, so a step of it moves the age.
    pub fn age(&self, now: HostMicros) -> u64 {
        now.checked_delta(self.created).unwrap_or(0)
    }

    /// Flush and close.
    pub fn finish(mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

/// Create the file at `path`, failing if one exists, and write `head` to it.
/// If the write fails the file is removed and the write's error returned.
fn create_with(path: &Path, head: &[u8]) -> io::Result<BufWriter<File>> {
    let mut file = File::create_new(path)?;
    if let Err(e) = file.write_all(head) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(e);
    }
    Ok(BufWriter::new(file))
}

fn file_name_string(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Open the frame log at `path`, buffered, and validate its header. Bad magic,
/// an unknown format version, or metadata that does not parse or whose
/// `capture` breaks the format's rules is a hard error here.
pub fn open(path: &Path) -> Result<FrameLogReader<BufReader<File>>, FrameLogError> {
    let file = File::open(path)?;
    FrameLogReader::new(BufReader::new(file))
}

/// What the frame log at `path` holds. A file that will not open, and a header
/// that cannot be read or is refused, are [`SummaryError::Open`].
pub fn summarize(path: &Path) -> Result<Summary, SummaryError> {
    frame_log::summarize(open(path).map_err(SummaryError::Open)?)
}

/// A file as a capture writer's destination: writes go straight to the file,
/// and [`Truncate`] cuts it back. The file must be empty when a capture writer
/// is made over it, as [`File::create_new`] leaves it: the writer cuts back to
/// offsets counted from the first byte it wrote. Do not put a buffer between a
/// writer and a `LogFile`: a cut-back would leave the buffer's bytes
/// unaccounted for.
pub struct LogFile(pub File);

impl Write for LogFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl Truncate for LogFile {
    fn truncate(&mut self, len: u64) -> io::Result<()> {
        self.0.set_len(len)?;
        self.0.seek(SeekFrom::Start(len))?;
        Ok(())
    }
}

/// Current wall time, `CLOCK_REALTIME`, as microseconds since the UNIX epoch.
/// Disciplined by time sync and able to step; a step is a break of that clock
/// and is not reported here.
///
/// # Panics
///
/// On a clock that reads before 1970, which is a clock set back past the
/// epoch. A clock that was never set reads 1970 plus the time since boot and
/// is returned as read.
pub fn host_micros_now() -> HostMicros {
    HostMicros(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("CLOCK_REALTIME read before 1970")
            .as_micros() as u64,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use frame_log::capture_stream::{Block, End, Event, Granted, Recording, SampleFormat};
    use frame_log::container::{MAX_PAYLOAD, RECORD_HEADER_BYTES};
    use frame_log::{
        BuildSource, Device, DeviceControl, Epoch, LogItem, Timebase, WriterBuild, WriterInfo,
    };
    use std::fs::OpenOptions;
    use wire_frames::wide::StreamEndReason;

    fn meta(conn_seq: u64) -> LogMeta {
        LogMeta {
            build_id: "test-build".to_string(),
            created_epoch_us: HostMicros(1_700_000_000_000_000),
            conn_seq,
            rolled_from: None,
            capture: None,
        }
    }

    fn records(path: &Path) -> Vec<LogItem> {
        open(path).unwrap().map(|r| r.unwrap()).collect()
    }

    #[test]
    fn roundtrip_header_meta_and_records() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.framelog");

        let mut w = FrameLogWriter::create(&path, meta(1)).unwrap();
        w.append(HostMicros(10), &[1, 2, 3]).unwrap();
        w.append(HostMicros(20), &[4, 5]).unwrap();
        w.finish().unwrap();

        let reader = open(&path).unwrap();
        assert_eq!(reader.meta(), &meta(1));
        let items: Vec<_> = reader.map(|r| r.unwrap()).collect();
        assert_eq!(
            items,
            vec![
                LogItem::Record {
                    host_rx: HostMicros(10),
                    payload: vec![1, 2, 3],
                },
                LogItem::Record {
                    host_rx: HostMicros(20),
                    payload: vec![4, 5],
                },
            ]
        );
    }

    #[test]
    fn append_rejects_empty_and_oversize_payloads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.framelog");
        let mut w = FrameLogWriter::create(&path, meta(1)).unwrap();

        assert_eq!(
            w.append(HostMicros(1), &[]).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        let oversize = vec![0u8; MAX_PAYLOAD + 1];
        assert_eq!(
            w.append(HostMicros(1), &oversize).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        w.append(HostMicros(2), &vec![7u8; MAX_PAYLOAD]).unwrap();
        w.finish().unwrap();

        let items = records(&path);
        assert_eq!(
            items,
            vec![LogItem::Record {
                host_rx: HostMicros(2),
                payload: vec![7u8; MAX_PAYLOAD],
            }]
        );
    }

    #[test]
    fn torn_final_record_yields_torn_tail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.framelog");
        let mut w = FrameLogWriter::create(&path, meta(1)).unwrap();
        w.append(HostMicros(10), &[1, 2, 3]).unwrap();
        w.finish().unwrap();

        // Append a partial record header (fewer than RECORD_HEADER_BYTES).
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&[0xAA, 0xBB, 0xCC])
            .unwrap();

        let items = records(&path);
        assert_eq!(
            items,
            vec![
                LogItem::Record {
                    host_rx: HostMicros(10),
                    payload: vec![1, 2, 3],
                },
                LogItem::TornTail,
            ]
        );
    }

    #[test]
    fn roll_replicates_hello_sets_rolled_from_and_replays_standalone() {
        let dir = tempfile::tempdir().unwrap();
        let path_a = dir.path().join("a.framelog");
        let path_b = dir.path().join("b.framelog");

        let hello = [0xDE, 0xAD, 0xBE, 0xEF];
        let mut w = FrameLogWriter::create(&path_a, meta(1)).unwrap();
        w.append(HostMicros(1), &hello).unwrap();
        w.note_hello(HostMicros(1), &hello);
        w.append(HostMicros(2), &[7, 7, 7]).unwrap();

        w.roll_to(&path_b, meta(1)).unwrap();
        w.append(HostMicros(3), &[9, 9]).unwrap();
        w.finish().unwrap();

        // A still readable, with its own records and no rolled_from.
        let reader_a = open(&path_a).unwrap();
        assert_eq!(reader_a.meta().rolled_from, None);
        let items_a: Vec<_> = reader_a.map(|r| r.unwrap()).collect();
        assert_eq!(
            items_a,
            vec![
                LogItem::Record {
                    host_rx: HostMicros(1),
                    payload: hello.to_vec(),
                },
                LogItem::Record {
                    host_rx: HostMicros(2),
                    payload: vec![7, 7, 7],
                },
            ]
        );

        // B replays standalone: Hello re-emitted first, rolled_from set to A.
        let reader_b = open(&path_b).unwrap();
        assert_eq!(reader_b.meta().rolled_from.as_deref(), Some("a.framelog"));
        let items_b: Vec<_> = reader_b.map(|r| r.unwrap()).collect();
        assert_eq!(
            items_b,
            vec![
                LogItem::Record {
                    host_rx: HostMicros(1),
                    payload: hello.to_vec(),
                },
                LogItem::Record {
                    host_rx: HostMicros(3),
                    payload: vec![9, 9],
                },
            ]
        );
    }

    #[test]
    fn rename_to_moves_file_and_roll_chain_uses_renamed_name() {
        let dir = tempfile::tempdir().unwrap();
        let conn = dir.path().join("conn.framelog");
        let named = dir.path().join("pod_named.framelog");
        let rolled = dir.path().join("pod_named_2.framelog");

        let hello = [0xDE, 0xAD];
        let mut w = FrameLogWriter::create(&conn, meta(1)).unwrap();
        w.append(HostMicros(1), &hello).unwrap();
        w.note_hello(HostMicros(1), &hello);
        w.rename_to(&named).unwrap();
        assert!(!conn.exists());
        assert!(named.exists());
        w.append(HostMicros(2), &[7]).unwrap();

        w.roll_to(&rolled, meta(1)).unwrap();
        w.append(HostMicros(3), &[9]).unwrap();
        w.finish().unwrap();

        // rolled_from is the *renamed* name, not the pre-rename conn name.
        let rb = open(&rolled).unwrap();
        assert_eq!(rb.meta().rolled_from.as_deref(), Some("pod_named.framelog"));

        // The renamed log holds its pre- and post-rename records.
        assert_eq!(
            records(&named),
            vec![
                LogItem::Record {
                    host_rx: HostMicros(1),
                    payload: hello.to_vec(),
                },
                LogItem::Record {
                    host_rx: HostMicros(2),
                    payload: vec![7],
                },
            ]
        );
        // The rolled log replays Hello then its own post-roll record.
        assert_eq!(
            records(&rolled),
            vec![
                LogItem::Record {
                    host_rx: HostMicros(1),
                    payload: hello.to_vec(),
                },
                LogItem::Record {
                    host_rx: HostMicros(3),
                    payload: vec![9],
                },
            ]
        );
    }

    #[test]
    fn bytes_written_tracks_header_records_and_roll_reset() {
        let dir = tempfile::tempdir().unwrap();
        let path_a = dir.path().join("a.framelog");
        let path_b = dir.path().join("b.framelog");

        let m = meta(1);
        let header_a = 4 + 2 + 2 + serde_json::to_vec(&m).unwrap().len() as u64;
        let mut w = FrameLogWriter::create(&path_a, m).unwrap();
        assert_eq!(w.bytes_written(), header_a);

        w.append(HostMicros(1), &[1, 2, 3]).unwrap();
        assert_eq!(w.bytes_written(), header_a + RECORD_HEADER_BYTES as u64 + 3);
        w.append(HostMicros(2), &[4, 5]).unwrap();
        assert_eq!(
            w.bytes_written(),
            header_a + 2 * RECORD_HEADER_BYTES as u64 + 3 + 2
        );

        // Roll (no retained Hello) resets to the new header only — the prior
        // total does not carry over.
        w.roll_to(&path_b, meta(1)).unwrap();
        let mut rolled_meta = meta(1);
        rolled_meta.rolled_from = Some("a.framelog".to_string());
        let header_b = 4 + 2 + 2 + serde_json::to_vec(&rolled_meta).unwrap().len() as u64;
        assert_eq!(w.bytes_written(), header_b);
    }

    #[test]
    fn age_is_saturating_micros_since_creation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.framelog");
        let m = LogMeta {
            build_id: "b".to_string(),
            created_epoch_us: HostMicros(100),
            conn_seq: 0,
            rolled_from: None,
            capture: None,
        };
        let w = FrameLogWriter::create(&path, m).unwrap();
        assert_eq!(w.age(HostMicros(250)), 150);
        assert_eq!(w.age(HostMicros(50)), 0);
    }

    #[test]
    fn zero_len_record_stops_iteration_as_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.framelog");
        let mut w = FrameLogWriter::create(&path, meta(1)).unwrap();
        w.append(HostMicros(10), &[1, 2, 3]).unwrap();
        w.finish().unwrap();

        // Append a raw record header explicitly claiming a zero-length payload.
        let mut extra = Vec::new();
        extra.extend_from_slice(&5u64.to_le_bytes());
        extra.extend_from_slice(&0u16.to_le_bytes());
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&extra)
            .unwrap();

        let mut reader = open(&path).unwrap();
        assert_eq!(
            reader.next().unwrap().unwrap(),
            LogItem::Record {
                host_rx: HostMicros(10),
                payload: vec![1, 2, 3],
            }
        );
        assert!(matches!(
            reader.next(),
            Some(Err(FrameLogError::CorruptLength { len: 0 }))
        ));
        assert!(reader.next().is_none());
    }

    /// The exact bytes of a small log, spelled out rather than derived from the
    /// writer, so a change to the framing or the header shows up here.
    #[test]
    fn golden_bytes_of_a_two_record_log() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("golden.framelog");
        let m = LogMeta {
            build_id: "golden".to_string(),
            created_epoch_us: HostMicros(1_700_000_000_000_000),
            conn_seq: 7,
            rolled_from: None,
            capture: None,
        };
        let mut w = FrameLogWriter::create(&path, m).unwrap();
        w.append(HostMicros(0x0102_0304_0506_0708), &[0xAA, 0xBB, 0xCC])
            .unwrap();
        w.append(HostMicros(42), &[0x01]).unwrap();
        w.finish().unwrap();

        let json: &[u8] =
            b"{\"build_id\":\"golden\",\"created_epoch_us\":1700000000000000,\"conn_seq\":7}";
        assert_eq!(json.len(), 70);
        let mut expected: Vec<u8> = Vec::new();
        expected.extend_from_slice(b"RSFL");
        expected.extend_from_slice(&[0x01, 0x00]);
        expected.extend_from_slice(&[70, 0x00]);
        expected.extend_from_slice(json);
        expected.extend_from_slice(&[0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01]);
        expected.extend_from_slice(&[0x03, 0x00]);
        expected.extend_from_slice(&[0xAA, 0xBB, 0xCC]);
        expected.extend_from_slice(&[42, 0, 0, 0, 0, 0, 0, 0]);
        expected.extend_from_slice(&[0x01, 0x00]);
        expected.extend_from_slice(&[0x01]);

        assert_eq!(fs::read(&path).unwrap(), expected);
    }

    #[test]
    fn create_refuses_to_clobber_existing_log() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.framelog");
        fs::write(&path, b"existing capture").unwrap();
        let err = FrameLogWriter::create(&path, meta(1))
            .map(|_| ())
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
    }

    #[test]
    fn roll_refuses_an_existing_path_and_keeps_writing_the_current_log() {
        let dir = tempfile::tempdir().unwrap();
        let path_a = dir.path().join("a.framelog");
        let path_b = dir.path().join("b.framelog");
        fs::write(&path_b, b"existing capture").unwrap();

        let mut w = FrameLogWriter::create(&path_a, meta(1)).unwrap();
        w.append(HostMicros(1), &[1]).unwrap();
        let before = w.bytes_written();
        let err = w.roll_to(&path_b, meta(1)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&path_b).unwrap(), b"existing capture");
        assert_eq!(w.bytes_written(), before);

        w.append(HostMicros(2), &[2]).unwrap();
        w.finish().unwrap();
        assert_eq!(
            records(&path_a),
            vec![
                LogItem::Record {
                    host_rx: HostMicros(1),
                    payload: vec![1],
                },
                LogItem::Record {
                    host_rx: HostMicros(2),
                    payload: vec![2],
                },
            ]
        );
    }

    #[test]
    fn a_refused_header_or_hello_makes_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let path_a = dir.path().join("a.framelog");
        let path_b = dir.path().join("b.framelog");

        let mut oversize = meta(1);
        oversize.build_id = "x".repeat(MAX_PAYLOAD + 1);
        let err = FrameLogWriter::create(&path_a, oversize)
            .map(|_| ())
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(!path_a.exists());

        let mut w = FrameLogWriter::create(&path_a, meta(1)).unwrap();
        w.note_hello(HostMicros(1), &[]);
        let err = w.roll_to(&path_b, meta(1)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(!path_b.exists());

        w.append(HostMicros(2), &[2]).unwrap();
        w.finish().unwrap();
        assert_eq!(
            records(&path_a),
            vec![LogItem::Record {
                host_rx: HostMicros(2),
                payload: vec![2],
            }]
        );
    }

    #[test]
    fn now_is_after_epoch() {
        // In microseconds, between 2020-01-01 and 2100-01-01: a reading in
        // seconds, milliseconds or nanoseconds falls outside.
        let now = host_micros_now();
        assert!(now > HostMicros(1_577_836_800_000_000), "{now:?}");
        assert!(now < HostMicros(4_102_444_800_000_000), "{now:?}");
    }

    #[test]
    fn a_log_file_cut_back_holds_what_was_written_up_to_the_cut_and_after() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cut.framelog");
        let mut f = LogFile(File::create_new(&path).unwrap());
        f.write_all(&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]).unwrap();
        f.truncate(4).unwrap();
        f.write_all(&[20, 21]).unwrap();
        f.flush().unwrap();

        assert_eq!(fs::read(&path).unwrap(), vec![0, 1, 2, 3, 20, 21]);
    }

    fn recording() -> Recording {
        Recording {
            record_id: "0123456789abcdef0123456789abcdef".to_owned(),
            pod_id: "bench".to_owned(),
            writer: WriterInfo {
                program: "test".to_owned(),
                build: WriterBuild {
                    commit: "b".repeat(40),
                    dirty: None,
                    source: BuildSource::Caller,
                },
            },
            device: Device {
                selector: "null".to_owned(),
                card_index: 0,
                card_name: "null".to_owned(),
                card_long_name: "null".to_owned(),
                pcm: "null".to_owned(),
                usb_id: None,
                usb: None,
            },
            granted: Granted {
                rate_hz: 1000,
                channels: 1,
                sample_format: SampleFormat::S16Le,
                period_frames: 10,
                buffer_frames: 160,
            },
            layout: vec!["mic0".to_owned()],
            device_control: DeviceControl { performed: false },
            device_state: None,
            timebase: Timebase {
                stream_key: 1,
                clock_id: 1,
                epoch: Epoch::new(1, 1_794_000_000_000_000),
                host_boot_id: "6f0c1d2e-3f40-4162-8384-95a6b7c8d9e0".to_owned(),
            },
        }
    }

    #[test]
    fn a_written_capture_is_summarised_by_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("capture.framelog");
        let rec = recording();
        let mut w = rec
            .open(
                LogFile(File::create_new(&path).unwrap()),
                1_000_000,
                HostMicros(5_000_000),
            )
            .unwrap();
        for i in 0..3u64 {
            w.block(Block {
                mono_us: 1_000_000 + (i + 1) * 10_000,
                wall_us: HostMicros(5_000_000 + (i + 1) * 10_000),
                first_frame: i * 10,
                backlog_frames: 0,
                pcm: vec![0; 20],
                front_end_dropped: None,
            })
            .unwrap();
        }
        w.event(
            1_040_000,
            Event::End(End {
                reason: StreamEndReason::Stopped,
                at_frame: 30,
                wall_us: HostMicros(5_040_000),
                detail: "told to stop".to_owned(),
            }),
        )
        .unwrap();
        drop(w);

        let summary = summarize(&path).unwrap();
        assert_eq!(summary.record_id.as_deref(), Some(rec.record_id.as_str()));
        assert_eq!(summary.frames_delivered, 30);
        assert_eq!(summary.frames_recorded, 30);
        assert_eq!(summary.blocks, Some(3));
        assert!(summary.discontinuities.is_empty());
        let json = serde_json::to_value(&summary).unwrap();
        assert_eq!(json["tail"]["verdict"], "ended");
        assert_eq!(json["end"]["reason"], "stopped");
        assert_eq!(
            summary.header,
            serde_json::to_value(rec.meta(HostMicros(5_000_000), None)).unwrap()
        );
    }

    #[test]
    fn a_missing_file_is_an_open_error() {
        let dir = tempfile::tempdir().unwrap();
        let err = summarize(&dir.path().join("absent.framelog")).unwrap_err();
        let SummaryError::Open(FrameLogError::Io(e)) = &err else {
            panic!("{err:?}")
        };
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
    }
}
