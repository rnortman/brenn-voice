//! A capture's recording as a series of files under a byte budget: when the
//! file being written closes, how many of the oldest files go, and how the
//! files are named; and the name of a file another series keeps beside a
//! recording, `<run>-<record_id>-<seq>.<kind>` and an extension
//! ([`KindName`]). No file and no clock: the caller lists, creates and
//! deletes.
//!
//! Every file of a series is a whole frame log. A file closes after the item
//! that leaves it less than [`ROLL_RESERVE_BYTES`] short of the file size, so
//! no file passes the file size and every file holds at least one item. Before
//! a file is created, the oldest closed files are deleted until the closed
//! files, the file being closed and a whole file more fit the budget; the file
//! being closed is never deleted.

use std::fmt;
use std::marker::PhantomData;

use crate::container::{MAX_PAYLOAD, RECORD_HEADER_BYTES};
use crate::header::{RECORD_ID_DIGITS, is_record_id};

/// The longest record the container can hold.
pub const MAX_RECORD_BYTES: u64 = (RECORD_HEADER_BYTES + MAX_PAYLOAD) as u64;

/// The room a file keeps after an item, which holds the largest item and the
/// largest end together: an item is a block's `Audio` record and at most
/// three short records (`SegmentStart`, `FrontEndDropped`, `Read`), and an end at
/// most two records (`SegmentEnd`, `End`).
pub const ROLL_RESERVE_BYTES: u64 = 5 * MAX_RECORD_BYTES;

/// The least file size: a file's head (its header, hello and `Describe`, less
/// than three records) and the reserve, which holds an item and its end.
pub const MIN_FILE_BYTES: u64 = 8 * MAX_RECORD_BYTES;

/// The file size and the budget of a series, both in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    file_bytes: u64,
    budget_bytes: u64,
}

/// Why a file size and a budget cannot make a series.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LimitsError {
    #[error(
        "a file size of {file_bytes} bytes is less than {MIN_FILE_BYTES} bytes, the least that \
         holds a file's head, an item and its end (budget {budget_bytes} bytes)"
    )]
    FileTooSmall { file_bytes: u64, budget_bytes: u64 },
    #[error(
        "a budget of {budget_bytes} bytes is less than {}, twice the file size of {file_bytes} \
         bytes: it must hold the file being written and one more",
        u128::from(*file_bytes) * 2
    )]
    BudgetTooSmall { file_bytes: u64, budget_bytes: u64 },
}

impl Limits {
    /// The limits of a series of files of at most `file_bytes` each, all of
    /// them together at most `budget_bytes`. A file size under
    /// [`MIN_FILE_BYTES`], and a budget under twice the file size, are
    /// refused.
    pub fn new(file_bytes: u64, budget_bytes: u64) -> Result<Limits, LimitsError> {
        if file_bytes < MIN_FILE_BYTES {
            return Err(LimitsError::FileTooSmall {
                file_bytes,
                budget_bytes,
            });
        }
        if file_bytes
            .checked_mul(2)
            .is_none_or(|twice| budget_bytes < twice)
        {
            return Err(LimitsError::BudgetTooSmall {
                file_bytes,
                budget_bytes,
            });
        }
        Ok(Limits {
            file_bytes,
            budget_bytes,
        })
    }

    pub fn file_bytes(&self) -> u64 {
        self.file_bytes
    }

    pub fn budget_bytes(&self) -> u64 {
        self.budget_bytes
    }

    /// Whether a file of `bytes`, asked after an item, closes before the next
    /// item: it does once it has less than [`ROLL_RESERVE_BYTES`] of room.
    pub fn closes(&self, bytes: u64) -> bool {
        bytes.saturating_add(ROLL_RESERVE_BYTES) > self.file_bytes
    }

    /// How many of the oldest closed files to delete before the next file is
    /// created. `closed` are the closed files' lengths, oldest first, without
    /// the file being closed; `current_bytes` is that file's length, 0 when
    /// there is none. What remains, with `current_bytes` and a whole file
    /// more, is then at most the budget, which deleting older files alone
    /// always reaches while `current_bytes` is at most the file size.
    pub fn excess(&self, closed: &[u64], current_bytes: u64) -> usize {
        let mut total: u128 = closed.iter().map(|&b| u128::from(b)).sum::<u128>()
            + u128::from(current_bytes)
            + u128::from(self.file_bytes);
        let budget = u128::from(self.budget_bytes);
        let mut n = 0;
        while total > budget && n < closed.len() {
            total -= u128::from(closed[n]);
            n += 1;
        }
        n
    }
}

