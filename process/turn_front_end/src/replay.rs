//! A recording read back with its turn record through a fresh turn pipeline.

use std::io::{self, Read as ReadBytes, Write};

use aec_beams_front_end::replay::{Recorded, ReplayEnd, Replayed, replay_with};
use block_relay::{Consumer, Handed};
use brenn_stage::{EpochId, StreamKey};
use event_lines::Lines;
use frame_log::{FrameLogError, FrameLogReader, LogMeta, SeriesWalk};
use serde::Serialize;
use turn_lines::{Checkpoint, Detail, Input, Placed, Read, Started};
use turn_pipeline::{Pipeline, Said};

use crate::Record;
use crate::record::borrowed;

/// Replay the recording `walk` reads, with the turn record `record` holds,
/// through the turn pipeline `start` builds: the pipeline's messages, as a
/// record of its own, on the lines `start` gives, and the replay's own lines
/// (`replay_started`, `turn_replay_started`, `replay_limit`, `replay_ended`)
/// on `out`.
///
/// `record` is the turn record's lines in order, from its first present.
/// `start` is given the recorded stream and the record's header, and gives
/// the pipeline, built over the stream with the header's `turn_tag` as its
/// ledger's tag, the lines the replay's record goes to and that record's
/// detail. The replay's record states the header it read with that detail.
///
/// **Where it starts.** With `from` at `None` the replay starts at the
/// run's start: `record` opens with its header, and `start` gives a pipeline
/// as built. With `from` at a checkpoint, the replay starts at the
/// checkpoint's place: the header is the one the checkpoint restates;
/// `record`'s lines up to the `turn_checkpoint` line equal to the checkpoint
/// are read and passed over, whatever they hold; `start` gives a pipeline
/// restored from the checkpoint's state; the recording is handed from the
/// checkpoint's `at_frame`, as
/// [`aec_beams_front_end::replay::replay_with`] hands it from a frame; and
/// the count of discontinuities said and of those read both start at the
/// checkpoint's `discontinuities`. `turn_replay_started` then states
/// `from_frame` and the checkpoint's `seq` and `file`. A `turn_checkpoint`
/// line met after the start is no input and no discontinuity, and is passed
/// over; the replay takes no checkpoint and writes no such line.
///
/// **What it states.** Where the statement `start` builds from is the run's
/// and the build's state layouts are the run's, the replay's record after
/// its header is the run's record after the checkpoint's line, line for
/// line, each without its `ts_ms` and without the run's later
/// `turn_checkpoint` lines. The index from which that holds is the
/// checkpoint's `at_frame`, which `turn_replay_started` states as
/// `from_frame`, and it stops holding where a replay from the run's start
/// does: at a `writer_backlog` loss, which `replay_limit` states.
///
/// TODO(turn-replay-ended-epoch-last-lines): a replay of the record of an
/// epoch that ended stops at the recording's end, and the record's last
/// lines, what the pipeline said when told the next epoch, are not
/// replayed.
///
/// TODO(turn-replay-later-epoch-first-lines): a replay of a later epoch's
/// record starts at that record's first checkpoint, and the lines before
/// it, what the pipeline said at the epoch's capture calls before that
/// checkpoint, are not replayed.
///
/// Ends [`ReplayEnd::NotStarted`], before anything is built or written,
/// where, with no checkpoint, the recording's first file is absent, `record`
/// holds no first line, cannot be read, or opens with no
/// `turn_record_started`, or the header states earlier epochs; where, with a
/// checkpoint, `record` ends or cannot be read before the checkpoint's line;
/// where the header names another recording, stream, clock, epoch or boot
/// than the recording's first header; and where the header's rate is not
/// the recording's, `start` not being called. Ends
/// [`ReplayEnd::Unbuildable`], with nothing written, where `start` answers
/// `Err`, where the pipeline refuses the recorded epoch, and where the
/// pipeline `start` gave is found not to stand where the replay starts:
/// telling it the recorded epoch says anything, or its capture then stands
/// at an index other than the checkpoint's `at_frame`, or at any index with
/// no checkpoint. A pipeline handed blocks in an epoch and then told
/// another, before `start` gave it, is not found. Otherwise as
/// [`aec_beams_front_end::replay::replay_with`] ends, every refusal of the
/// pipeline's and every record line that cannot be read ending it
/// [`aec_beams_front_end::replay::EndKind::Refused`], stated as the turn
/// replay's.
///
/// **Places.** An outside input's place is the pair of its stamp's index and
/// the number of `front_end_discontinuity` lines before its line in the
/// record; the replay's is the index the stream starts from at the capture
/// call about to be handed, or stands at after the last, and the number of
/// discontinuities its own pipeline has said. Before each capture call every
/// input whose place is at or before the replay's is handed, in the record's
/// order, with its recorded reading: one with no index, one whose index is
/// below the call's first, one at that index whose count is at or below the
/// replay's. At the recording's end the inputs left are handed by the same
/// tests against the index the stream stands at; an input left after that
/// was taken past the recording's end, is not handed, nor is any after it,
/// and the replay ends refused, naming its line and place and the replay's.
///
/// **The tag.** Building the pipeline under the header's `turn_tag` is the
/// caller's, and the replay does not check it. A pipeline built under
/// another tag is not refused on that account: its turns' tokens are its own
/// tag's, so a recorded input naming the run's token names no turn of the
/// replay's and answers none. The replay ends as the recording ends, whole
/// where nothing else stops it, and its record differs from the run's from
/// the first minted token on. A recorded outcome of an utterance's publish
/// is said by the link for the run's token, as `brenn_utterance_sent` or
/// `brenn_utterance_publish_failed`, and settles and fails no turn of the
/// replay's. A recorded reply that names the run's token is dropped, on a
/// `turn_reply_dropped` line, which names both the run's token and the
/// replay's where a turn of the replay's is waiting on the brain on that
/// route; where it is written, that line is the one in the replay's record
/// that names both tokens. A recorded reply that names no turn is taken by
/// such a waiting turn, as it was in the run, and no line names both tokens;
/// that turn's plays are then settled by no recorded fate, each of which
/// names the run's token, so it does not end as the run's did. A turn's
/// play's fate settles no turn of the replay's. A failed publish's outcome
/// and a turn's play's fate each apply their reading as the clock's does, so
/// either may end the replay's own turn by its deadline. Likewise, under a
/// changed configuration, a recorded outcome of a publish the replay's
/// pipeline did not make is refused only where its purpose names a route, a
/// wake or contract channel, or a command word the pipeline's table does not
/// hold, and is otherwise taken. A recorded outcome of a command's publish is
/// said by the link as the run's was, nothing where accepted and
/// `brenn_command_publish_failed` where not, and asks for nothing again.
///
/// **Announcements.** An announcement is named by its number, which no tag
/// changes. A recorded play's start naming an announcement is taken whatever
/// the replay's pipeline holds, and applies no reading. A recorded play's
/// end naming an announcement is refused, and ends the replay refused at its
/// line, unless that announcement is the one the replay's pipeline has in
/// progress; where taken, it applies its recorded reading to the
/// announcements, where the wait of an announcement's request to listen
/// starts. A replay whose pipeline
/// takes, holds or says announcements otherwise than the run's did, as one
/// whose route has no announcements channel, or whose turns end or listen
/// at other moments, therefore ends at the first recorded end of a play
/// whose announcement its pipeline is not saying.
///
/// TODO(replay-stops-at-moved-announcement): how a replay takes a recorded
/// end of a play whose announcement its pipeline is not saying is not
/// designed; today it ends there.
///
/// **Clocks.** One replay is one recording and one turn record: one stream on
/// one clock in one epoch, as both headers state them. The pipeline is told
/// that one epoch. A checkpoint's `at_frame` is an index of that clock in
/// that epoch, and its `discontinuities` a count on no clock. An input
/// stamped in another stream or epoch ends the replay refused. A reading
/// handed to the pipeline is the one recorded and nothing else; nothing here
/// reads a clock.
pub fn replay<R: ReadBytes, O, W: Write, F: Write + Send + 'static>(
    walk: SeriesWalk<R, O>,
    mut record: impl Iterator<Item = io::Result<String>> + Send + 'static,
    from: Option<&Checkpoint>,
    out: &mut Lines<W>,
    start: impl FnOnce(&Recorded<'_>, &Started) -> Result<(Pipeline, Lines<F>, Detail), String>,
) -> ReplayEnd
where
    O: FnMut(usize) -> Result<FrameLogReader<R>, FrameLogError>,
{
    let (header, line) = match from {
        None => match run_start(&walk, &mut record) {
            Ok(header) => (header, 1),
            Err(text) => return ReplayEnd::NotStarted(text),
        },
        Some(checkpoint) => match read_to(&mut record, checkpoint) {
            Ok(line) => (checkpoint.started.clone(), line),
            Err(text) => return ReplayEnd::NotStarted(text),
        },
    };
    if let Some(text) = mismatch(walk.meta(), &header) {
        return ReplayEnd::NotStarted(text);
    }
    if from.is_none() && header.earlier_epochs != 0 {
        return ReplayEnd::NotStarted(format!(
            "the turn record is of a pipeline told {} epoch(s) before its own: a fresh pipeline \
             is not the one that wrote it, and a replay of it starts at a checkpoint",
            header.earlier_epochs
        ));
    }
    let discontinuities = from.map_or(0, |c| c.discontinuities);
    // The recorded rate is the hello's, first in hand inside `replay_with`'s
    // closure; a record that disagrees with it is refused there, unbuilt, and
    // answered as not started.
    let mut rate_differs = None;
    let end = replay_with(walk, out, from.map(|c| c.at_frame), |recorded| {
        let hz = recorded.clock.nominal_hz.get();
        if hz != header.nominal_rate_hz {
            let text = format!(
                "the turn record states a rate of {} Hz and the recording {hz} Hz",
                header.nominal_rate_hz
            );
            rate_differs = Some(text.clone());
            return Err(text);
        }
        let (mut pipeline, lines, detail) = start(recorded, &header)?;
        // The epoch is told before the record starts, so that a pipeline
        // that refuses it or says anything at it leaves nothing written. A
        // restored pipeline has been told it, and telling it again says
        // nothing.
        let used = match from {
            None => "the turn pipeline start gave is not fresh",
            Some(_) => "the turn pipeline start gave does not stand at the checkpoint",
        };
        let mut spoke = false;
        pipeline
            .epoch_began(recorded.epoch, &mut |_: Said<'_>| spoke = true)
            .map_err(|e| format!("the turn pipeline refused the recorded epoch: {e}"))?;
        if spoke {
            return Err(format!(
                "{used}: told the recorded epoch, it ended one it was told before"
            ));
        }
        let expected = pipeline.front().expected();
        if expected != from.map(|c| c.at_frame) {
            return Err(format!(
                "{used}: its capture stands at {}",
                frame_text(expected)
            ));
        }
        let record_out = Record::start(
            lines,
            &Started {
                detail,
                ..header.clone()
            },
        )
        .expect("a header read back passes the check its writer makes, which reads no detail");
        Ok(Replaying {
            pipeline,
            record: record_out,
            said: discontinuities,
            stream: header.stream_key,
            epoch: header.epoch_id,
            started: ReplayStarted {
                record_id: header.record_id,
                turn_tag: header.turn_tag,
                now_origin_mono_us: header.now_origin_mono_us,
                detail,
                from_frame: from.map(|c| c.at_frame),
                checkpoint: from.map(|c| CheckpointNamed {
                    seq: c.seq,
                    file: c.file.clone(),
                }),
            },
            reader: RecordReader {
                lines: record,
                line,
                discontinuities,
                next: None,
            },
        })
    });
    match rate_differs {
        Some(text) => ReplayEnd::NotStarted(text),
        None => end,
    }
}

/// The header of a replay from the run's start: `record`'s first line, the
/// recording's first file being present. `Err` is the refusal's text.
fn run_start<R, O>(
    walk: &SeriesWalk<R, O>,
    record: &mut impl Iterator<Item = io::Result<String>>,
) -> Result<Started, String>
where
    R: ReadBytes,
    O: FnMut(usize) -> Result<FrameLogReader<R>, FrameLogError>,
{
    if let Some(missing) = walk.missing_prefix() {
        return Err(format!(
            "the recording's first file is absent (its first file present rolled from {}): a \
             replay of such a run starts at a checkpoint",
            missing.rolled_from
        ));
    }
    match record.next() {
        None => Err("the turn record has no line".into()),
        Some(Err(e)) => Err(format!("line 1 of the turn record: {e}")),
        Some(Ok(line)) => match turn_lines::read(&line) {
            Ok(Read::Started(header)) => Ok(header),
            Ok(_) => Err(format!(
                "line 1 of the turn record is not a {}",
                turn_lines::STARTED_EVENT
            )),
            Err(e) => Err(format!("line 1 of the turn record: {e}")),
        },
    }
}

/// Read `record` up to and including the `turn_checkpoint` line equal to
/// `checkpoint`, passing over every line before it; the number of lines
/// read. `Err` names a line that cannot be read, or that the record ends
/// without the checkpoint's line.
fn read_to(
    record: &mut impl Iterator<Item = io::Result<String>>,
    checkpoint: &Checkpoint,
) -> Result<usize, String> {
    let mut line = 0;
    for item in record {
        line += 1;
        let text = item.map_err(|e| format!("line {line} of the turn record: {e}"))?;
        if let Ok(Read::Checkpoint(read)) = turn_lines::read(&text)
            && read == *checkpoint
        {
            return Ok(line);
        }
    }
    Err(format!(
        "the turn record holds no {} line of checkpoint {} ({}) at frame {}",
        turn_lines::CHECKPOINT_EVENT,
        checkpoint.seq,
        checkpoint.file,
        checkpoint.at_frame
    ))
}

/// Where the header `h` and the recording's first header `meta` part, in
/// words.
fn mismatch(meta: &LogMeta, h: &Started) -> Option<String> {
    let no_address = || Some("the recording states no stream key, clock or epoch".to_owned());
    let Some(capture) = &meta.capture else {
        return no_address();
    };
    let Some(timebase) = &capture.timebase else {
        return no_address();
    };
    let differs = |what: &str, record: String, recording: String| {
        Some(format!(
            "the turn record names {what} {record} and the recording {recording}"
        ))
    };
    if h.record_id != capture.record_id {
        return differs(
            "the recording",
            h.record_id.clone(),
            capture.record_id.clone(),
        );
    }
    if h.stream_key.0 != timebase.stream_key {
        return differs(
            "stream key",
            h.stream_key.0.to_string(),
            timebase.stream_key.to_string(),
        );
    }
    if h.clock_id.0 != timebase.clock_id {
        return differs(
            "clock",
            h.clock_id.0.to_string(),
            timebase.clock_id.to_string(),
        );
    }
    if Some(h.epoch_id.0) != timebase.epoch.id_bits()
        || h.epoch_first_seen_wall_us != timebase.epoch.first_seen_wall_us
    {
        return differs(
            "epoch",
            format!(
                "{} first seen at {}",
                event_lines::epoch_text(h.epoch_id),
                h.epoch_first_seen_wall_us
            ),
            format!(
                "{} first seen at {}",
                timebase.epoch.id, timebase.epoch.first_seen_wall_us
            ),
        );
    }
    if h.host_boot_id != timebase.host_boot_id {
        return differs(
            "boot",
            h.host_boot_id.clone(),
            timebase.host_boot_id.clone(),
        );
    }
    None
}

/// The pipeline's sink: each message to `record`, a front-end discontinuity
/// counted in `said` first.
fn sink<'r, F: Write>(record: &'r mut Record<F>, said: &'r mut u64) -> impl FnMut(Said<'_>) + 'r {
    move |s: Said<'_>| {
        if matches!(s, Said::Front(aec_beams_pipeline::Said::Discontinuity(_))) {
            *said += 1;
        }
        record.said(&s);
    }
}

