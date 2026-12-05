//! A recording read as one recording: which files are one recording and in
//! what order, what their names say is missing, and one walk across them that
//! checks every join.
//!
//! A recording is either one file of any name, or the files present of one
//! run: series names ([`SeriesName`]) of one `run` and one `record_id`, with
//! distinct `seq`, ordered by `seq`. Names give the order and say what is
//! absent; each file's header is the authority for its join, checked as the
//! file is opened.
//!
//! **Clocks.** One recording is one stream on one clock in one epoch: the
//! first header's `timebase`, which every file must state alike. Every index
//! is of that clock in that epoch and runs on across files. A join is not a
//! break and not a loss: the walk checks the next file's first stated index
//! against the position the file before ended at and refuses a mismatch.
//! Indices of absent files are of frames the walk does not have: a hole of
//! known index length whose content, breaks included, is unknown. A
//! [`Step::Loss`] with `samples: None` is a break, as the walker's. `seq`
//! orders files and is no clock; `created_epoch_us` is the writing host's
//! `CLOCK_REALTIME`, which may step, and orders nothing. Reads no clock.

use std::fmt;
use std::io::{self, Read};

use serde::Serialize;
use wire_frames::wire::Hello;

use crate::capture_stream::{Listing, SeriesName};
use crate::{
    Description, FrameLogError, FrameLogReader, HostMicros, LogMeta, Step, Tail, Timebase, Verdict,
    Walk, walk,
};

/// One run found in a listing: its files present, by `seq`.
///
/// Names only: a run is one stream in one epoch, and no index passes here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub run: u32,
    pub record_id: String,
    /// Ascending `seq`.
    pub files: Vec<SeriesName>,
}

/// The runs of `listing`, by run number and then `record_id`. A run number
/// under two `record_id`s is two runs: which of them is the run is not
/// guessed.
pub fn runs(listing: &Listing) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    for (name, _) in &listing.recordings {
        let Some(name) = SeriesName::parse(name) else {
            continue;
        };
        match runs
            .iter_mut()
            .find(|r| r.run == name.run && r.record_id == name.record_id)
        {
            Some(run) => run.files.push(name),
            None => runs.push(Run {
                run: name.run,
                record_id: name.record_id.clone(),
                files: vec![name],
            }),
        }
    }
    runs.sort_by(|a, b| (a.run, &a.record_id).cmp(&(b.run, &b.record_id)));
    for run in &mut runs {
        run.files.sort_by_key(|n| n.seq);
    }
    runs
}

/// Files absent between two present ones of a selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingBetween {
    /// The present file before the hole.
    pub after: String,
    /// The present file after it.
    pub before: String,
    /// How many files are absent.
    pub files: u32,
}

/// The files of one recording in order, and what their names say is missing.
///
/// Names only: a selection is the files of one run, and one run is one stream
/// in one epoch; two runs are never one selection, so their indices are never
/// compared. `seq` orders files and is no clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    names: Vec<String>,
    /// The parsed names, when the selection is of series names.
    series: Option<Vec<SeriesName>>,
    missing_between: Vec<MissingBetween>,
}

/// Why names are not one recording.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SelectError {
    #[error("no file named")]
    NoName,
    #[error(
        "{name:?} is not a series file's name: several files are one recording only as files \
         of one run"
    )]
    NotSeries { name: String },
    #[error("{first} and {second} are files of two runs")]
    TwoRuns { first: String, second: String },
    #[error("{first} and {second} are files of two recordings: their record ids differ")]
    TwoRecordIds { first: String, second: String },
    #[error("{name} is named twice")]
    Twice { name: String },
}

impl Selection {
    /// The files present of `run`.
    ///
    /// # Panics
    ///
    /// If `run` has no file.
    pub fn of_run(run: &Run) -> Selection {
        assert!(!run.files.is_empty(), "a run of no file");
        let mut files = run.files.clone();
        files.sort_by_key(|n| n.seq);
        Selection::of_series(files)
    }

