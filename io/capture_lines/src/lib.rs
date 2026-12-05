//! A capture's events as event lines, and why a capture failed.
//!
//! One line per event, in the envelope of [`event_lines`]; every line carries
//! the clocks of its event as `mono_us` and `wall_us`. The lines are
//! `capture_started`, `capture_gap`, `capture_late`, `capture_level`,
//! `capture_rolled`, `capture_pruned`, `capture_stopped` and `capture_failed`.
//! A reader may act on each line alone; what it may conclude is written on
//! each method of [`CaptureLines`].
//!
//! A recorded capture names its series: `capture_started` carries the
//! recording's `record_id`, its directory and first file, its budget and file
//! size, what the directory held before the run and the device state its
//! headers state, and every later line its
//! `record_id`, as its first fields. `capture_rolled` names each next file and
//! `capture_pruned` each file the budget removed, so the lines alone give the files left.
//! The key is absent from every line of a capture that is not recorded, and
//! from a line written before the log's header exists.
//!
//! **Clocks.** Every `frame`, `at_frame`, `frames` and `backlog_frames` is a
//! frame index or count of the capture stream's clock, counted from 0 at the
//! capture's open, in the epoch the process minted; `mono_us` is this host's
//! `CLOCK_MONOTONIC` and `wall_us` its `CLOCK_REALTIME`. The lines name no
//! stream or epoch: `record_id` leads to the header that does. A
//! `capture_gap` with `frames: null` is a break of the capture clock.

use std::io::Write;

use alsa_pcm::{CaptureError, Captured, CardInfo, ClockPair, Opened, SelectError};
use audio_input::{ChannelLevel, ChannelRole, Lateness, StreamSpec};
use capture_recorder::{
    BacklogGap, DestinationError, RecordFailure, SeriesError, SeriesEvent, StartError,
};
use event_lines::Lines;
use frame_log::DeviceState;
use pcm_lines::GrantedLine;
use serde::Serialize;

/// Why a capture failed; `capture_failed`'s `reason` states its
/// [`FailReason::name`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailReason {
    /// No card matched the name asked for.
    NoCard,
    /// More than one card matched the name asked for.
    AmbiguousCard,
    /// The card list could not be read, or the capture PCM would not open; a
    /// busy device says so in `detail`.
    Open,
    /// The device refused the parameters, and `detail` carries what it
    /// advertises; or the recording is one its log's head cannot state.
    Params,
    /// The recording's directory was refused or could not be listed, its
    /// first file could not be created or given its header, or it has no run
    /// number left; or the file a front end's lines go to would not open;
    /// `detail` says which.
    Destination,
    /// The stream failed past recovery, would not start, or delivered nothing
    /// for too long. A recorded log ends with `End{stream_died}` where the
    /// writer could still write it.
    StreamDied,
    /// Free space fell under the floor; the log ends with
    /// `End{destination_full}`.
    DestinationFull,
    /// A write to the destination failed; `detail` says whether the log ends
    /// with `End{write_failed}`.
    WriteFailed,
    /// The writer had not reported within the bound after the stream stopped.
    /// It may have been held writing or syncing after the end, so whether the
    /// log ends is for its reader to say.
    WriteStalled,
    /// The series' next file could not be created or given its head; `detail`
    /// says whether the current file ends with `End{write_failed}`.
    RollFailed,
    /// A recording the budget asked to delete could not be deleted, when the
    /// series was opened or at a roll; at a roll, `detail` says whether the
    /// current file ends with `End{destination_full}`.
    PruneFailed,
}

impl FailReason {
    /// The text `capture_failed`'s `reason` states for this reason.
    pub fn name(self) -> &'static str {
        match self {
            Self::NoCard => "no_card",
            Self::AmbiguousCard => "ambiguous_card",
            Self::Open => "open",
            Self::Params => "params",
            Self::Destination => "destination",
            Self::StreamDied => "stream_died",
            Self::DestinationFull => "destination_full",
            Self::WriteFailed => "write_failed",
            Self::WriteStalled => "write_stalled",
            Self::RollFailed => "roll_failed",
            Self::PruneFailed => "prune_failed",
        }
    }

    /// The reason a capture that ended in `error` failed.
    pub fn of(error: &CaptureError) -> Self {
        match error {
            CaptureError::Select(SelectError::NoMatch { .. }) => Self::NoCard,
            CaptureError::Select(SelectError::Ambiguous { .. }) => Self::AmbiguousCard,
            CaptureError::Enumerate { .. } | CaptureError::Open { .. } => Self::Open,
            CaptureError::Params { .. } => Self::Params,
            CaptureError::Stream { .. } | CaptureError::Stalled { .. } => Self::StreamDied,
        }
    }
}

impl From<RecordFailure> for FailReason {
    fn from(failure: RecordFailure) -> Self {
        match failure {
            RecordFailure::DestinationFull => Self::DestinationFull,
            RecordFailure::WriteFailed => Self::WriteFailed,
            RecordFailure::WriteStalled => Self::WriteStalled,
            RecordFailure::RollFailed => Self::RollFailed,
            RecordFailure::PruneFailed => Self::PruneFailed,
        }
    }
}

impl From<&DestinationError> for FailReason {
    fn from(error: &DestinationError) -> Self {
        match error {
            DestinationError::Refused(_) => Self::Destination,
        }
    }
}

impl From<&SeriesError> for FailReason {
    fn from(error: &SeriesError) -> Self {
        match error {
            SeriesError::List(_) | SeriesError::Create(_) | SeriesError::Runs(_) => {
                Self::Destination
            }
            SeriesError::Prune(_) => Self::PruneFailed,
            SeriesError::Recording(_) => Self::Params,
        }
    }
}

impl From<&StartError> for FailReason {
    fn from(error: &StartError) -> Self {
        match error {
            StartError::Params(_) => Self::Params,
            StartError::Destination(_) => Self::Destination,
        }
    }
}