/// `turn_replay_started`: the record replayed, the replay's detail, and
/// where a replay from a checkpoint starts: `from_frame`, an index of the
/// capture's clock in the record's epoch, and the checkpoint. Both are
/// absent for a replay from the run's start.
#[derive(Serialize)]
struct ReplayStarted {
    record_id: String,
    turn_tag: String,
    now_origin_mono_us: u64,
    detail: Detail,
    #[serde(skip_serializing_if = "Option::is_none")]
    from_frame: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    checkpoint: Option<CheckpointNamed>,
}

/// The checkpoint a replay starts from, as `turn_replay_started` names it.
/// On no clock.
#[derive(Serialize)]
struct CheckpointNamed {
    seq: u32,
    file: String,
}

/// An input read from the record and not yet handed.
struct Next {
    /// Its line's number in the record, from 1.
    line: usize,
    placed: Placed,
    input: Input,
    /// The `front_end_discontinuity` lines before its line.
    count: u64,
}

/// The turn record, read as far as its next input.
struct RecordReader<I> {
    lines: I,
    /// The number of the last line read.
    line: usize,
    /// The `front_end_discontinuity` lines read.
    discontinuities: u64,
    next: Option<Next>,
}

impl<I: Iterator<Item = io::Result<String>>> RecordReader<I> {
    /// The next input of the record, reading lines up to it; `None` at the
    /// record's end. `Err` names a line that cannot be read, or a second
    /// header.
    fn peek(&mut self) -> Result<Option<&Next>, String> {
        while self.next.is_none() {
            let Some(item) = self.lines.next() else {
                return Ok(None);
            };
            self.line += 1;
            let line = self.line;
            let at = |e: &dyn std::fmt::Display| format!("line {line} of the turn record: {e}");
            let text = item.map_err(|e| at(&e))?;
            match turn_lines::read(&text).map_err(|e| at(&e))? {
                Read::Input(placed, input) => {
                    self.next = Some(Next {
                        line,
                        placed,
                        input,
                        count: self.discontinuities,
                    });
                }
                Read::Message(event) => {
                    if event == front_end_lines::DISCONTINUITY_EVENT {
                        self.discontinuities += 1;
                    }
                }
                // A checkpoint is no input and no discontinuity.
                Read::Checkpoint(_) => {}
                Read::Started(_) => {
                    return Err(at(&format_args!("a second {}", turn_lines::STARTED_EVENT)));
                }
            }
        }
        Ok(self.next.as_ref())
    }
}

