//! What a recording holds, read across its files as one: what
//! [`summarize`](crate::summarize) says of one file, over the whole recording,
//! with each file read, what is missing, and how the walk ended.
//!
//! **Clocks.** As a file's summary: every count and index is of the recorded
//! stream's clock in the epoch the first header's `timebase` names, which
//! every file states alike; every `mono_us` is the recording host's
//! `CLOCK_MONOTONIC` in the boot the header names and every `wall_us` its
//! `CLOCK_REALTIME`. `frames_delivered` spans the indices of absent files. A
//! first index that is not the capture's first is stated as a missing
//! prefix. A file's `created_epoch_us` is the writing host's
//! `CLOCK_REALTIME`, which may step, and orders nothing.

use std::io::Read;

use serde::Serialize;
use wire_frames::wire::Hello;

use crate::series_walk::{MissingPrefix, SeriesTail, SeriesWalk};
use crate::summary::{CaptureSummary, Figures, SummaryError, TailSummary, accumulate};
use crate::{FrameLogError, FrameLogReader, Step};

/// What a recording holds, over all of its files read.
#[derive(Debug, Serialize)]
pub struct SeriesSummary {
    /// The first file's header metadata as written.
    pub header: serde_json::Value,
    /// `header.capture.record_id`, if the recording has one.
    pub record_id: Option<String>,
    pub hello: Hello,
    pub capture: Option<CaptureSummary>,
    /// Every file opened, in order.
    pub files: Vec<FileSummary>,
    pub missing: MissingSummary,
    /// Over the whole recording; serialised as the summary's own fields.
    #[serde(flatten)]
    pub figures: Figures,
    pub tail: SeriesTailSummary,
}

/// One file of a recording as the walk read it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FileSummary {
    pub name: String,
    pub rolled_from: Option<String>,
    pub created_epoch_us: u64,
    /// The first index it states; `None` for a file that states none.
    pub first_frame: Option<u64>,
    /// The position it ended at; `None` for a file that states no index.
    pub end_frame: Option<u64>,
    pub frames_recorded: u64,
    /// `rolled`, `ended`, `unterminated`, `torn`, `corrupt` or `refused`.
    pub closed: &'static str,
    /// The file's own tail, for the file the walk stopped in; `None` for
    /// every other file, and for one refused at its header.
    pub tail: Option<TailSummary>,
}

/// What the recording's names and first header say is missing.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MissingSummary {
    /// `None` when the first file's header names no file before it.
    pub prefix: Option<MissingPrefix>,
    pub between: Vec<BetweenSummary>,
}

/// Files absent between two present ones, with the indices on either side.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BetweenSummary {
    pub after: String,
    pub before: String,
    pub files: u32,
    /// Where the file before the hole ended; `None` if the walk did not
    /// reach its end or it states no index.
    pub from_frame: Option<u64>,
    /// The first index of the file after the hole; `None` if the walk did not
    /// reach it or it states none.
    pub to_frame: Option<u64>,
}

/// Where and how the walk across a recording stopped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SeriesTailSummary {
    /// The file it stopped in.
    pub file: String,
    /// The last file's verdict (`ended`, `unterminated`, `torn`, `corrupt`),
    /// or `refused`.
    pub end: &'static str,
    /// The verdict's reason, or the refusal with what was expected and found.
    pub reason: String,
    /// The selection's files never opened.
    pub unread: Vec<String>,
}

impl From<&SeriesTail> for SeriesTailSummary {
    fn from(t: &SeriesTail) -> Self {
        SeriesTailSummary {
            file: t.file.clone(),
            end: t.name(),
            reason: t.reason(),
            unread: t.unread.clone(),
        }
    }
}

/// Summarise the recording `walk` reads, from its first step. A file that
/// will not open or a read that fails is [`SummaryError::Series`]; a first
/// file with no hello is [`SummaryError::RecordingNoHello`]. A refusal is not
/// an error: the summary covers everything before it, and its tail states
/// it.
pub fn summarize_series<R: Read, O>(
    mut walk: SeriesWalk<R, O>,
) -> Result<SeriesSummary, SummaryError>
where
    O: FnMut(usize) -> Result<FrameLogReader<R>, FrameLogError>,
{
    let header: serde_json::Value = serde_json::from_slice(walk.raw_meta())
        .map_err(|e| SummaryError::Open(FrameLogError::BadMeta(e)))?;
    let record_id = walk.meta().capture.as_ref().map(|c| c.record_id.clone());
    let hello = match walk.next() {
        Some(Ok(Step::Hello { hello, .. })) => hello,
        Some(Ok(_)) => unreachable!("the walk yields the first file's hello first"),
        Some(Err(e)) => return Err(SummaryError::Series(e)),
        None => {
            let tail = walk.tail().expect("iteration ended without an error");
            return Err(SummaryError::RecordingNoHello(tail.into()));
        }
    };
    let whole = accumulate(&hello, walk.by_ref()).map_err(SummaryError::Series)?;
    let series_tail = walk.tail().expect("iteration ended without an error");
    let files: Vec<FileSummary> = walk
        .files()
        .iter()
        .map(|f| FileSummary {
            name: f.name.clone(),
            rolled_from: f.rolled_from.clone(),
            created_epoch_us: f.created_epoch_us.0,
            first_frame: f.first_frame,
            end_frame: f.end_frame,
            frames_recorded: f.frames_recorded,
            closed: f
                .closed
                .expect("a walk that ended closed every file it opened")
                .name(),
            tail: f
                .tail
                .as_ref()
                .filter(|_| f.name == series_tail.file)
                .map(TailSummary::from),
        })
        .collect();
    let file = |name: &str| walk.files().iter().find(|f| f.name == name);
    let between = walk
        .selection()
        .missing_between()
        .iter()
        .map(|m| BetweenSummary {
            after: m.after.clone(),
            before: m.before.clone(),
            files: m.files,
            from_frame: file(&m.after).and_then(|f| f.end_frame),
            to_frame: file(&m.before).and_then(|f| f.first_frame),
        })
        .collect();
    let prefix = walk.missing_prefix().cloned();
    Ok(SeriesSummary {
        header,
        record_id,
        hello,
        capture: whole.capture,
        files,
        missing: MissingSummary { prefix, between },
        figures: whole.figures,
        tail: series_tail.into(),
    })
}