/// The name of one file of a series:
/// `<run>-<record_id>-<seq>.flog`, `run` and `seq` in ten decimal digits and
/// `record_id` in 32 lowercase hex digits. Names sort, as bytes, by `run` and
/// then, within a run, by `seq`.
///
/// The part before `.flog`, `<run>-<record_id>-<seq>`, is the stem
/// ([`SeriesName::stem`], [`SeriesName::parse_stem`]); another series kept
/// beside a recording names its files by the same stem, so that a recording's
/// run and `record_id` find them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeriesName {
    /// The run that wrote the file: one more than the highest run in the
    /// directory when the run started.
    pub run: u32,
    /// The recording's identity, the same in every file of a run.
    pub record_id: String,
    /// The file's place in its run, from 0.
    pub seq: u32,
}

const DIGITS: usize = 10;
const EXTENSION: &str = ".flog";
const STEM_BYTES: usize = DIGITS + 1 + RECORD_ID_DIGITS + 1 + DIGITS;

impl fmt::Display for SeriesName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{EXTENSION}", self.stem())
    }
}

/// A series name's stem, as [`SeriesName::stem`] gives it.
struct Stem<'a>(&'a SeriesName);

impl fmt::Display for Stem<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let SeriesName {
            run,
            record_id,
            seq,
        } = self.0;
        write!(f, "{run:010}-{record_id}-{seq:010}")
    }
}

impl SeriesName {
    /// The name `name` states, when the whole of it is a series name.
    pub fn parse(name: &str) -> Option<SeriesName> {
        SeriesName::parse_stem(name.strip_suffix(EXTENSION)?)
    }

    /// The stem `<run>-<record_id>-<seq>`, without `.flog`.
    pub fn stem(&self) -> impl fmt::Display + '_ {
        Stem(self)
    }

    /// The name whose stem is the whole of `stem`.
    pub fn parse_stem(stem: &str) -> Option<SeriesName> {
        if stem.len() != STEM_BYTES || !stem.is_ascii() {
            return None;
        }
        let (run, rest) = stem.split_at(DIGITS);
        let rest = rest.strip_prefix('-')?;
        let (record_id, rest) = rest.split_at(RECORD_ID_DIGITS);
        let seq = rest.strip_prefix('-')?;
        if !is_record_id(record_id) {
            return None;
        }
        Some(SeriesName {
            run: decimal(run)?,
            record_id: record_id.to_owned(),
            seq: decimal(seq)?,
        })
    }

    /// The name of the file after this one in its run; `None` past the last
    /// `seq`.
    pub fn next(&self) -> Option<SeriesName> {
        Some(SeriesName {
            run: self.run,
            record_id: self.record_id.clone(),
            seq: self.seq.checked_add(1)?,
        })
    }
}

/// Ten decimal digits that state a `u32`.
fn decimal(digits: &str) -> Option<u32> {
    if digits.len() != DIGITS || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// What a kind of series kept beside a recording ends its file names in, as
/// [`KindName`] makes them.
///
/// An implementing type is a marker and is never made: [`KindName`] holds
/// none. It derives `Debug`, `Clone`, `PartialEq` and `Eq`, since
/// [`KindName`] derives each of the four only where its extension does.
pub trait Extension {
    /// The end of every file name, the dot included, as `".jsonl"`.
    const EXTENSION: &'static str;
}

/// The name of one file of a series kept beside a recording:
/// `<run>-<record_id>-<seq>.<kind><EXTENSION>`, the extension being `X`'s.
/// `<run>-<record_id>-<seq>` is a recording's file name's stem,
/// [`SeriesName::stem`], so that a recording's run and `record_id` find the
/// file, and `kind` is a label of lowercase letters and underscores
/// ([`is_kind`]). Within one kind, names sort as bytes by `run`, then
/// `record_id`, then `seq`.
///
/// `run` orders runs in one directory and is on no clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KindName<X: Extension> {
    stem: SeriesName,
    kind: String,
    extension: PhantomData<X>,
}