/// `next`'s place is at or before the replay's: the index `index` and
/// `said` discontinuities.
fn reached(next: &Next, index: Option<u64>, said: u64) -> bool {
    match (next.placed.at, index) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(at), Some(index)) => {
            let at = at.span.start();
            at < index || (at == index && next.count <= said)
        }
    }
}

/// The consumer a turn replay drives: the pipeline, the replay's record, the
/// discontinuities the pipeline has said, and the recorded inputs still to
/// hand.
struct Replaying<F: Write, I> {
    pipeline: Pipeline,
    record: Record<F>,
    said: u64,
    stream: StreamKey,
    epoch: EpochId,
    started: ReplayStarted,
    reader: RecordReader<I>,
}

impl<F, I> Replaying<F, I>
where
    F: Write,
    I: Iterator<Item = io::Result<String>>,
{
    /// Every input whose place is at or before the index `index` and the
    /// discontinuities said so far, in the record's order.
    fn hand_inputs(&mut self, index: Option<u64>) -> Result<(), String> {
        loop {
            match self.reader.peek()? {
                Some(next) if reached(next, index, self.said) => {}
                _ => return Ok(()),
            }
            let next = self.reader.next.take().expect("an input was just read");
            self.hand_input(next)?;
        }
    }

    /// One recorded input, with its recorded reading.
    fn hand_input(&mut self, next: Next) -> Result<(), String> {
        let Next {
            line,
            placed,
            input,
            ..
        } = next;
        if let Some(at) = placed.at
            && (at.stream != self.stream || at.epoch != self.epoch)
        {
            return Err(format!(
                "line {line} of the turn record: an input stamped in stream {} epoch {}, not the \
                 recording's",
                at.stream.0,
                event_lines::epoch_text(at.epoch)
            ));
        }
        let now = placed.now;
        let Replaying {
            pipeline,
            record,
            said,
            ..
        } = self;
        pipeline
            .take(borrowed(&input), now, &mut sink(record, said))
            .map_err(|e| format!("line {line} of the turn record: the turn pipeline refused: {e}"))
    }

    /// The inputs left at the recording's end: those at or before the place
    /// the replay ended at handed, and the first after it refused.
    fn hand_the_rest(&mut self) -> Result<(), String> {
        let index = self.pipeline.front().expected();
        self.hand_inputs(index)?;
        let said = self.said;
        match self.reader.peek()? {
            None => Ok(()),
            Some(next) => Err(format!(
                "line {} of the turn record, an input at {} after {} discontinuities, was taken \
                 past the recording's end: the replay ended at {} after {said}",
                next.line,
                frame_text(next.placed.at.map(|a| a.span.start())),
                next.count,
                frame_text(index),
            )),
        }
    }
}