    /// One name of any form, or several series names of one run, in any
    /// order: the selection orders them by `seq`.
    pub fn of_names(names: &[String]) -> Result<Selection, SelectError> {
        match names {
            [] => Err(SelectError::NoName),
            [one] => Ok(match SeriesName::parse(one) {
                Some(name) => Selection::of_series(vec![name]),
                None => Selection {
                    names: vec![one.clone()],
                    series: None,
                    missing_between: Vec::new(),
                },
            }),
            _ => {
                let mut parsed: Vec<SeriesName> = Vec::with_capacity(names.len());
                for name in names {
                    let Some(series) = SeriesName::parse(name) else {
                        return Err(SelectError::NotSeries { name: name.clone() });
                    };
                    parsed.push(series);
                }
                let first = &parsed[0];
                for (i, other) in parsed.iter().enumerate().skip(1) {
                    if other.run != first.run {
                        return Err(SelectError::TwoRuns {
                            first: names[0].clone(),
                            second: names[i].clone(),
                        });
                    }
                    if other.record_id != first.record_id {
                        return Err(SelectError::TwoRecordIds {
                            first: names[0].clone(),
                            second: names[i].clone(),
                        });
                    }
                }
                parsed.sort_by_key(|n| n.seq);
                if let Some(pair) = parsed.windows(2).find(|w| w[0].seq == w[1].seq) {
                    return Err(SelectError::Twice {
                        name: pair[0].to_string(),
                    });
                }
                Ok(Selection::of_series(parsed))
            }
        }
    }

    fn of_series(files: Vec<SeriesName>) -> Selection {
        let missing_between = files
            .windows(2)
            .filter(|w| w[1].seq - w[0].seq > 1)
            .map(|w| MissingBetween {
                after: w[0].to_string(),
                before: w[1].to_string(),
                files: w[1].seq - w[0].seq - 1,
            })
            .collect();
        Selection {
            names: files.iter().map(SeriesName::to_string).collect(),
            series: Some(files),
            missing_between,
        }
    }

    /// The files' names, in order.
    pub fn names(&self) -> &[String] {
        &self.names
    }

    /// Files absent before the first present one, by its `seq`; `None` for a
    /// file whose name is not a series name (its header says).
    pub fn missing_before(&self) -> Option<u32> {
        self.series.as_ref().map(|s| s[0].seq)
    }

    /// The run and the `record_id` the files are of; `None` for a file whose
    /// name is not a series name.
    pub fn run(&self) -> Option<(u32, &str)> {
        self.series
            .as_ref()
            .map(|s| (s[0].run, s[0].record_id.as_str()))
    }

    /// Each run of absent files between two present ones.
    pub fn missing_between(&self) -> &[MissingBetween] {
        &self.missing_between
    }

    fn series_name(&self, index: usize) -> Option<&SeriesName> {
        self.series.as_ref().map(|s| &s[index])
    }

    /// Whether file `index` directly follows the file before it: no file is
    /// absent between them.
    fn directly_follows(&self, index: usize) -> bool {
        match &self.series {
            Some(s) => s[index].seq == s[index - 1].seq + 1,
            None => true,
        }
    }
}

/// The recording does not start at the capture's start: its first file's
/// header names a file before it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MissingPrefix {
    /// The name the first file's `rolled_from` cites.
    pub rolled_from: String,
    /// How many files are absent before it, when its name is a series name.
    pub files: Option<u32>,
}

/// How a file of a recording closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closed {
    /// A later file of the selection exists and this one's own tail is
    /// `unterminated`: a run only goes on past a file by a roll.
    Rolled,
    Ended,
    Unterminated,
    Torn,
    Corrupt,
    /// The walk refused the file: its header, its head or its join.
    Refused,
}

impl Closed {
    pub fn name(self) -> &'static str {
        match self {
            Closed::Rolled => "rolled",
            Closed::Ended => "ended",
            Closed::Unterminated => "unterminated",
            Closed::Torn => "torn",
            Closed::Corrupt => "corrupt",
            Closed::Refused => "refused",
        }
    }

    fn of(verdict: &Verdict) -> Closed {
        match verdict {
            Verdict::Ended => Closed::Ended,
            Verdict::Unterminated => Closed::Unterminated,
            Verdict::Torn => Closed::Torn,
            Verdict::Corrupt(_) => Closed::Corrupt,
        }
    }
}

