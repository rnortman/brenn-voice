//! Checkpoints of a live turn pipeline: the room one takes, the checks of a
//! statement's checkpoint figures, and the thread that writes them.

use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;

use brenn_stage::FrameSource;
use state_series::{Name, StateSeries};
use turn_pipeline::Pipeline;

use crate::settings::Settings;

/// The kind of a turn pipeline's checkpoint files in their
/// [`StateSeries`]: `<run>-<record_id>-<seq>.turn.state`.
pub const CHECKPOINT_KIND: &str = "turn";

/// The bytes [`checkpoint_room`] allows for everything a saved pipeline
/// holds besides its retained frames: 16 MiB. An allowance and no bound:
/// that part of a saved pipeline holds text without a cap, a reply's speech
/// among it.
pub const CHECKPOINT_REST_BYTES: u64 = 16 << 20;

/// The bytes a checkpoint of `pipeline` is expected to take: four for each
/// frame of each channel of the front end's four rings at their capacity,
/// and [`CHECKPOINT_REST_BYTES`]. A length in frames enters it, of each
/// ring's own clock; the result is on no clock.
pub fn checkpoint_room(pipeline: &Pipeline) -> u64 {
    let rings = pipeline.front().rings();
    let frames: u64 = [
        rings.captured_mics,
        rings.captured_reference,
        rings.cancelled,
        rings.beams,
    ]
    .iter()
    .map(|ring| ring.capacity() * ring.channels() as u64)
    .sum();
    frames * size_of::<f32>() as u64 + CHECKPOINT_REST_BYTES
}

/// Refuses a `turn_record.checkpoint_budget_bytes` of `settings` below twice
/// [`checkpoint_room`] of `pipeline`, the pipeline `settings` built: a budget
/// that could not hold the newest whole checkpoint beside the one being
/// written. `Err` is a usage error's text naming the key and the least.
pub fn checkpoint_budget(settings: &Settings, pipeline: &Pipeline) -> Result<(), String> {
    let budget = settings.record.checkpoint_budget_bytes;
    let least = 2 * checkpoint_room(pipeline);
    if budget < least {
        return Err(format!(
            "turn_record.checkpoint_budget_bytes {budget} is below the least that holds two \
             checkpoints of this pipeline, {least}"
        ));
    }
    Ok(())
}

/// Refuses an interval of `every_frames` whose frames, at `frame_bytes`
/// bytes each, are more than `recording_budget_bytes`: a recording that
/// cannot hold the frames between two checkpoints. `frame_bytes` is the
/// recorded stream's samples alone, its channels times its format's bytes,
/// which a recording never takes fewer than. `Err` is a usage error's text
/// naming both keys and the most frames the budget takes.
///
/// **Clocks.** `every_frames` is frames of the capture's clock; the bytes
/// are counted at the stream's own channels and format, on no clock.
///
/// # Panics
///
/// On a `frame_bytes` of zero.
pub fn checkpoint_interval(
    every_frames: u64,
    frame_bytes: u64,
    recording_budget_bytes: u64,
) -> Result<(), String> {
    let most = recording_budget_bytes / frame_bytes;
    if every_frames > most {
        return Err(format!(
            "turn_record.checkpoint_every_frames {every_frames} is more frames than \
             recording.budget_bytes {recording_budget_bytes} holds at {frame_bytes} bytes a \
             frame, {most} at most"
        ));
    }
    Ok(())
}

/// What became of a checkpoint, for the process's own lines.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckpointEvent {
    /// The file `file` was written whole, `bytes` long.
    Written { file: String, bytes: u64 },
    /// The file `file`, which held `bytes`, was deleted to keep the budget.
    Pruned { file: String, bytes: u64 },
    /// The checkpoint that was to be `file` was not written, and why.
    Failed { file: String, detail: String },
}