/// Why a name's parts cannot make a series name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error("a kind of {0:?} is not one or more lowercase letters and underscores")]
    Kind(String),
    #[error("a record id of {0:?} is not 32 lowercase hex digits")]
    RecordId(String),
}

impl<X: Extension> KindName<X> {
    /// The first file, `seq` 0, of run `run` of the series `kind` that
    /// refers to the recording `record_id`.
    pub fn first(kind: &str, run: u32, record_id: &str) -> Result<Self, NameError> {
        if !is_kind(kind) {
            return Err(NameError::Kind(kind.to_owned()));
        }
        if !is_record_id(record_id) {
            return Err(NameError::RecordId(record_id.to_owned()));
        }
        Ok(KindName {
            stem: SeriesName {
                run,
                record_id: record_id.to_owned(),
                seq: 0,
            },
            kind: kind.to_owned(),
            extension: PhantomData,
        })
    }

    /// The name `name` states, when the whole of it is a series name.
    pub fn parse(name: &str) -> Option<Self> {
        let (stem, rest) = name.split_once('.')?;
        let kind = rest.strip_suffix(X::EXTENSION)?;
        if !is_kind(kind) {
            return None;
        }
        Some(KindName {
            stem: SeriesName::parse_stem(stem)?,
            kind: kind.to_owned(),
            extension: PhantomData,
        })
    }

    pub fn run(&self) -> u32 {
        self.stem.run
    }

    pub fn record_id(&self) -> &str {
        &self.stem.record_id
    }

    pub fn seq(&self) -> u32 {
        self.stem.seq
    }

    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// The name of the file after this one in its run; `None` past the last
    /// `seq`.
    pub fn next(&self) -> Option<Self> {
        Some(KindName {
            stem: self.stem.next()?,
            kind: self.kind.clone(),
            extension: PhantomData,
        })
    }
}

impl<X: Extension> fmt::Display for KindName<X> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}{}", self.stem.stem(), self.kind, X::EXTENSION)
    }
}

/// Whether `s` is a series' kind: one or more lowercase letters and
/// underscores.
pub fn is_kind(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_lowercase() || c == b'_')
}

/// The run number of a new run in a directory holding `names`: one more than
/// the highest, 1 when there are none, and `None` when the highest is
/// `u32::MAX`.
pub fn next_run<'a>(names: impl IntoIterator<Item = &'a SeriesName>) -> Option<u32> {
    match names.into_iter().map(|n| n.run).max() {
        None => Some(1),
        Some(run) => run.checked_add(1),
    }
}

/// A directory's listing as a series sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    /// The recordings, by name and length, oldest first: the entries whose
    /// names are series names and that are regular files, in byte order of
    /// their names.
    pub recordings: Vec<(String, u64)>,
    /// The run number of a new run, by [`next_run`] over every entry whose
    /// name is a series name, a regular file or not; `None` when no run is
    /// left.
    pub next_run: Option<u32>,
}