/// The series a capture is recorded in, as `capture_started` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Recorded<'a> {
    /// The id every file's header carries.
    pub record_id: &'a str,
    /// The directory, as the series' directory displays itself.
    pub dir: &'a str,
    /// The first file's name in it.
    pub file: &'a str,
    pub budget_bytes: u64,
    pub file_bytes: u64,
    /// Recordings the directory held before this run deleted any.
    pub found_files: u64,
    /// Their total length.
    pub found_bytes: u64,
    /// What was read of the device's state, the value every file's header
    /// states; the key is absent when the series' header states none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_state: Option<&'a DeviceState>,
}

/// One card as `capture_started` and `capture_failed` state it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct CardLine<'a> {
    /// The kernel's card index, as ALSA reports it.
    index: i32,
    name: &'a str,
    long_name: &'a str,
}

impl<'a> From<&'a CardInfo> for CardLine<'a> {
    fn from(c: &'a CardInfo) -> Self {
        CardLine {
            index: c.index,
            name: &c.name,
            long_name: &c.long_name,
        }
    }
}

#[derive(Serialize)]
struct Asked {
    rate_hz: u32,
    format: &'static str,
    channels: usize,
}

#[derive(Serialize)]
struct CaptureStarted<'a> {
    #[serde(flatten)]
    recorded: Option<Recorded<'a>>,
    card: Option<CardLine<'a>>,
    device: &'a str,
    asked: Asked,
    granted: GrantedLine,
    roles: Vec<String>,
    frame: u64,
    mono_us: u64,
    wall_us: u64,
}

#[derive(Serialize)]
struct CaptureGap<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    record_id: Option<&'a str>,
    cause: &'static str,
    at_frame: u64,
    frames: Option<u64>,
    detail: &'a str,
    mono_us: u64,
    wall_us: u64,
}

#[derive(Serialize)]
struct CaptureLate<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    record_id: Option<&'a str>,
    at_frame: u64,
    backlog_frames: u32,
    mono_us: u64,
    wall_us: u64,
}

#[derive(Serialize)]
struct CaptureRolled<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    record_id: Option<&'a str>,
    closed: &'a str,
    closed_bytes: u64,
    opened: &'a str,
    at_frame: u64,
    mono_us: u64,
    wall_us: u64,
}

#[derive(Serialize)]
struct CapturePruned<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    record_id: Option<&'a str>,
    file: &'a str,
    bytes: u64,
    mono_us: u64,
    wall_us: u64,
}

#[derive(Serialize)]
struct ChannelLine {
    role: String,
    min: i32,
    max: i32,
    peak_dbfs: Option<f32>,
    rms_dbfs: Option<f32>,
}

#[derive(Serialize)]
struct CaptureLevel<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    record_id: Option<&'a str>,
    frames: u64,
    backlog_frames: u32,
    gaps: u64,
    channels: Vec<ChannelLine>,
    mono_us: u64,
    wall_us: u64,
}

#[derive(Serialize)]
struct CaptureStopped<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    record_id: Option<&'a str>,
    frames: u64,
    gaps: u64,
    mono_us: u64,
    wall_us: u64,
}

#[derive(Serialize)]
struct CaptureFailed<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    record_id: Option<&'a str>,
    reason: &'static str,
    detail: String,
    at_frame: Option<u64>,
    mono_us: u64,
    wall_us: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    cards: Option<Vec<CardLine<'a>>>,
}

/// The `capture_failed` a [`CaptureLines`] wrote: its `reason` and `detail`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed {
    pub reason: FailReason,
    pub detail: String,
}

/// Writes a capture's event lines.
pub struct CaptureLines<W: Write> {
    lines: Lines<W>,
    /// The log's id, once `started` was given one.
    record_id: Option<String>,
    /// The block of a turn since the last block or gap was dropped into a
    /// `writer_backlog` gap.
    after_drop: bool,
    /// The `capture_failed` written, once one was.
    failure: Option<Failed>,
}

impl<W: Write> CaptureLines<W> {
    pub fn new(lines: Lines<W>) -> Self {
        CaptureLines {
            lines,
            record_id: None,
            after_drop: false,
            failure: None,
        }
    }

    /// `capture_started`: the stream is running. `card` is `null` for a device
    /// opened by its ALSA name; `asked` is the spec, `granted` what the device
    /// granted; `roles` names each interleave position. `frame` is always 0:
    /// the position the clocks anchor. Given a `recording`, the line carries
    /// its keys first, and every later line its `record_id`.
    pub fn started(
        &mut self,
        opened: &Opened,
        spec: &StreamSpec<'_>,
        at: ClockPair,
        recording: Option<Recorded<'_>>,
    ) {
        self.record_id = recording.map(|r| r.record_id.to_owned());
        self.lines.emit(
            "capture_started",
            &CaptureStarted {
                recorded: recording,
                card: opened.card.as_ref().map(CardLine::from),
                device: &opened.device,
                asked: Asked {
                    rate_hz: spec.rate_hz(),
                    format: spec.format().name(),
                    channels: spec.channels(),
                },
                granted: GrantedLine::from(&opened.granted),
                roles: spec.roles().iter().map(ChannelRole::to_string).collect(),
                frame: 0,
                mono_us: at.mono_us,
                wall_us: at.wall_us,
            },
        );
    }

    /// What one turn came to. A gap is `capture_gap`: audio is missing at
    /// `at_frame`, `frames` long or `null` when not known. The first block of a
    /// late run is `capture_late`: the reader fell a period or more behind at
    /// `at_frame`, and nothing was lost; one line per run, and a gap ends a run.
    /// Any other block, and an idle turn, writes nothing.
    ///
    /// In a recorded capture, a block the recorder dropped is part of a
    /// `writer_backlog` gap and is not shown here but to [`Self::dropped`]; it
    /// ends a late run as any gap does, so the next late block shown here
    /// starts one. The late runs these lines name before the log's end are
    /// then the late runs the log holds. A log the writer ended itself ends at
    /// its own position, behind the stream's: a block it had queued and not
    /// written was shown here, and a line at or past the log's end may name a
    /// run the log does not hold.
    pub fn captured(&mut self, captured: &Captured<'_>) {
        let after_drop = match captured {
            Captured::Idle => self.after_drop,
            Captured::Gap { .. } | Captured::Block { .. } => false,
        };
        let record_id = self.record_id.as_deref();
        match captured {
            Captured::Gap { gap, detail, at } => self.lines.emit(
                "capture_gap",
                &CaptureGap {
                    record_id,
                    cause: gap.cause.name(),
                    at_frame: gap.at_frame,
                    frames: gap.frames,
                    detail,
                    mono_us: at.mono_us,
                    wall_us: at.wall_us,
                },
            ),
            Captured::Block {
                block,
                lateness,
                backlog_frames,
                read_at,
            } if *lateness == Lateness::LateRunStarts
                || (*lateness == Lateness::LateRunContinues && self.after_drop) =>
            {
                self.lines.emit(
                    "capture_late",
                    &CaptureLate {
                        record_id,
                        at_frame: block.first_frame(),
                        backlog_frames: *backlog_frames,
                        mono_us: read_at.mono_us,
                        wall_us: read_at.wall_us,
                    },
                )
            }
            Captured::Block { .. } | Captured::Idle => {}
        }
        self.after_drop = after_drop;
    }