/// An index, or that there is none, in words.
fn frame_text(index: Option<u64>) -> String {
    match index {
        Some(index) => format!("frame {index}"),
        None => "no frame".to_owned(),
    }
}

impl<F, I> Consumer for Replaying<F, I>
where
    F: Write + Send + 'static,
    I: Iterator<Item = io::Result<String>> + Send + 'static,
{
    type Error = String;

    fn handed(&mut self, handed: Handed<'_>) -> Result<(), String> {
        let first = match &handed {
            Handed::Block(block) => block.first_frame(),
            Handed::Gap(gap) => gap.at_frame,
            Handed::Dropped(span, _) => span.start(),
        };
        self.hand_inputs(Some(first))?;
        let Replaying {
            pipeline,
            record,
            said,
            ..
        } = self;
        let sink = &mut sink(record, said);
        match handed {
            Handed::Block(block) => pipeline.block(&block, sink),
            Handed::Gap(gap) => pipeline.gap(&gap, sink),
            Handed::Dropped(span, cause) => pipeline.dropped(span, cause, sink),
        }
        .map_err(|e| format!("the turn pipeline refused the capture call at frame {first}: {e}"))
    }

    fn spent(&mut self, _frames: u64, _spent_us: u64) {}

    fn finish(&mut self) -> Result<(), String> {
        self.hand_the_rest()
    }
}

impl<F, I> Replayed for Replaying<F, I>
where
    F: Write + Send + 'static,
    I: Iterator<Item = io::Result<String>> + Send + 'static,
{
    /// `turn_replay_started`.
    fn started<W: Write>(&self, out: &mut Lines<W>) {
        out.emit("turn_replay_started", &self.started);
    }

    fn lines_failed(&self) -> bool {
        self.record.failure().is_some()
    }

    fn refuser(&self) -> &'static str {
        "the turn replay"
    }
}