/// A series' `pruned` callback that sends each deletion to `events` as
/// [`CheckpointEvent::Pruned`], for [`StateSeries::open`]. A deletion whose
/// receiver is gone is dropped.
pub fn checkpoint_pruned(events: Sender<CheckpointEvent>) -> impl FnMut(&Name, u64) + Send {
    move |name, bytes| {
        let _ = events.send(CheckpointEvent::Pruned {
            file: name.to_string(),
            bytes,
        });
    }
}

/// The checkpoints' writer: a thread named `checkpoint-writer` that writes
/// each checkpoint it is handed through a [`StateSeries`], and the one
/// buffer that goes round between it and the pipeline's thread.
///
/// The `Checkpointer` holds the buffer while the writer is idle and has none
/// while a write is under way, so the pipeline's thread never waits for the
/// disk. The writer sends [`CheckpointEvent::Written`] or
/// [`CheckpointEvent::Failed`] for each write, after handing the buffer
/// back; a deletion is the series' `pruned` callback's to report.
///
/// Nothing waits for the writer when the `Checkpointer` is dropped: a write
/// under way then finishes or is cut short with the process, and its event
/// may go unread.
///
/// **Clocks.** None: it writes bytes and reads no clock.
pub struct Checkpointer {
    buffer: Option<Vec<u8>>,
    to_writer: Sender<(Name, Vec<u8>)>,
    back: Receiver<Vec<u8>>,
    events: Sender<CheckpointEvent>,
    budget_bytes: u64,
}

impl Checkpointer {
    /// Starts the writer over `series`, sending what became of each write
    /// to `events`. The buffer is made here, `room` bytes of capacity with
    /// every byte of it written once, so that the first save into it neither
    /// grows it nor takes its pages' first faults on the pipeline's thread.
    pub fn start(
        series: StateSeries,
        events: Sender<CheckpointEvent>,
        room: usize,
    ) -> Checkpointer {
        // A byte other than zero, so that every page is written and none is
        // left to the kernel's shared zero page.
        let mut buffer = Vec::with_capacity(room);
        buffer.resize(room, 0xa5);
        buffer.clear();
        let budget_bytes = series.budget_bytes();
        let (to_writer, jobs) = mpsc::channel();
        let (returned, back) = mpsc::channel();
        let told = events.clone();
        thread::Builder::new()
            .name("checkpoint-writer".to_owned())
            .spawn(move || writing(series, jobs, returned, told))
            .expect("the checkpoint writer's thread starts");
        Checkpointer {
            buffer: Some(buffer),
            to_writer,
            back,
            events,
            budget_bytes,
        }
    }

    /// The series' budget, in bytes.
    pub fn budget_bytes(&self) -> u64 {
        self.budget_bytes
    }

    /// The buffer's capacity, where it is in hand: the writer's return of it
    /// is collected first.
    pub fn capacity(&mut self) -> Option<usize> {
        self.collect();
        self.buffer.as_ref().map(Vec::capacity)
    }

    /// The buffer, emptied, where it is in hand.
    pub(crate) fn take(&mut self) -> Option<Vec<u8>> {
        self.collect();
        let mut buffer = self.buffer.take()?;
        buffer.clear();
        Some(buffer)
    }

    /// `buffer` kept, unwritten.
    pub(crate) fn keep(&mut self, buffer: Vec<u8>) {
        self.buffer = Some(buffer);
    }

    /// `buffer` handed to the writer to be written as `name`. Where the
    /// writer's thread has ended, the buffer is kept and the checkpoint
    /// failed.
    pub(crate) fn write(&mut self, name: Name, buffer: Vec<u8>) {
        if let Err(mpsc::SendError((name, buffer))) = self.to_writer.send((name, buffer)) {
            self.buffer = Some(buffer);
            self.failed(
                &name.to_string(),
                "the checkpoint writer's thread has ended",
            );
        }
    }

    /// [`CheckpointEvent::Failed`] for `file`, sent to the events.
    pub(crate) fn failed(&self, file: &str, detail: &str) {
        let _ = self.events.send(CheckpointEvent::Failed {
            file: file.to_owned(),
            detail: detail.to_owned(),
        });
    }