/// What the walk read of one file. Its indices are of the recording's clock
/// in its epoch; `created_epoch_us` is the writing host's `CLOCK_REALTIME`,
/// which may step, and orders nothing.
#[derive(Debug, Clone, PartialEq)]
pub struct FileRead {
    pub name: String,
    /// From its header.
    pub rolled_from: Option<String>,
    /// From its header.
    pub created_epoch_us: HostMicros,
    /// The first index it states: the base of its first `SegmentStart`, or
    /// the `at_frame` of a `Loss` or `End` before it; `None` for a file that
    /// states none.
    pub first_frame: Option<u64>,
    /// The position it ended at: the index after the last frame it accounted
    /// for; `None` for a file that states no index.
    pub end_frame: Option<u64>,
    /// Frames of audio it holds.
    pub frames_recorded: u64,
    /// How it closed; `None` while it is being read.
    pub closed: Option<Closed>,
    /// Its own tail, once its walk ended; `None` for a file refused before.
    pub tail: Option<Tail>,
}

/// A file or a join the walk refuses: what was expected and what was found.
#[derive(Debug, Clone, PartialEq)]
pub enum Refusal {
    /// A recording of several files whose file's header states no capture.
    NoCapture,
    /// The header's `record_id` is not its name's.
    RecordId { expected: String, found: String },
    /// The header's `rolled_from` is not the name of the file before it in
    /// its run, or is present on the run's first file.
    RolledFrom {
        expected: Option<String>,
        found: Option<String>,
    },
    /// The header's `timebase` is not the first file's.
    Timebase {
        expected: Option<Box<Timebase>>,
        found: Option<Box<Timebase>>,
    },
    /// The file's hello is not the first file's.
    Hello {
        expected: Option<Box<Hello>>,
        found: Option<Box<Hello>>,
    },
    /// The file's `Describe` is not the first file's.
    Describe {
        expected: Option<Description>,
        found: Option<Description>,
    },
    /// The file directly follows the one before and its first index is not
    /// where that one ended.
    Join { expected: u64, found: u64 },
    /// Files are absent before this one and its first index lies before
    /// where the file before them ended.
    JoinBehind { position: u64, found: u64 },
    /// A file with a later file in the selection whose own tail is not
    /// `unterminated`: no roll leaves such a file.
    NotRolled { tail: Tail },
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::NoCapture => {
                f.write_str("a file of a recording of several files whose header states no capture")
            }
            Refusal::RecordId { expected, found } => {
                write!(
                    f,
                    "the header's record id is {found} where its name says {expected}"
                )
            }
            Refusal::RolledFrom { expected, found } => write!(
                f,
                "the header's rolled_from is {found:?} where {expected:?} was expected"
            ),
            Refusal::Timebase { expected, found } => write!(
                f,
                "the header's timebase is {found:?} where the first file's is {expected:?}"
            ),
            Refusal::Hello { expected, found } => write!(
                f,
                "the file's hello is {found:?} where the first file's is {expected:?}"
            ),
            Refusal::Describe { expected, found } => write!(
                f,
                "the file's describe is {found:?} where the first file's is {expected:?}"
            ),
            Refusal::Join { expected, found } => write!(
                f,
                "the file's first index is {found} where the file before it ended at {expected}"
            ),
            Refusal::JoinBehind { position, found } => write!(
                f,
                "the file's first index is {found}, before {position}, where the file before \
                 the absent files ended"
            ),
            Refusal::NotRolled { tail } => write!(
                f,
                "a later file follows a file that was not rolled: its tail is {} ({})",
                tail.verdict.name(),
                tail.reason()
            ),
        }
    }
}

/// How the walk ends.
#[derive(Debug, Clone, PartialEq)]
pub enum SeriesEnd {
    /// The last file's own tail, as it is.
    Tail(Tail),
    /// A refusal, reached after everything valid before it was yielded.
    Refused(Refusal),
}

/// Where and how a walk across a recording stopped.
#[derive(Debug, Clone, PartialEq)]
pub struct SeriesTail {
    /// The file it stopped in.
    pub file: String,
    pub end: SeriesEnd,
    /// The selection's files never opened.
    pub unread: Vec<String>,
}

