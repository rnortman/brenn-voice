//! The frame log: an append-only log of framed wire frames, each with a stamp.
//! The wire bytes *are* the record, so replay feeds a log straight back
//! through the same decode path that live ingest uses.
//!
//! ```text
//! header:  magic  b"RSFL"        (4 bytes)
//!          format_version u16 LE  (= 1)
//!          meta_len       u16 LE
//!          meta           JSON, meta_len bytes
//! records: stamp u64 LE | len u16 LE | payload (len bytes, 1..=65535: one framed wire frame)
//! ```
//!
//! The framing is [`crate::container`]'s. A record's stamp is a [`HostMicros`]:
//! the time its frame was received, or the wall reading of a capture's clock
//! pair. [`write_header`] and [`write_record`] are the format's encoder, for a
//! writer with its own destination and flush policy; [`FrameLogReader`] is its
//! decoder over any `Read`.

use std::io::{self, Read, Write};

use crate::HostMicros;
use crate::container::{self, HeaderError, Item, MAX_PAYLOAD, RecordError, Records};
use crate::header::{CaptureMetaInvalid, LogMeta};

const MAGIC: &[u8; 4] = b"RSFL";
const FORMAT_VERSION: u16 = 1;

/// One item yielded while reading a frame log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogItem {
    /// A complete record. `host_rx` is the writing host's wall clock, on no
    /// stream's clock.
    Record {
        host_rx: HostMicros,
        payload: Vec<u8>,
    },
    /// The final record was cut short (writer crashed mid-write). The log is
    /// fully usable up to this point; this is the terminal item.
    TornTail,
}

/// Errors from opening or reading a frame log.
#[derive(Debug, thiserror::Error)]
pub enum FrameLogError {
    #[error("frame-log I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("not a frame log: bad magic")]
    BadMagic,
    #[error("unsupported frame-log format version {got}")]
    UnsupportedVersion { got: u16 },
    #[error("corrupt frame-log header metadata: {0}")]
    BadMeta(#[source] serde_json::Error),
    #[error("frame-log header: {0}")]
    BadCapture(#[source] CaptureMetaInvalid),
    /// A record length of zero: the bytes from here on cannot be framed.
    #[error("corrupt frame-log record: length {len} out of range")]
    CorruptLength { len: usize },
}

/// Streaming reader over a frame log. Validates the header at `new`; iterating
/// yields records, a terminal `TornTail` on a mid-record EOF, or a terminal
/// error on a zero length field.
pub struct FrameLogReader<R: Read> {
    records: Records<R>,
    /// Boxed: a capture's description makes `LogMeta` large, and readers are
    /// held in enums beside unit variants.
    meta: Box<LogMeta>,
    raw_meta: Vec<u8>,
}

impl<R: Read> FrameLogReader<R> {
    /// Read and validate a frame log's header from `reader`. Bad magic, an
    /// unknown format version, or metadata that does not parse or whose
    /// `capture` breaks the format's rules is a hard error here. Does no
    /// buffering of its own.
    pub fn new(mut reader: R) -> Result<Self, FrameLogError> {
        let header = container::read_header(&mut reader, MAGIC).map_err(|e| match e {
            HeaderError::BadMagic => FrameLogError::BadMagic,
            HeaderError::Io(e) => FrameLogError::Io(e),
        })?;
        if header.version != FORMAT_VERSION {
            return Err(FrameLogError::UnsupportedVersion {
                got: header.version,
            });
        }
        let meta: LogMeta = serde_json::from_slice(&header.meta).map_err(FrameLogError::BadMeta)?;
        if let Some(capture) = &meta.capture {
            capture.validate().map_err(FrameLogError::BadCapture)?;
        }

        Ok(FrameLogReader {
            records: Records::new(reader, header.encoded_len(), MAX_PAYLOAD),
            meta: Box::new(meta),
            raw_meta: header.meta,
        })
    }

    /// The header metadata.
    pub fn meta(&self) -> &LogMeta {
        &self.meta
    }

    /// The header metadata's JSON as written, unknown keys included.
    pub fn raw_meta(&self) -> &[u8] {
        &self.raw_meta
    }

    /// The byte offset of the next unread record. After a torn tail or a
    /// corrupt length it is where that record starts, so the log up to here
    /// is whole records.
    pub fn offset(&self) -> u64 {
        self.records.offset()
    }
}

impl<R: Read> Iterator for FrameLogReader<R> {
    type Item = Result<LogItem, FrameLogError>;

    fn next(&mut self) -> Option<Self::Item> {
        Some(match self.records.next()? {
            Ok(Item::Record { stamp, payload }) => Ok(LogItem::Record {
                host_rx: HostMicros(stamp),
                payload,
            }),
            Ok(Item::TornTail) => Ok(LogItem::TornTail),
            Err(RecordError::CorruptLength { len }) => Err(FrameLogError::CorruptLength { len }),
            Err(RecordError::Io(e)) => Err(FrameLogError::Io(e)),
        })
    }
}

/// Write a frame log's header in one `write_all`. Returns the bytes written.
/// A `capture` that breaks the format's rules, or metadata over 65535 bytes,
/// is `InvalidData` and nothing is written.
pub fn write_header(w: &mut impl Write, meta: &LogMeta) -> io::Result<u64> {
    if let Some(capture) = &meta.capture {
        capture
            .validate()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    }
    let json =
        serde_json::to_vec(meta).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    container::write_header(w, MAGIC, FORMAT_VERSION, &json)
}

/// Write one record in one `write_all`. Returns the bytes written. A payload
/// outside `1..=65535` bytes is `InvalidInput` and nothing is written.
/// `stamp` is the writing host's wall clock; nothing here checks it.
pub fn write_record(w: &mut impl Write, stamp: HostMicros, payload: &[u8]) -> io::Result<u64> {
    container::write_record(w, stamp.0, payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::container::RECORD_HEADER_BYTES;
    use crate::header::tests::{capture, read_state};

    fn meta(conn_seq: u64) -> LogMeta {
        LogMeta {
            build_id: "test-build".to_string(),
            created_epoch_us: HostMicros(1_700_000_000_000_000),
            conn_seq,
            rolled_from: None,
            capture: None,
        }
    }

    #[test]
    fn bad_magic_rejected_at_open() {
        let bytes = b"XXXX\x01\x00\x00\x00";
        assert!(matches!(
            FrameLogReader::new(&bytes[..]),
            Err(FrameLogError::BadMagic)
        ));
    }

    #[test]
    fn bad_version_rejected_at_open() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&99u16.to_le_bytes());
        let json = b"{\"build_id\":\"x\",\"created_epoch_us\":0,\"conn_seq\":0}";
        bytes.extend_from_slice(&(json.len() as u16).to_le_bytes());
        bytes.extend_from_slice(json);

        assert!(matches!(
            FrameLogReader::new(&bytes[..]),
            Err(FrameLogError::UnsupportedVersion { got: 99 })
        ));
    }

    #[test]
    fn bad_meta_json_rejected_at_open() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        let json = b"{not valid json";
        bytes.extend_from_slice(&(json.len() as u16).to_le_bytes());
        bytes.extend_from_slice(json);

        assert!(matches!(
            FrameLogReader::new(&bytes[..]),
            Err(FrameLogError::BadMeta(_))
        ));
    }