impl Listing {
    /// Sort out `entries`, each a name with its length when it is a regular
    /// file. An entry whose name is not a series name is left out.
    pub fn new(entries: impl IntoIterator<Item = (String, Option<u64>)>) -> Listing {
        let mut names = Vec::new();
        let mut recordings = Vec::new();
        for (name, len) in entries {
            let Some(parsed) = SeriesName::parse(&name) else {
                continue;
            };
            if let Some(len) = len {
                recordings.push((name, len));
            }
            names.push(parsed);
        }
        recordings.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
        Listing {
            recordings,
            next_run: next_run(&names),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture_stream::framer::{End, Event, Framer, prelude};
    use crate::capture_stream::{Block, FrameWriter, Granted, MAX_DETAIL_BYTES};
    use crate::{CaptureGranted, CaptureMeta, Clocks, HostMicros, LogMeta};
    use audio_input::SampleFormat;
    use wire_frames::wide::{FrontEndDropCause, MAX_WIDE_PCM_BYTES, StreamEndReason};

    const ID: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn the_constants() {
        assert_eq!(MAX_RECORD_BYTES, 65_545);
        assert_eq!(ROLL_RESERVE_BYTES, 327_725);
        assert_eq!(MIN_FILE_BYTES, 524_360);
    }

    #[test]
    fn a_file_size_too_small_is_refused_with_its_figures() {
        let err = Limits::new(MIN_FILE_BYTES - 1, u64::MAX).unwrap_err();
        assert_eq!(
            err,
            LimitsError::FileTooSmall {
                file_bytes: 524_359,
                budget_bytes: u64::MAX
            }
        );
        assert_eq!(
            err.to_string(),
            format!(
                "a file size of 524359 bytes is less than 524360 bytes, the least that holds a \
                 file's head, an item and its end (budget {} bytes)",
                u64::MAX
            )
        );
        assert!(Limits::new(0, 0).is_err());
    }

    #[test]
    fn a_budget_too_small_is_refused_with_its_figures() {
        let err = Limits::new(MIN_FILE_BYTES, 2 * MIN_FILE_BYTES - 1).unwrap_err();
        assert_eq!(
            err.to_string(),
            "a budget of 1048719 bytes is less than 1048720, twice the file size of 524360 \
             bytes: it must hold the file being written and one more"
        );
        // A product that overflows is too small.
        let big = u64::MAX / 2 + 1;
        let err = Limits::new(big, u64::MAX).unwrap_err();
        assert_eq!(
            err,
            LimitsError::BudgetTooSmall {
                file_bytes: big,
                budget_bytes: u64::MAX
            }
        );
        let twice = (u128::from(big) * 2).to_string();
        assert!(err.to_string().contains(&twice), "{err}");
    }

    #[test]
    fn the_smallest_pair_is_taken() {
        let l = Limits::new(MIN_FILE_BYTES, 2 * MIN_FILE_BYTES).unwrap();
        assert_eq!(l.file_bytes(), MIN_FILE_BYTES);
        assert_eq!(l.budget_bytes(), 2 * MIN_FILE_BYTES);
        let big = u64::MAX / 2;
        assert!(Limits::new(big, u64::MAX).is_ok());
    }

    #[test]
    fn a_file_closes_once_less_than_the_reserve_is_left() {
        let l = Limits::new(1_000_000, 2_000_000).unwrap();
        assert!(!l.closes(0));
        assert!(!l.closes(1_000_000 - ROLL_RESERVE_BYTES));
        assert!(l.closes(1_000_000 - ROLL_RESERVE_BYTES + 1));
        assert!(l.closes(u64::MAX));
    }

    #[test]
    fn excess_deletes_the_oldest_until_the_next_file_fits() {
        let l = Limits::new(1_000_000, 4_000_000).unwrap();
        // An empty directory.
        assert_eq!(l.excess(&[], 0), 0);
        // Under the budget: two closed files, one closing, one to come.
        assert_eq!(l.excess(&[1_000_000, 1_000_000], 1_000_000), 0);
        // Over it by a byte.
        assert_eq!(l.excess(&[1_000_000, 1_000_001], 1_000_000), 1);
        assert_eq!(
            l.excess(&[1, 1_000_000, 1_000_000, 1_000_000], 1_000_000),
            2
        );
        // Earlier runs' files longer than the file size, at start.
        assert_eq!(l.excess(&[5_000_000, 2_000_000, 100], 0), 1);
        assert_eq!(l.excess(&[5_000_000, 2_000_000, 100], 1_000_000), 2);
        // Every older file goes; the closing one stays.
        let l = Limits::new(1_000_000, 2_000_000).unwrap();
        assert_eq!(l.excess(&[10, 20, 30], 1_000_000), 3);
        assert_eq!(l.excess(&[u64::MAX, u64::MAX], 1_000_000), 2);
    }

    #[test]
    fn excess_keeps_the_budget_after_every_roll() {
        let l = Limits::new(MIN_FILE_BYTES, 5 * MIN_FILE_BYTES + 17).unwrap();
        let mut closed: Vec<u64> = vec![3 * MIN_FILE_BYTES, 1];
        let mut current = 0;
        for i in 0..50u64 {
            let n = l.excess(&closed, current);
            closed.drain(..n);
            if current != 0 {
                closed.push(current);
            }
            let total: u64 = closed.iter().sum::<u64>() + MIN_FILE_BYTES;
            assert!(total <= l.budget_bytes(), "{i}: {total}");
            current = MIN_FILE_BYTES - (i * 7919) % ROLL_RESERVE_BYTES;
        }
    }

    fn granted(channels: u32) -> Granted {
        Granted {
            rate_hz: 16_000,
            channels,
            sample_format: SampleFormat::S16Le,
            period_frames: 320,
            buffer_frames: 5120,
        }
    }

    fn writer(channels: u32, layout: &[String], meta: &LogMeta) -> FrameWriter<Vec<u8>> {
        let g = granted(channels);
        let p = prelude(&"p".repeat(32), &g, layout, u64::MAX, HostMicros(u64::MAX)).unwrap();
        FrameWriter::new(Vec::new(), meta, &p, Framer::new(&g)).unwrap()
    }

    fn small_meta() -> LogMeta {
        LogMeta {
            build_id: "b".to_owned(),
            created_epoch_us: HostMicros(1),
            conn_seq: 0,
            rolled_from: None,
            capture: None,
        }
    }

    #[test]
    fn the_largest_block_and_the_largest_end_fit_the_reserve() {
        // 255 channels of 16 bits, as many whole frames as an audio frame holds.
        let channels = 255;
        let layout: Vec<String> = (0..channels).map(|i| format!("c{i}")).collect();
        let mut w = writer(channels, &layout, &small_meta());
        let frame_bytes = channels as usize * 2;
        let pcm = MAX_WIDE_PCM_BYTES / frame_bytes * frame_bytes;
        let before = w.bytes();
        w.block(Block {
            mono_us: u64::MAX,
            wall_us: HostMicros(u64::MAX),
            first_frame: u64::MAX / 2,
            backlog_frames: u32::MAX,
            pcm: vec![0xff; pcm],
            front_end_dropped: Some(FrontEndDropCause::CatchingUp),
        })
        .unwrap();
        let block = w.bytes() - before;

        let before = w.bytes();
        w.event(
            u64::MAX,
            Event::End(End {
                reason: StreamEndReason::WriteFailed,
                at_frame: w.position(),
                wall_us: HostMicros(u64::MAX),
                detail: "\u{10ffff}".repeat(MAX_DETAIL_BYTES),
            }),
        )
        .unwrap();
        let end = w.bytes() - before;
        assert!(block + end <= ROLL_RESERVE_BYTES, "{block} + {end}");
    }

    #[test]
    fn the_largest_head_fits_three_records() {
        let channels = 255;
        let layout: Vec<String> = (0..channels).map(|i| format!("{i:>200}")).collect();
        let mut meta = small_meta();
        meta.rolled_from = Some("r".repeat(40_000));
        meta.capture = Some(CaptureMeta {
            record_id: ID.to_owned(),
            writer: crate::WriterInfo {
                program: "p".repeat(10_000),
                build: crate::WriterBuild {
                    commit: "a".repeat(40),
                    dirty: None,
                    source: crate::BuildSource::Caller,
                },
            },
            device: crate::Device {
                selector: "s".to_owned(),
                card_index: 0,
                card_name: "n".to_owned(),
                card_long_name: "l".to_owned(),
                pcm: "hw:0,0".to_owned(),
                usb_id: None,
                usb: None,
            },
            granted: CaptureGranted {
                period_frames: 320,
                buffer_frames: 5120,
            },
            clocks: Clocks::v1(),
            device_control: crate::DeviceControl { performed: false },
            device_state: None,
            timebase: Some(crate::header::tests::timebase()),
        });
        let w = writer(channels, &layout, &meta);
        assert!(w.bytes() < 3 * MAX_RECORD_BYTES, "{}", w.bytes());
    }

    #[test]
    fn names_print_and_parse_as_one() {
        let n = SeriesName {
            run: 7,
            record_id: ID.to_owned(),
            seq: 12,
        };
        let s = n.to_string();
        assert_eq!(
            s,
            "0000000007-0123456789abcdef0123456789abcdef-0000000012.flog"
        );
        assert_eq!(SeriesName::parse(&s), Some(n.clone()));
        let stem = n.stem().to_string();
        assert_eq!(
            stem,
            "0000000007-0123456789abcdef0123456789abcdef-0000000012"
        );
        assert_eq!(SeriesName::parse_stem(&stem), Some(n));
        assert_eq!(SeriesName::parse_stem(&s), None);
        for (run, seq) in [(0, 0), (u32::MAX, u32::MAX), (1, 4_000_000_000)] {
            let n = SeriesName {
                run,
                record_id: ID.to_owned(),
                seq,
            };
            assert_eq!(SeriesName::parse(&n.to_string()), Some(n));
        }
    }

    #[test]
    fn near_misses_do_not_parse() {
        let good = "0000000007-0123456789abcdef0123456789abcdef-0000000012.flog";
        assert!(SeriesName::parse(good).is_some());
        for bad in [
            "000000007-0123456789abcdef0123456789abcdef-0000000012.flog",
            "0000000007-0123456789abcdef0123456789abcdef-000000012.flog",
            "0000000007-0123456789abcdef0123456789abcde-0000000012.flog",
            "0000000007-0123456789ABCDEF0123456789abcdef-0000000012.flog",
            "0000000007-0123456789abcdef0123456789abcdeg-0000000012.flog",
            "0000000007-0123456789abcdef0123456789abcdef-0000000012.flag",
            "0000000007-0123456789abcdef0123456789abcdef-0000000012.flogx",
            "0000000007-0123456789abcdef0123456789abcdef-0000000012.flog~",
            "0000000007_0123456789abcdef0123456789abcdef-0000000012.flog",
            "0000000007-0123456789abcdef0123456789abcdef_0000000012.flog",
            "+000000007-0123456789abcdef0123456789abcdef-0000000012.flog",
            "0000000007-0123456789abcdef0123456789abcdef-+000000012.flog",
            "4294967296-0123456789abcdef0123456789abcdef-0000000012.flog",
            "0000000007-0123456789abcdef0123456789abcdef-9999999999.flog",
            "0000000007-0123456789abcdef0123456789abcdé-0000000012.flog",
            "x0000000007-0123456789abcdef0123456789abcdef-0000000012.flog",
            "",
        ] {
            assert_eq!(SeriesName::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn byte_order_is_run_then_seq_order() {
        let ids = [
            "ffffffffffffffffffffffffffffffff",
            ID,
            "00000000000000000000000000000000",
        ];
        let mut names = Vec::new();
        for (i, run) in [1u32, 9, 10, 4_000_000_000].into_iter().enumerate() {
            for seq in [0u32, 1, 9, 10, 100, u32::MAX] {
                names.push(SeriesName {
                    run,
                    record_id: ids[i % ids.len()].to_owned(),
                    seq,
                });
            }
        }
        let mut by_bytes = names.clone();
        by_bytes.sort_by_key(|n| n.to_string());
        let mut by_number = names;
        by_number.sort_by_key(|n| (n.run, n.seq));
        assert_eq!(by_bytes, by_number);
    }

    #[test]
    fn next_runs_on_within_its_run() {
        let n = SeriesName {
            run: 3,
            record_id: ID.to_owned(),
            seq: 41,
        };
        assert_eq!(
            n.next(),
            Some(SeriesName {
                run: 3,
                record_id: ID.to_owned(),
                seq: 42
            })
        );
        let last = SeriesName { seq: u32::MAX, ..n };
        assert_eq!(last.next(), None);
    }

    #[test]
    fn next_run_is_one_past_the_highest() {
        let name = |run| SeriesName {
            run,
            record_id: ID.to_owned(),
            seq: 0,
        };
        assert_eq!(next_run(&[]), Some(1));
        assert_eq!(next_run(&[name(3), name(12), name(5)]), Some(13));
        assert_eq!(next_run(&[name(0)]), Some(1));
        assert_eq!(next_run(&[name(2), name(u32::MAX)]), None);
    }

    #[test]
    fn a_listing_keeps_the_regular_series_files_oldest_first_and_counts_every_run() {
        let name = |run, seq| {
            SeriesName {
                run,
                record_id: ID.to_owned(),
                seq,
            }
            .to_string()
        };
        let listing = Listing::new([
            (name(2, 10), Some(30)),
            ("notes.txt".to_owned(), Some(7)),
            (name(2, 9), Some(20)),
            (name(7, 0), None),
            (format!("{}.bak", name(1, 0)), Some(5)),
            (name(1, 3), Some(10)),
            ("a-directory".to_owned(), None),
        ]);
        assert_eq!(
            listing,
            Listing {
                recordings: vec![(name(1, 3), 10), (name(2, 9), 20), (name(2, 10), 30)],
                next_run: Some(8),
            }
        );
    }

    #[test]
    fn an_empty_listing_starts_at_run_one_and_a_last_run_leaves_none() {
        assert_eq!(
            Listing::new([]),
            Listing {
                recordings: Vec::new(),
                next_run: Some(1),
            }
        );
        let last = SeriesName {
            run: u32::MAX,
            record_id: ID.to_owned(),
            seq: 0,
        }
        .to_string();
        let listing = Listing::new([(last, None)]);
        assert_eq!(listing.recordings, Vec::new());
        assert_eq!(listing.next_run, None);
    }

    /// An extension of the tests' own.
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct Test;

    impl Extension for Test {
        const EXTENSION: &'static str = ".test";
    }

    type Name = KindName<Test>;

    fn kind_name(kind: &str, run: u32, seq: u32) -> String {
        format!("{run:010}-{ID}-{seq:010}.{kind}.test")
    }

    #[test]
    fn a_kind_name_reads_back_as_written() {
        let first = Name::first("turn", 7, ID).unwrap();
        assert_eq!(first.to_string(), kind_name("turn", 7, 0));
        assert_eq!(Name::parse(&first.to_string()), Some(first.clone()));
        let next = first.next().unwrap();
        assert_eq!(Name::parse(&next.to_string()), Some(next.clone()));
        assert_eq!(
            (next.run(), next.record_id(), next.seq(), next.kind()),
            (7, ID, 1, "turn")
        );
        assert_eq!(
            Name::parse(&kind_name("front_end", 1, 2)).unwrap().kind(),
            "front_end"
        );
        let last = Name::parse(&kind_name("turn", 1, u32::MAX)).unwrap();
        assert_eq!(last.next(), None);
    }

    #[test]
    fn kind_names_sort_by_run_then_seq() {
        let name = |run, seq| {
            let mut n = Name::first("turn", run, ID).unwrap();
            for _ in 0..seq {
                n = n.next().unwrap();
            }
            n.to_string()
        };
        assert!(name(3, 0) < name(3, 1));
        assert!(name(3, 9) < name(3, 10));
        assert!(name(3, 9) < name(4, 0));
        assert!(name(9, 100) < name(10, 0));
    }

    #[test]
    fn a_kind_or_record_id_that_is_not_one_is_refused() {
        assert_eq!(Name::first("", 1, ID), Err(NameError::Kind(String::new())));
        assert_eq!(
            Name::first("turn-1", 1, ID),
            Err(NameError::Kind("turn-1".to_owned()))
        );
        assert_eq!(
            Name::first("Turn", 1, ID),
            Err(NameError::Kind("Turn".to_owned()))
        );
        assert_eq!(
            Name::first("turn", 1, "abc"),
            Err(NameError::RecordId("abc".to_owned()))
        );
        assert_eq!(
            NameError::Kind("Turn".to_owned()).to_string(),
            "a kind of \"Turn\" is not one or more lowercase letters and underscores"
        );
        assert_eq!(
            NameError::RecordId("abc".to_owned()).to_string(),
            "a record id of \"abc\" is not 32 lowercase hex digits"
        );
    }

    #[test]
    fn a_name_that_is_not_a_kind_name_is_none() {
        let first = Name::first("turn", 3, ID).unwrap();
        for bad in [
            format!("{first}.tmp"),
            format!("0000000001-{ID}-0000000000.flog"),
            format!("0000000001-{ID}-0000000000.turn.jsonl"),
            format!("0000000001-{ID}-0000000000.turn.tes"),
            format!("0000000001-{ID}-0000000000..test"),
            format!("0000000001-{ID}-0000000000.Turn.test"),
            format!("0000000001-{ID}-000000000.turn.test"),
            format!("000000000x-{ID}-0000000000.turn.test"),
            format!("9999999999-{ID}-0000000000.turn.test"),
            "0000000001-0123456789ABCDEF0123456789ABCDEF-0000000000.turn.test".to_owned(),
            "notes.test".to_owned(),
        ] {
            assert_eq!(Name::parse(&bad), None, "{bad}");
        }
    }

    #[test]
    fn a_kind_is_lowercase_letters_and_underscores() {
        for good in ["turn", "front_end", "_", "a"] {
            assert!(is_kind(good), "{good}");
        }
        for bad in ["", "Turn", "turn-1", "turn1", "turn.state", "tür"] {
            assert!(!is_kind(bad), "{bad}");
        }
    }
}