    /// The block of this turn was dropped into a `writer_backlog` gap, which
    /// [`Self::backlog_gap`] announces once its length is final. It writes
    /// nothing, and ends the late run the lines are in: the next late block
    /// shown to [`Self::captured`] starts a run.
    pub fn dropped(&mut self) {
        self.after_drop = true;
    }

    /// `capture_gap` with cause `writer_backlog`: blocks the device delivered
    /// and the recorder dropped before the log, `frames` exactly, from
    /// `at_frame`; written when the gap entered the recorder's queue.
    pub fn backlog_gap(&mut self, gap: &BacklogGap) {
        self.lines.emit(
            "capture_gap",
            &CaptureGap {
                record_id: self.record_id.as_deref(),
                cause: "writer_backlog",
                at_frame: gap.at_frame,
                frames: Some(gap.frames),
                detail: gap.detail,
                mono_us: gap.at.mono_us,
                wall_us: gap.at.wall_us,
            },
        );
    }

    /// `capture_level`: each channel's level over an interval, in `roles`
    /// order. `frames` is the delivered position and `backlog_frames` the
    /// frames waiting in the device at `at`, so `frames + backlog_frames` is
    /// how many frames the device had produced then, gaps aside; `gaps` counts
    /// the gaps so far.
    ///
    /// `roles` and `levels` are one per channel; a different count is a defect
    /// of the caller and panics.
    pub fn level(
        &mut self,
        position: u64,
        backlog_frames: u32,
        gaps: u64,
        roles: &[ChannelRole],
        levels: &[ChannelLevel],
        at: ClockPair,
    ) {
        assert_eq!(
            roles.len(),
            levels.len(),
            "one level per role: {} roles, {} levels",
            roles.len(),
            levels.len()
        );
        let channels = roles
            .iter()
            .zip(levels)
            .map(|(role, level)| ChannelLine {
                role: role.to_string(),
                min: level.min,
                max: level.max,
                peak_dbfs: level.peak_dbfs(),
                rms_dbfs: level.rms_dbfs(),
            })
            .collect();
        self.lines.emit(
            "capture_level",
            &CaptureLevel {
                record_id: self.record_id.as_deref(),
                frames: position,
                backlog_frames,
                gaps,
                channels,
                mono_us: at.mono_us,
                wall_us: at.wall_us,
            },
        );
    }

    /// What the recorder did to its series' directory. A roll is
    /// `capture_rolled`: `closed` was synced and closed at `closed_bytes`, and
    /// the recording carries on in `opened`, whose first index is `at_frame`.
    /// A deletion is `capture_pruned`: `file`, a recording of `bytes`, is gone,
    /// deleted to keep the budget or found already gone when it came to be
    /// deleted. One written while the series is opened, before
    /// `capture_started`, carries no `record_id`.
    pub fn series(&mut self, event: &SeriesEvent) {
        let record_id = self.record_id.as_deref();
        match event {
            SeriesEvent::Rolled {
                closed,
                closed_bytes,
                opened,
                at_frame,
                at,
            } => self.lines.emit(
                "capture_rolled",
                &CaptureRolled {
                    record_id,
                    closed,
                    closed_bytes: *closed_bytes,
                    opened,
                    at_frame: *at_frame,
                    mono_us: at.mono_us,
                    wall_us: at.wall_us,
                },
            ),
            SeriesEvent::Pruned { file, bytes, at } => self.lines.emit(
                "capture_pruned",
                &CapturePruned {
                    record_id,
                    file,
                    bytes: *bytes,
                    mono_us: at.mono_us,
                    wall_us: at.wall_us,
                },
            ),
        }
    }

    /// `capture_stopped`: the capture stopped as asked, after delivering
    /// `frames` frames with `gaps` gaps between them.
    pub fn stopped(&mut self, frames: u64, gaps: u64, at: ClockPair) {
        self.lines.emit(
            "capture_stopped",
            &CaptureStopped {
                record_id: self.record_id.as_deref(),
                frames,
                gaps,
                mono_us: at.mono_us,
                wall_us: at.wall_us,
            },
        );
    }

    /// `capture_failed`: the capture is over and did not stop as asked.
    /// `detail` is the error's text; `at_frame` the position reached, `null`
    /// before the stream started; `cards` every card the kernel presented, for
    /// `no_card` and `ambiguous_card` only.
    pub fn failed(&mut self, error: &CaptureError, at_frame: Option<u64>, at: ClockPair) {
        let cards = match error {
            CaptureError::Select(e) => Some(e.cards().iter().map(CardLine::from).collect()),
            _ => None,
        };
        self.emit_failed(
            FailReason::of(error),
            error.to_string(),
            at_frame,
            at,
            cards,
        );
    }

    /// `capture_failed` for a failure that is not a [`CaptureError`]: the
    /// destination's, the series' or the recorder's. `at_frame` and `detail` as for
    /// [`Self::failed`]; no `cards`.
    pub fn failed_as(
        &mut self,
        reason: FailReason,
        detail: &str,
        at_frame: Option<u64>,
        at: ClockPair,
    ) {
        self.emit_failed(reason, detail.to_owned(), at_frame, at, None);
    }