    /// A log's header bytes with the given metadata, laid through the
    /// container so a test can place metadata the writer would refuse.
    fn raw_log(json: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        container::write_header(&mut bytes, MAGIC, FORMAT_VERSION, json).unwrap();
        bytes
    }

    #[test]
    fn a_capture_header_round_trips_with_its_raw_json() {
        let mut m = meta(0);
        let mut c = capture();
        c.device_state = Some(read_state());
        m.capture = Some(c);
        let mut file = Vec::new();
        let header_len = write_header(&mut file, &m).unwrap();
        write_record(&mut file, HostMicros(5), &[1, 2]).unwrap();

        let mut reader = FrameLogReader::new(&file[..]).unwrap();
        assert_eq!(reader.meta(), &m);
        assert_eq!(reader.raw_meta(), serde_json::to_vec(&m).unwrap());
        assert_eq!(reader.offset(), header_len);
        assert!(matches!(reader.next(), Some(Ok(LogItem::Record { .. }))));
        assert_eq!(reader.offset(), file.len() as u64);
        assert!(reader.next().is_none());
    }

    #[test]
    fn a_header_without_capture_has_no_capture_key() {
        let json = serde_json::to_string(&meta(3)).unwrap();
        assert_eq!(
            json,
            "{\"build_id\":\"test-build\",\"created_epoch_us\":1700000000000000,\"conn_seq\":3}"
        );
    }

    #[test]
    fn unknown_keys_are_ignored_and_kept_in_the_raw_json() {
        let mut m = serde_json::to_value(meta(0)).unwrap();
        m["later_key"] = serde_json::json!({"x": 1});
        let mut c = serde_json::to_value(capture()).unwrap();
        c["later_key"] = serde_json::json!(true);
        m["capture"] = c;
        let json = serde_json::to_vec(&m).unwrap();
        let bytes = raw_log(&json);

        let reader = FrameLogReader::new(&bytes[..]).unwrap();
        assert_eq!(reader.meta().capture, Some(capture()));
        assert_eq!(reader.raw_meta(), json);
    }

    #[test]
    fn an_invalid_capture_is_refused_on_write_and_on_read() {
        let mut m = meta(0);
        let mut c = capture();
        c.granted.period_frames = 0;
        m.capture = Some(c);

        let mut file = Vec::new();
        let err = write_header(&mut file, &m).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(file.is_empty());

        let bytes = raw_log(&serde_json::to_vec(&m).unwrap());
        assert!(matches!(
            FrameLogReader::new(&bytes[..]),
            Err(FrameLogError::BadCapture(e)) if e.0.contains("period_frames")
        ));
    }

    #[test]
    fn offset_after_a_torn_tail_is_the_last_whole_record() {
        let mut file = Vec::new();
        write_header(&mut file, &meta(1)).unwrap();
        write_record(&mut file, HostMicros(1), &[1, 2, 3]).unwrap();
        let whole = file.len() as u64;
        file.extend_from_slice(&[0xAA; RECORD_HEADER_BYTES + 1]);

        let mut reader = FrameLogReader::new(&file[..]).unwrap();
        assert!(matches!(reader.next(), Some(Ok(LogItem::Record { .. }))));
        assert_eq!(reader.next().unwrap().unwrap(), LogItem::TornTail);
        assert_eq!(reader.offset(), whole);
    }
}