impl SeriesTail {
    /// The verdict, or `refused`, as one word.
    pub fn name(&self) -> &'static str {
        match &self.end {
            SeriesEnd::Tail(t) => t.verdict.name(),
            SeriesEnd::Refused(_) => "refused",
        }
    }

    /// The verdict's reason or the refusal, in words.
    pub fn reason(&self) -> String {
        match &self.end {
            SeriesEnd::Tail(t) => t.reason(),
            SeriesEnd::Refused(r) => r.to_string(),
        }
    }
}

/// A file that would not open, or a read that failed, with the file's name.
/// A last file after the first that ends inside its header is not one: the
/// walk ends there, its tail `torn`.
#[derive(Debug, thiserror::Error)]
pub enum SeriesReadError {
    #[error("{name}: {source}")]
    Open {
        name: String,
        #[source]
        source: FrameLogError,
    },
    #[error("{name}: {source}")]
    Read {
        name: String,
        #[source]
        source: io::Error,
    },
}

/// A walk across the files of one recording. Iterating yields the walker's
/// own [`Step`]s across every file; once iteration has ended without an
/// error, [`SeriesWalk::tail`] says how.
///
/// The first file's hello and `Describe` are yielded; each later file's are
/// checked equal to the first's and not yielded. Nothing is yielded at a
/// join: a roll is not an event of the stream. A roll inside a segment shows
/// as it is recorded: the later file's `SegmentOpened` with a new id and no
/// `SegmentClosed` for the earlier one. A later file's `SegmentOpened`
/// reports `not_sent_frames` and `resent_frames` 0, as a walk that knows no
/// earlier index does; the join's check holds the indices.
///
/// One recording is one stream on one clock in one epoch, the first header's
/// `timebase`; every index is of that clock in that epoch and runs on across
/// files. Reads no clock.
pub struct SeriesWalk<R: Read, O> {
    selection: Selection,
    open: O,
    meta: LogMeta,
    raw_meta: Vec<u8>,
    missing_prefix: Option<MissingPrefix>,
    /// The file being read and its index in the selection.
    current: Option<(usize, Walk<R>)>,
    files: Vec<FileRead>,
    /// The position the files read so far ended at.
    position: Option<u64>,
    hello: Option<Box<Hello>>,
    description: Option<Description>,
    /// A later file's hello and `Describe` still to be checked.
    head: Head,
    tail: Option<SeriesTail>,
    failed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Head {
    /// The first file: its head is yielded and kept.
    First,
    ExpectHello,
    ExpectDescribe,
    Done,
}

/// Walk the files of `selection`, which `open` opens by their index in
/// [`Selection::names`]. Opens the first file, so [`SeriesWalk::meta`] is
/// there before any step; the others are opened one at a time as the walk
/// reaches them.
pub fn series_walk<R: Read, O>(
    selection: Selection,
    mut open: O,
) -> Result<SeriesWalk<R, O>, SeriesReadError>
where
    O: FnMut(usize) -> Result<FrameLogReader<R>, FrameLogError>,
{
    let reader = open(0).map_err(|source| SeriesReadError::Open {
        name: selection.names()[0].clone(),
        source,
    })?;
    let meta = reader.meta().clone();
    let raw_meta = reader.raw_meta().to_vec();
    let missing_prefix = meta.rolled_from.as_ref().map(|cited| MissingPrefix {
        rolled_from: cited.clone(),
        files: selection.missing_before(),
    });
    let mut walk = SeriesWalk {
        selection,
        open,
        meta,
        raw_meta,
        missing_prefix,
        current: None,
        files: Vec::new(),
        position: None,
        hello: None,
        description: None,
        head: Head::First,
        tail: None,
        failed: false,
    };
    walk.start(0, reader);
    Ok(walk)
}

impl<R: Read, O> SeriesWalk<R, O>
where
    O: FnMut(usize) -> Result<FrameLogReader<R>, FrameLogError>,
{
    pub fn selection(&self) -> &Selection {
        &self.selection
    }

    /// The first file's header; for a capture its `timebase` names the
    /// stream, clock and epoch every index of the walk is in.
    pub fn meta(&self) -> &LogMeta {
        &self.meta
    }

    /// The first file's header metadata exactly as written.
    pub fn raw_meta(&self) -> &[u8] {
        &self.raw_meta
    }

    /// The recording does not start at the capture's start; `None` when the
    /// first file's header names no file before it.
    pub fn missing_prefix(&self) -> Option<&MissingPrefix> {
        self.missing_prefix.as_ref()
    }

    /// Every file opened so far, in order. A last file that ends inside its
    /// header is not among them: the tail names it, `torn` at offset 0.
    pub fn files(&self) -> &[FileRead] {
        &self.files
    }

    /// How the walk ended, once iteration has ended without an error.
    pub fn tail(&self) -> Option<&SeriesTail> {
        self.tail.as_ref()
    }

    /// The index after the last frame accounted for by the steps yielded so
    /// far, of the recording's clock in its epoch: the file being read's
    /// position once it states one, else where the files read before it
    /// ended; `None` before any index is stated.
    pub fn position(&self) -> Option<u64> {
        self.current
            .as_ref()
            .and_then(|(_, walk)| walk.position())
            .or(self.position)
    }

    /// Take file `index`, whose reader is open: check its header and start
    /// its walk, or refuse it.
    fn start(&mut self, index: usize, reader: FrameLogReader<R>) {
        let meta = reader.meta();
        self.files.push(FileRead {
            name: self.selection.names()[index].clone(),
            rolled_from: meta.rolled_from.clone(),
            created_epoch_us: meta.created_epoch_us,
            first_frame: None,
            end_frame: None,
            frames_recorded: 0,
            closed: None,
            tail: None,
        });
        match self.check_header(index, meta) {
            Ok(()) => {
                if index > 0 {
                    self.head = Head::ExpectHello;
                }
                self.current = Some((index, walk(reader)));
            }
            Err(refusal) => self.refuse(index, refusal),
        }
    }

    fn check_header(&self, index: usize, meta: &LogMeta) -> Result<(), Refusal> {
        let several = self.selection.names().len() > 1;
        if several && meta.capture.is_none() {
            return Err(Refusal::NoCapture);
        }
        if let Some(name) = self.selection.series_name(index) {
            if let Some(capture) = &meta.capture
                && capture.record_id != name.record_id
            {
                return Err(Refusal::RecordId {
                    expected: name.record_id.clone(),
                    found: capture.record_id.clone(),
                });
            }
            let expected = name.seq.checked_sub(1).map(|seq| {
                SeriesName {
                    seq,
                    ..name.clone()
                }
                .to_string()
            });
            if meta.rolled_from != expected {
                return Err(Refusal::RolledFrom {
                    expected,
                    found: meta.rolled_from.clone(),
                });
            }
        }
        let timebase = |m: &LogMeta| {
            m.capture
                .as_ref()
                .and_then(|c| c.timebase.clone())
                .map(Box::new)
        };
        if index > 0 && timebase(meta) != timebase(&self.meta) {
            return Err(Refusal::Timebase {
                expected: timebase(&self.meta),
                found: timebase(meta),
            });
        }
        Ok(())
    }

    /// End the walk at file `index` with `refusal`.
    fn refuse(&mut self, index: usize, refusal: Refusal) {
        self.current = None;
        self.files[index].closed = Some(Closed::Refused);
        self.tail = Some(SeriesTail {
            file: self.selection.names()[index].clone(),
            end: SeriesEnd::Refused(refusal),
            unread: self.selection.names()[index + 1..].to_vec(),
        });
    }

    /// What to make of `step` of file `index`: yield it, swallow it (a later
    /// file's head), or refuse the file.
    fn admit(&mut self, index: usize, step: Step) -> Result<Option<Step>, Refusal> {
        match self.head {
            Head::First => match &step {
                Step::Hello { hello, .. } => self.hello = Some(Box::new(hello.clone())),
                Step::Describe { description, .. } => self.description = Some(description.clone()),
                _ => self.head = Head::Done,
            },
            Head::ExpectHello => {
                let found = match step {
                    Step::Hello { hello, .. } => Some(Box::new(hello)),
                    _ => None,
                };
                if found.is_none() || found != self.hello {
                    return Err(Refusal::Hello {
                        expected: self.hello.clone(),
                        found,
                    });
                }
                self.head = if self.description.is_some() {
                    Head::ExpectDescribe
                } else {
                    Head::Done
                };
                return Ok(None);
            }
            Head::ExpectDescribe => {
                let found = match step {
                    Step::Describe { description, .. } => Some(description),
                    _ => None,
                };
                if found != self.description {
                    return Err(Refusal::Describe {
                        expected: self.description.clone(),
                        found,
                    });
                }
                self.head = Head::Done;
                return Ok(None);
            }
            Head::Done => {}
        }
        if self.head == Head::Done
            && let Step::Describe { description, .. } = &step
        {
            // A `Describe` after a later file's hello where the first file
            // had none.
            return Err(Refusal::Describe {
                expected: None,
                found: Some(description.clone()),
            });
        }
        let stated = match &step {
            Step::SegmentOpened { start, .. } => Some(start.base_sample_index),
            Step::Loss { at_frame, .. } | Step::End { at_frame, .. } => Some(*at_frame),
            _ => None,
        };
        let file = &mut self.files[index];
        if let Step::Audio(audio) = &step {
            file.frames_recorded += audio.frames;
        }
        if let Some(found) = stated
            && file.first_frame.is_none()
        {
            file.first_frame = Some(found);
            if index > 0
                && let Some(position) = self.position
            {
                if self.selection.directly_follows(index) {
                    if found != position {
                        return Err(Refusal::Join {
                            expected: position,
                            found,
                        });
                    }
                } else if found < position {
                    return Err(Refusal::JoinBehind { position, found });
                }
            }
        }
        Ok(Some(step))
    }

    /// File `index`'s walk ended with `tail` at `position`: close it, and go
    /// on to the next file or end.
    fn file_ended(
        &mut self,
        index: usize,
        tail: Tail,
        position: Option<u64>,
    ) -> Result<(), SeriesReadError> {
        self.current = None;
        if position.is_some() {
            self.position = position;
        }
        let file = &mut self.files[index];
        file.end_frame = position;
        file.tail = Some(tail.clone());
        let last = index + 1 == self.selection.names().len();
        if last {
            file.closed = Some(Closed::of(&tail.verdict));
            self.tail = Some(SeriesTail {
                file: file.name.clone(),
                end: SeriesEnd::Tail(tail),
                unread: Vec::new(),
            });
            return Ok(());
        }
        if tail.verdict != Verdict::Unterminated {
            self.refuse(index, Refusal::NotRolled { tail });
            return Ok(());
        }
        file.closed = Some(Closed::Rolled);
        let next = index + 1;
        let name = self.selection.names()[next].clone();
        match (self.open)(next) {
            Ok(reader) => self.start(next, reader),
            // The last file ends inside its header, as one a recorder has
            // created and not yet written its head to: it is the recording's
            // torn end, holding nothing.
            Err(FrameLogError::Io(e))
                if e.kind() == io::ErrorKind::UnexpectedEof
                    && next + 1 == self.selection.names().len() =>
            {
                self.tail = Some(SeriesTail {
                    file: name,
                    end: SeriesEnd::Tail(Tail {
                        verdict: Verdict::Torn,
                        offset: 0,
                        open_segment: None,
                    }),
                    unread: Vec::new(),
                });
            }
            Err(source) => return Err(SeriesReadError::Open { name, source }),
        }
        Ok(())
    }
}

impl<R: Read, O> Iterator for SeriesWalk<R, O>
where
    O: FnMut(usize) -> Result<FrameLogReader<R>, FrameLogError>,
{
    type Item = Result<Step, SeriesReadError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if self.failed {
                return None;
            }
            let (index, walk) = self.current.as_mut()?;
            let index = *index;
            match walk.next() {
                Some(Err(source)) => {
                    self.failed = true;
                    return Some(Err(SeriesReadError::Read {
                        name: self.selection.names()[index].clone(),
                        source,
                    }));
                }
                Some(Ok(step)) => match self.admit(index, step) {
                    Ok(Some(step)) => return Some(Ok(step)),
                    Ok(None) => {}
                    Err(refusal) => {
                        self.refuse(index, refusal);
                        return None;
                    }
                },
                None => {
                    let tail = walk
                        .tail()
                        .cloned()
                        .expect("a walk that ends without an error has a tail");
                    // `Iterator::position` on `&mut Walk` would shadow it.
                    let position = Walk::position(walk);
                    if let Err(e) = self.file_ended(index, tail, position) {
                        self.failed = true;
                        return Some(Err(e));
                    }
                }
            }
        }
    }
}