    /// The buffer, where the writer has handed it back.
    fn collect(&mut self) {
        if self.buffer.is_none() {
            match self.back.try_recv() {
                Ok(buffer) => self.buffer = Some(buffer),
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => {}
            }
        }
    }
}

/// The writer's loop: each checkpoint written, its buffer handed back, then
/// its event sent. Ends once the [`Checkpointer`] is dropped.
fn writing(
    mut series: StateSeries,
    jobs: Receiver<(Name, Vec<u8>)>,
    returned: Sender<Vec<u8>>,
    events: Sender<CheckpointEvent>,
) {
    for (name, buffer) in jobs {
        let file = name.to_string();
        let event = match series.write(&name, &buffer) {
            Ok(()) => CheckpointEvent::Written {
                file,
                bytes: buffer.len() as u64,
            },
            Err(e) => CheckpointEvent::Failed {
                file,
                detail: e.to_string(),
            },
        };
        if returned.send(buffer).is_err() {
            return;
        }
        let _ = events.send(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(dir: &std::path::Path, budget: u64, events: &Sender<CheckpointEvent>) -> StateSeries {
        StateSeries::open(
            dir,
            CHECKPOINT_KIND,
            1,
            budget,
            checkpoint_pruned(events.clone()),
        )
        .unwrap()
    }

    #[test]
    fn an_interval_the_recording_holds_is_taken_and_one_frame_more_refused() {
        assert_eq!(checkpoint_interval(1_000, 12, 12_000), Ok(()));
        assert_eq!(checkpoint_interval(999, 12, 12_011), Ok(()));
        assert_eq!(
            checkpoint_interval(1_001, 12, 12_000).unwrap_err(),
            "turn_record.checkpoint_every_frames 1001 is more frames than \
             recording.budget_bytes 12000 holds at 12 bytes a frame, 1000 at most"
        );
    }

    #[test]
    fn the_buffer_is_made_to_the_room_and_goes_round() {
        let dir = tempfile::tempdir().unwrap();
        let (events, told) = mpsc::channel();
        let mut checkpointer = Checkpointer::start(series(dir.path(), 64, &events), events, 4096);
        assert_eq!(checkpointer.budget_bytes(), 64);
        let capacity = checkpointer.capacity().unwrap();
        assert!(capacity >= 4096, "{capacity}");

        let first = Name::first(CHECKPOINT_KIND, 1, "0123456789abcdef0123456789abcdef").unwrap();
        let mut buffer = checkpointer.take().unwrap();
        buffer.extend_from_slice(&[7; 40]);
        checkpointer.write(first.clone(), buffer);
        assert_eq!(
            told.recv().unwrap(),
            CheckpointEvent::Written {
                file: first.to_string(),
                bytes: 40
            }
        );
        assert_eq!(checkpointer.capacity(), Some(capacity));
        assert_eq!(
            state_series::read(&dir.path().join(first.to_string())).unwrap(),
            [7; 40]
        );

        // A second file of 40 bytes leaves no room for the first under 64.
        let second = first.next().unwrap();
        let mut buffer = checkpointer.take().unwrap();
        assert!(buffer.is_empty());
        buffer.extend_from_slice(&[8; 40]);
        checkpointer.write(second.clone(), buffer);
        assert_eq!(
            told.recv().unwrap(),
            CheckpointEvent::Pruned {
                file: first.to_string(),
                bytes: 40
            }
        );
        assert_eq!(
            told.recv().unwrap(),
            CheckpointEvent::Written {
                file: second.to_string(),
                bytes: 40
            }
        );

        // A write the series refuses is failed, and the buffer comes back.
        let mut buffer = checkpointer.take().unwrap();
        buffer.extend_from_slice(&[9; 65]);
        let third = second.next().unwrap();
        checkpointer.write(third.clone(), buffer);
        match told.recv().unwrap() {
            CheckpointEvent::Failed { file, detail } => {
                assert_eq!(file, third.to_string());
                assert!(detail.contains("more than the budget"), "{detail}");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(checkpointer.capacity(), Some(capacity));
    }
}