    fn emit_failed(
        &mut self,
        reason: FailReason,
        detail: String,
        at_frame: Option<u64>,
        at: ClockPair,
        cards: Option<Vec<CardLine<'_>>>,
    ) {
        self.lines.emit(
            "capture_failed",
            &CaptureFailed {
                record_id: self.record_id.as_deref(),
                reason: reason.name(),
                detail: detail.clone(),
                at_frame,
                mono_us: at.mono_us,
                wall_us: at.wall_us,
                cards,
            },
        );
        self.failure = Some(Failed { reason, detail });
    }

    /// The reason and detail of the `capture_failed` these lines wrote, `None`
    /// before one was written. `capture_failed` is a capture's one terminal
    /// line, so it is the failure that ended the capture.
    pub fn failure(&self) -> Option<&Failed> {
        self.failure.as_ref()
    }

    /// The event lines these are written on, for a caller's own lines between
    /// them.
    pub fn lines(&mut self) -> &mut Lines<W> {
        &mut self.lines
    }

    pub fn into_inner(self) -> W {
        self.lines.into_inner()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alsa_pcm::StreamGranted;
    use audio_input::{Gap, InputBlock, LevelMeter, LossCause, SampleFormat};
    use frame_log::NotAttemptedWhy;
    use serde_json::Value;

    const AT: ClockPair = ClockPair {
        mono_us: 1_000,
        wall_us: 2_000,
    };

    const ROLES: [ChannelRole; 3] = [
        ChannelRole::Beam { index: 0 },
        ChannelRole::Microphone { index: 0 },
        ChannelRole::PlaybackReference,
    ];

    fn spec() -> StreamSpec<'static> {
        StreamSpec::new(16_000, SampleFormat::S16Le, &ROLES).unwrap()
    }

    fn flex() -> CardInfo {
        CardInfo {
            index: 2,
            name: "reSpeaker Flex XVF3800 L16K6Ch".to_owned(),
            long_name: "Seeed Studio reSpeaker Flex XVF3800 L16K6Ch at usb-x".to_owned(),
        }
    }

    fn other() -> CardInfo {
        CardInfo {
            index: 0,
            name: "HDA Intel PCH".to_owned(),
            long_name: "HDA Intel PCH at 0xf0000000".to_owned(),
        }
    }

    /// The lines `write` wrote, each parsed.
    fn written(write: impl FnOnce(&mut CaptureLines<Vec<u8>>)) -> Vec<Value> {
        let mut lines = CaptureLines::new(Lines::new("test", Vec::new()));
        write(&mut lines);
        String::from_utf8(lines.into_inner())
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn one(write: impl FnOnce(&mut CaptureLines<Vec<u8>>)) -> Value {
        let mut all = written(write);
        assert_eq!(all.len(), 1, "{all:?}");
        all.remove(0)
    }

    fn failed(error: &CaptureError, at_frame: Option<u64>) -> Value {
        one(|l| l.failed(error, at_frame, AT))
    }

    fn stream_died() -> CaptureError {
        CaptureError::Stream {
            reason: "recovery failed".to_owned(),
        }
    }

    #[test]
    fn a_card_line_carries_the_kernel_names() {
        let card = flex();
        let line = CardLine::from(&card);
        assert_eq!(line.index, 2);
        assert_eq!(line.name, "reSpeaker Flex XVF3800 L16K6Ch");
        assert_eq!(
            line.long_name,
            "Seeed Studio reSpeaker Flex XVF3800 L16K6Ch at usb-x"
        );
    }

    #[test]
    fn each_error_has_its_reason() {
        let cases = [
            (
                CaptureError::Select(SelectError::NoMatch {
                    needle: "x".to_owned(),
                    cards: vec![],
                }),
                FailReason::NoCard,
            ),
            (
                CaptureError::Select(SelectError::Ambiguous {
                    needle: "x".to_owned(),
                    cards: vec![],
                    matched: vec![],
                }),
                FailReason::AmbiguousCard,
            ),
            (
                CaptureError::Enumerate {
                    detail: "d".to_owned(),
                },
                FailReason::Open,
            ),
            (
                CaptureError::Open {
                    device: "hw:2,0".to_owned(),
                    detail: "busy".to_owned(),
                },
                FailReason::Open,
            ),
            (
                CaptureError::Params {
                    device: "hw:2,0".to_owned(),
                    detail: "refused".to_owned(),
                },
                FailReason::Params,
            ),
            (stream_died(), FailReason::StreamDied),
            (
                CaptureError::Stalled {
                    waited_ms: 2_000,
                    timeouts: 20,
                },
                FailReason::StreamDied,
            ),
        ];
        for (error, reason) in cases {
            assert_eq!(FailReason::of(&error), reason, "{error:?}");
        }
    }

    #[test]
    fn cards_are_omitted_unless_given_and_reasons_are_snake_case() {
        let ambiguous = CaptureError::Select(SelectError::Ambiguous {
            needle: "Flex".to_owned(),
            cards: vec![flex(), other()],
            matched: vec![0, 2],
        });
        let some = failed(&ambiguous, None);
        assert_eq!(some["event"], "capture_failed");
        assert_eq!(some["reason"], "ambiguous_card");
        assert!(some["at_frame"].is_null());
        assert_eq!(some["cards"][0]["index"], 2);
        assert_eq!(some["cards"][1]["name"], "HDA Intel PCH");

        let none = failed(
            &CaptureError::Params {
                device: "hw:2,0".to_owned(),
                detail: "refused".to_owned(),
            },
            None,
        );
        assert!(none.get("cards").is_none(), "{none}");
        assert_eq!(none["reason"], "params");
    }

    #[test]
    fn only_the_two_card_refusals_list_cards() {
        let errors = [
            CaptureError::Enumerate {
                detail: "d".to_owned(),
            },
            CaptureError::Open {
                device: "hw:2,0".to_owned(),
                detail: "busy".to_owned(),
            },
            CaptureError::Params {
                device: "hw:2,0".to_owned(),
                detail: "refused".to_owned(),
            },
            stream_died(),
            CaptureError::Stalled {
                waited_ms: 2_000,
                timeouts: 20,
            },
        ];
        for error in &errors {
            let line = failed(error, Some(1));
            assert!(line.get("cards").is_none(), "{line}");
        }
    }

    #[test]
    fn an_unknown_card_is_refused_with_every_card_listed() {
        let error = CaptureError::Select(SelectError::NoMatch {
            needle: "NoSuchCard".to_owned(),
            cards: vec![other(), flex()],
        });
        let all = written(|l| l.failed(&error, None, AT));
        assert_eq!(all.len(), 1);
        let line = &all[0];
        assert_eq!(line["reason"], "no_card");
        assert!(line["at_frame"].is_null());
        assert_eq!(line["detail"], error.to_string());
        let cards = line["cards"].as_array().unwrap();
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0]["index"], 0);
        assert_eq!(cards[1]["index"], 2);
        assert_eq!(cards[1]["name"], "reSpeaker Flex XVF3800 L16K6Ch");
        assert_eq!(
            cards[1]["long_name"],
            "Seeed Studio reSpeaker Flex XVF3800 L16K6Ch at usb-x"
        );
    }

    #[test]
    fn twenty_timeouts_in_a_row_end_the_stream() {
        let line = failed(
            &CaptureError::Stalled {
                waited_ms: 2_000,
                timeouts: 20,
            },
            Some(60),
        );
        assert_eq!(line["reason"], "stream_died");
        assert_eq!(line["at_frame"], 60);
        assert!(
            line["detail"]
                .as_str()
                .unwrap()
                .contains("delivered nothing"),
            "{line}"
        );
    }

    #[test]
    fn a_stream_that_dies_ends_the_record_with_stream_died() {
        let line = failed(&stream_died(), Some(80));
        assert_eq!(line["reason"], "stream_died");
        assert_eq!(line["at_frame"], 80);
        assert!(
            line["detail"].as_str().unwrap().contains("recovery failed"),
            "{line}"
        );
        assert_eq!(line["mono_us"], 1_000);
        assert_eq!(line["wall_us"], 2_000);
    }

    #[test]
    fn a_stream_that_will_not_start_is_refused_before_any_record() {
        let line = failed(
            &CaptureError::Stream {
                reason: "would not start".to_owned(),
            },
            None,
        );
        assert_eq!(line["reason"], "stream_died");
        assert!(line["at_frame"].is_null());
    }

    #[test]
    fn started_states_the_card_the_ask_the_grant_and_the_roles() {
        let opened = Opened {
            card: Some(flex()),
            device: "hw:2,0".to_owned(),
            granted: StreamGranted {
                rate_hz: 16_000,
                channels: 3,
                format: SampleFormat::S16Le,
                period_frames: 320,
                buffer_frames: 5_120,
            },
        };
        let line = one(|l| l.started(&opened, &spec(), AT, None));
        assert_eq!(line["event"], "capture_started");
        assert_eq!(line["card"]["index"], 2);
        assert_eq!(line["card"]["name"], "reSpeaker Flex XVF3800 L16K6Ch");
        assert_eq!(line["device"], "hw:2,0");
        assert_eq!(line["asked"]["rate_hz"], 16_000);
        assert_eq!(line["asked"]["format"], "s16_le");
        assert_eq!(line["asked"]["channels"], 3);
        assert_eq!(line["granted"]["rate_hz"], 16_000);
        assert_eq!(line["granted"]["format"], "s16_le");
        assert_eq!(line["granted"]["channels"], 3);
        assert_eq!(line["granted"]["period_frames"], 320);
        assert_eq!(line["granted"]["buffer_frames"], 5_120);
        assert_eq!(
            line["roles"],
            serde_json::json!(["beam0", "mic0", "reference"])
        );
        assert_eq!(line["frame"], 0);
        assert_eq!(line["mono_us"], 1_000);
        assert_eq!(line["wall_us"], 2_000);
        assert!(line["ts_ms"].is_u64());
    }

    #[test]
    fn a_device_opened_by_name_has_no_card() {
        let opened = Opened {
            card: None,
            device: "null".to_owned(),
            granted: StreamGranted {
                rate_hz: 16_000,
                channels: 3,
                format: SampleFormat::S16Le,
                period_frames: 320,
                buffer_frames: 5_120,
            },
        };
        let line = one(|l| l.started(&opened, &spec(), AT, None));
        assert!(line["card"].is_null(), "{line}");
        assert_eq!(line["device"], "null");
    }

    #[test]
    fn an_unmeasured_gap_is_one_line_with_null_frames() {
        let captured = Captured::Gap {
            gap: Gap {
                at_frame: 100,
                frames: None,
                cause: LossCause::Overrun,
            },
            detail: "ALSA function 'snd_pcm_readi' failed (errno 32)".to_owned(),
            at: AT,
        };
        let line = one(|l| l.captured(&captured));
        assert_eq!(line["event"], "capture_gap");
        assert_eq!(line["cause"], "overrun");
        assert_eq!(line["at_frame"], 100);
        assert!(line["frames"].is_null(), "{line}");
        assert!(line["detail"].as_str().unwrap().contains("errno"));
        assert_eq!(line["mono_us"], 1_000);
        assert_eq!(line["wall_us"], 2_000);
    }

    #[test]
    fn a_measured_gap_states_its_length() {
        let captured = Captured::Gap {
            gap: Gap {
                at_frame: 100,
                frames: Some(40),
                cause: LossCause::Suspend,
            },
            detail: String::new(),
            at: AT,
        };
        let line = one(|l| l.captured(&captured));
        assert_eq!(line["cause"], "suspend");
        assert_eq!(line["frames"], 40);
    }

    #[test]
    fn only_the_first_block_of_a_late_run_is_a_line() {
        let spec = spec();
        let bytes = [0u8; 6 * 4];
        let block = |lateness| Captured::Block {
            block: InputBlock::new(spec, 40, &bytes).unwrap(),
            lateness,
            backlog_frames: 320,
            read_at: AT,
        };
        let line = one(|l| l.captured(&block(Lateness::LateRunStarts)));
        assert_eq!(line["event"], "capture_late");
        assert_eq!(line["at_frame"], 40);
        assert_eq!(line["backlog_frames"], 320);
        assert_eq!(line["mono_us"], 1_000);
        assert_eq!(line["wall_us"], 2_000);

        let none = written(|l| {
            l.captured(&block(Lateness::OnTime));
            l.captured(&block(Lateness::LateRunContinues));
            l.captured(&Captured::Idle);
        });
        assert!(none.is_empty(), "{none:?}");
    }

    #[test]
    fn a_level_line_lists_the_channels_in_role_order() {
        let spec = spec();
        // Two frames: beam0 at full scale negative and silent, mic0 at 16384
        // and -16384, the reference silent.
        let mut bytes = Vec::new();
        for s in [i16::MIN, 16_384, 0, 0, -16_384, 0] {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        let block = InputBlock::new(spec, 0, &bytes).unwrap();
        let mut storage = [ChannelLevel::default(); 3];
        let mut meter = LevelMeter::new(&mut storage, &spec, 2).unwrap();
        assert!(meter.add(&block).unwrap());

        let line = one(|l| l.level(2, 7, 1, spec.roles(), meter.levels(), AT));
        assert_eq!(line["event"], "capture_level");
        assert_eq!(line["frames"], 2);
        assert_eq!(line["backlog_frames"], 7);
        assert_eq!(line["gaps"], 1);
        assert_eq!(line["mono_us"], 1_000);
        assert_eq!(line["wall_us"], 2_000);
        let channels = line["channels"].as_array().unwrap();
        let roles: Vec<_> = channels.iter().map(|c| c["role"].clone()).collect();
        assert_eq!(roles, ["beam0", "mic0", "reference"]);
        assert_eq!(channels[0]["min"], -32_768);
        assert_eq!(channels[0]["max"], 0);
        assert_eq!(channels[0]["peak_dbfs"], 0.0);
        assert_eq!(channels[1]["min"], -16_384);
        assert_eq!(channels[1]["max"], 16_384);
        let rms = channels[1]["rms_dbfs"].as_f64().unwrap();
        assert!((rms - 20.0 * 0.5f64.log10()).abs() < 1e-4, "{rms}");
        assert!(channels[2]["peak_dbfs"].is_null());
        assert!(channels[2]["rms_dbfs"].is_null());
    }

    #[test]
    #[should_panic(expected = "one level per role")]
    fn a_level_line_needs_one_level_per_role() {
        let levels = [ChannelLevel::default(); 2];
        written(|l| l.level(0, 0, 0, &ROLES, &levels, AT));
    }

    #[test]
    fn stopped_states_the_frames_and_the_gaps() {
        let line = one(|l| l.stopped(1_000, 2, AT));
        assert_eq!(line["event"], "capture_stopped");
        assert_eq!(line["frames"], 1_000);
        assert_eq!(line["gaps"], 2);
        assert_eq!(line["mono_us"], 1_000);
        assert_eq!(line["wall_us"], 2_000);
    }

    #[test]
    fn a_callers_lines_go_out_between_the_captures_in_the_order_written() {
        let all = written(|l| {
            l.lines()
                .emit("routing_written", &serde_json::json!({"n": 1}));
            l.stopped(1_000, 0, AT);
            l.lines()
                .emit("routing_restored", &serde_json::json!({"n": 2}));
        });
        let names: Vec<&str> = all.iter().map(|e| e["event"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            ["routing_written", "capture_stopped", "routing_restored"]
        );
        assert!(all.iter().all(|e| e["ts_ms"].is_u64()));
        assert_eq!(all[0]["n"], 1);
        assert_eq!(all[2]["n"], 2);
    }

    const RECORDED: Recorded<'static> = Recorded {
        record_id: "0123456789abcdef0123456789abcdef",
        dir: "/scratch/rec",
        file: "0000000003-0123456789abcdef0123456789abcdef-0000000000.flog",
        budget_bytes: 41_943_040,
        file_bytes: 8_388_608,
        found_files: 2,
        found_bytes: 9_000_000,
        device_state: None,
    };

    fn rolled() -> SeriesEvent {
        SeriesEvent::Rolled {
            closed: "0000000003-0123456789abcdef0123456789abcdef-0000000000.flog".to_owned(),
            closed_bytes: 8_100_000,
            opened: "0000000003-0123456789abcdef0123456789abcdef-0000000001.flog".to_owned(),
            at_frame: 640_000,
            at: AT,
        }
    }

    fn pruned() -> SeriesEvent {
        SeriesEvent::Pruned {
            file: "0000000002-fedcba9876543210fedcba9876543210-0000000004.flog".to_owned(),
            bytes: 8_000_000,
            at: AT,
        }
    }

    fn opened() -> Opened {
        Opened {
            card: Some(flex()),
            device: "hw:2,0".to_owned(),
            granted: StreamGranted {
                rate_hz: 16_000,
                channels: 3,
                format: SampleFormat::S16Le,
                period_frames: 320,
                buffer_frames: 5_120,
            },
        }
    }

    /// The lines `write` wrote, as text.
    fn raw(write: impl FnOnce(&mut CaptureLines<Vec<u8>>)) -> Vec<String> {
        let mut lines = CaptureLines::new(Lines::new("test", Vec::new()));
        write(&mut lines);
        String::from_utf8(lines.into_inner())
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// One of every line, after a start given `recording`.
    fn every_line(recording: Option<Recorded<'static>>) -> Vec<String> {
        let spec = spec();
        let bytes = [0u8; 6 * 4];
        raw(|l| {
            l.started(&opened(), &spec, AT, recording);
            l.captured(&Captured::Gap {
                gap: Gap {
                    at_frame: 0,
                    frames: None,
                    cause: LossCause::Overrun,
                },
                detail: String::new(),
                at: AT,
            });
            l.captured(&Captured::Block {
                block: InputBlock::new(spec, 0, &bytes).unwrap(),
                lateness: Lateness::LateRunStarts,
                backlog_frames: 320,
                read_at: AT,
            });
            l.backlog_gap(&backlog(4, 8));
            l.series(&pruned());
            l.series(&rolled());
            l.level(4, 0, 2, &ROLES, &[ChannelLevel::default(); 3], AT);
            l.stopped(4, 2, AT);
            l.failed(&stream_died(), Some(4), AT);
            l.failed_as(FailReason::WriteFailed, "w", Some(4), AT);
        })
    }

    fn backlog(at_frame: u64, frames: u64) -> BacklogGap {
        BacklogGap {
            at_frame,
            frames,
            at: AT,
            detail: "dropped before the log",
        }
    }

    #[test]
    fn a_recorded_capture_names_its_log_first_on_every_line() {
        let all = every_line(Some(RECORDED));
        let events = [
            "capture_started",
            "capture_gap",
            "capture_late",
            "capture_gap",
            "capture_pruned",
            "capture_rolled",
            "capture_level",
            "capture_stopped",
            "capture_failed",
            "capture_failed",
        ];
        assert_eq!(all.len(), events.len(), "{all:?}");
        for (line, event) in all.iter().zip(events) {
            let first = format!(
                "\"event\":\"{event}\",\"record_id\":\"0123456789abcdef0123456789abcdef\","
            );
            assert!(line.contains(&first), "{line}");
        }
        let started: Value = serde_json::from_str(&all[0]).unwrap();
        assert!(
            all[0].contains(
                "\"record_id\":\"0123456789abcdef0123456789abcdef\",\
                 \"dir\":\"/scratch/rec\",\
                 \"file\":\"0000000003-0123456789abcdef0123456789abcdef-0000000000.flog\",\
                 \"budget_bytes\":41943040,\"file_bytes\":8388608,\
                 \"found_files\":2,\"found_bytes\":9000000,\"card\":"
            ),
            "{}",
            all[0]
        );
        assert_eq!(started["dir"], "/scratch/rec");
        assert!(started.get("path").is_none(), "{started}");
    }

    #[test]
    fn started_states_the_series_device_state_when_it_has_one() {
        let state = DeviceState::NotAttempted {
            why: NotAttemptedWhy::NotUsb,
            detail: "card 0's device is not on USB".to_owned(),
        };
        let with = Recorded {
            device_state: Some(&state),
            ..RECORDED
        };
        let line = one(|l| l.started(&opened(), &spec(), AT, Some(with)));
        assert_eq!(line["event"], "capture_started");
        assert_eq!(line["device_state"], serde_json::to_value(&state).unwrap());
        assert_eq!(line["device_state"]["why"], "not_usb");

        let line = one(|l| l.started(&opened(), &spec(), AT, Some(RECORDED)));
        assert!(line.get("device_state").is_none(), "{line}");
    }

    #[test]
    fn a_capture_not_recorded_has_no_record_id_or_series_on_any_line() {
        let all = every_line(None);
        assert_eq!(all.len(), 10, "{all:?}");
        for line in &all {
            let v: Value = serde_json::from_str(line).unwrap();
            for key in [
                "record_id",
                "dir",
                "budget_bytes",
                "file_bytes",
                "found_files",
                "found_bytes",
            ] {
                assert!(v.get(key).is_none(), "{key}: {line}");
            }
        }
    }

    #[test]
    fn a_roll_names_the_file_closed_its_length_the_file_opened_and_its_first_index() {
        let line = one(|l| l.series(&rolled()));
        assert_eq!(line["event"], "capture_rolled");
        assert_eq!(
            line["closed"],
            "0000000003-0123456789abcdef0123456789abcdef-0000000000.flog"
        );
        assert_eq!(line["closed_bytes"], 8_100_000);
        assert_eq!(
            line["opened"],
            "0000000003-0123456789abcdef0123456789abcdef-0000000001.flog"
        );
        assert_eq!(line["at_frame"], 640_000);
        assert_eq!(line["mono_us"], 1_000);
        assert_eq!(line["wall_us"], 2_000);
    }

    #[test]
    fn a_deletion_names_the_file_and_its_length_with_a_record_id_only_after_the_start() {
        let all = written(|l| {
            l.series(&pruned());
            l.started(&opened(), &spec(), AT, Some(RECORDED));
            l.series(&pruned());
        });
        let (before, after) = (&all[0], &all[2]);
        for line in [before, after] {
            assert_eq!(line["event"], "capture_pruned");
            assert_eq!(
                line["file"],
                "0000000002-fedcba9876543210fedcba9876543210-0000000004.flog"
            );
            assert_eq!(line["bytes"], 8_000_000);
            assert_eq!(line["mono_us"], 1_000);
            assert_eq!(line["wall_us"], 2_000);
        }
        assert!(before.get("record_id").is_none(), "{before}");
        assert_eq!(after["record_id"], "0123456789abcdef0123456789abcdef");
    }

    #[test]
    fn a_failure_before_the_start_has_no_record_id() {
        let line = one(|l| l.failed_as(FailReason::Destination, "refused", None, AT));
        assert!(line.get("record_id").is_none(), "{line}");
        assert!(line.get("cards").is_none(), "{line}");
        assert!(line["at_frame"].is_null());
        assert_eq!(line["reason"], "destination");
        assert_eq!(line["detail"], "refused");
        assert_eq!(line["mono_us"], 1_000);
        assert_eq!(line["wall_us"], 2_000);
    }

    #[test]
    fn a_backlog_gap_is_a_measured_capture_gap_of_cause_writer_backlog() {
        let line = one(|l| l.backlog_gap(&backlog(2_020, 20)));
        assert_eq!(line["event"], "capture_gap");
        assert_eq!(line["cause"], "writer_backlog");
        assert_eq!(line["at_frame"], 2_020);
        assert_eq!(line["frames"], 20);
        assert_eq!(line["detail"], "dropped before the log");
        assert_eq!(line["mono_us"], 1_000);
        assert_eq!(line["wall_us"], 2_000);
    }

    /// The `at_frame` of every `capture_late` line `turns` write, a turn being
    /// a block of the lateness given, a block dropped, a gap or an idle turn.
    fn late_runs(turns: &[Turn]) -> Vec<u64> {
        let spec = spec();
        let bytes = [0u8; 6 * 4];
        let all = written(|l| {
            for (i, turn) in turns.iter().enumerate() {
                let at_frame = 100 * i as u64;
                match turn {
                    Turn::Block(lateness) => l.captured(&Captured::Block {
                        block: InputBlock::new(spec, at_frame, &bytes).unwrap(),
                        lateness: *lateness,
                        backlog_frames: 320,
                        read_at: AT,
                    }),
                    Turn::Dropped => l.dropped(),
                    Turn::Gap => l.captured(&Captured::Gap {
                        gap: Gap {
                            at_frame,
                            frames: None,
                            cause: LossCause::Overrun,
                        },
                        detail: String::new(),
                        at: AT,
                    }),
                    Turn::Idle => l.captured(&Captured::Idle),
                }
            }
        });
        all.iter()
            .filter(|v| v["event"] == "capture_late")
            .map(|v| v["at_frame"].as_u64().unwrap())
            .collect()
    }

    #[derive(Clone, Copy)]
    enum Turn {
        Block(Lateness),
        Dropped,
        Gap,
        Idle,
    }

    use Lateness::{LateRunContinues, LateRunStarts, OnTime};

    #[test]
    fn a_late_block_after_a_dropped_one_starts_a_run_and_the_next_does_not() {
        let turns = [
            Turn::Block(LateRunStarts),
            Turn::Dropped,
            Turn::Block(LateRunContinues),
            Turn::Block(LateRunContinues),
        ];
        assert_eq!(late_runs(&turns), [0, 200]);
    }

    #[test]
    fn an_idle_turn_after_a_drop_keeps_the_next_late_block_a_start() {
        let turns = [
            Turn::Dropped,
            Turn::Idle,
            Turn::Block(LateRunContinues),
            Turn::Block(LateRunContinues),
        ];
        assert_eq!(late_runs(&turns), [200]);
    }

    #[test]
    fn a_gap_or_an_on_time_block_after_a_drop_clears_it() {
        let after_gap = [Turn::Dropped, Turn::Gap, Turn::Block(LateRunContinues)];
        assert_eq!(late_runs(&after_gap), [] as [u64; 0]);
        let after_on_time = [
            Turn::Dropped,
            Turn::Block(OnTime),
            Turn::Block(LateRunContinues),
        ];
        assert_eq!(late_runs(&after_on_time), [] as [u64; 0]);
    }

    #[test]
    fn with_no_drop_a_continuing_late_run_writes_nothing() {
        let turns = [
            Turn::Block(LateRunStarts),
            Turn::Block(LateRunContinues),
            Turn::Idle,
            Turn::Block(LateRunContinues),
        ];
        assert_eq!(late_runs(&turns), [0]);
    }

    #[test]
    fn each_recording_failure_has_its_reason() {
        let cases = [
            (
                FailReason::from(RecordFailure::DestinationFull),
                FailReason::DestinationFull,
                "destination_full",
            ),
            (
                FailReason::from(RecordFailure::WriteFailed),
                FailReason::WriteFailed,
                "write_failed",
            ),
            (
                FailReason::from(RecordFailure::WriteStalled),
                FailReason::WriteStalled,
                "write_stalled",
            ),
            (
                FailReason::from(RecordFailure::RollFailed),
                FailReason::RollFailed,
                "roll_failed",
            ),
            (
                FailReason::from(RecordFailure::PruneFailed),
                FailReason::PruneFailed,
                "prune_failed",
            ),
            (
                FailReason::from(&SeriesError::List("l".to_owned())),
                FailReason::Destination,
                "destination",
            ),
            (
                FailReason::from(&SeriesError::Create("c".to_owned())),
                FailReason::Destination,
                "destination",
            ),
            (
                FailReason::from(&SeriesError::Runs("r".to_owned())),
                FailReason::Destination,
                "destination",
            ),
            (
                FailReason::from(&SeriesError::Prune("p".to_owned())),
                FailReason::PruneFailed,
                "prune_failed",
            ),
            (
                FailReason::from(&SeriesError::Recording("r".to_owned())),
                FailReason::Params,
                "params",
            ),
            (
                FailReason::from(&DestinationError::Refused("c".to_owned())),
                FailReason::Destination,
                "destination",
            ),
            (
                FailReason::from(&StartError::Params("p".to_owned())),
                FailReason::Params,
                "params",
            ),
            (
                FailReason::from(&StartError::Destination("d".to_owned())),
                FailReason::Destination,
                "destination",
            ),
        ];
        for (from, reason, name) in cases {
            assert_eq!(from, reason);
            assert_eq!(reason.name(), name);
        }
    }

    #[test]
    fn each_reason_s_name_is_what_its_line_states() {
        for (reason, name) in [
            (FailReason::NoCard, "no_card"),
            (FailReason::AmbiguousCard, "ambiguous_card"),
            (FailReason::Open, "open"),
            (FailReason::Params, "params"),
            (FailReason::Destination, "destination"),
            (FailReason::StreamDied, "stream_died"),
            (FailReason::DestinationFull, "destination_full"),
            (FailReason::WriteFailed, "write_failed"),
            (FailReason::WriteStalled, "write_stalled"),
            (FailReason::RollFailed, "roll_failed"),
            (FailReason::PruneFailed, "prune_failed"),
        ] {
            assert_eq!(reason.name(), name);
            let line = one(|l| l.failed_as(reason, "d", None, AT));
            assert_eq!(line["reason"], name, "{reason:?}");
        }
    }

    #[test]
    fn no_failure_is_remembered_before_a_capture_failed() {
        let mut lines = CaptureLines::new(Lines::new("test", Vec::new()));
        assert_eq!(lines.failure(), None);
        lines.stopped(10, 0, AT);
        assert_eq!(lines.failure(), None);
    }

    #[test]
    fn a_capture_failed_is_remembered_with_its_reason_and_detail() {
        let mut lines = CaptureLines::new(Lines::new("test", Vec::new()));
        lines.failed(&stream_died(), Some(7), AT);
        assert_eq!(
            lines.failure(),
            Some(&Failed {
                reason: FailReason::StreamDied,
                detail: stream_died().to_string(),
            })
        );

        let mut lines = CaptureLines::new(Lines::new("test", Vec::new()));
        lines.failed_as(FailReason::DestinationFull, "under the floor", Some(9), AT);
        assert_eq!(
            lines.failure(),
            Some(&Failed {
                reason: FailReason::DestinationFull,
                detail: "under the floor".to_owned(),
            })
        );
    }
}
