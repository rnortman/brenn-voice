//! Test support around the doubles of `//tools/scripted_card`: this
//! process's own front end over a scripted stream, its plays through a
//! scripted playback device, and a run of a scripted capture to its end.

use std::io::{self, Write};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use aec_beams_front_end::{FrontArgs, LinesArgs, PipelineArgs};
use alsa_pcm::{Opened, StreamGranted};
use audio_input::{ChannelLevel, ChannelRole, SampleFormat};
use block_relay::Consumer;
use capture_lines::CaptureLines;
use capture_recorder::SeriesDir;
use openwakeword::OwwModels;
use playback_lines::Source;
use reply_playback::{Clip, Gain};
use scripted_card::{
    CLOCK_ID, COMMIT, EPOCH_ID, FakeOut, MEM_DIR, OUT_CHANNELS, PERIOD, POD_ID, RATE, STREAM_KEY,
    Scripted, unreached,
};
use wake_scoring_front_end::WakeConfig;

use flex_card::{CardArgs, Record, RecordArgs, run};

use crate::front::{Behind, Front};
use crate::play::{Item, Plays, Schedule, stream};

/// Runs `stream`, a capture of [`FRONT_ROLES`], to its end into `record`,
/// with `front` behind it when given and no play; returns the exit status
/// and the process's lines.
pub fn run_with<S: SeriesDir, K: Consumer>(
    stream: &mut Scripted<'_>,
    stop: &AtomicBool,
    record: Record<S>,
    front: Option<Front<K>>,
) -> (u8, Vec<serde_json::Value>) {
    let mut lines = CaptureLines::new(event_lines::Lines::new("flex_capture", Vec::new()));
    let mut levels = [ChannelLevel::default(); FRONT_ROLES.len()];
    let plays: Option<&mut Plays<FakeOut>> = None;
    let status = run(stream, &mut levels, stop, &mut lines, record, plays, front);
    (status, recorded_series::parsed(&lines.into_inner()))
}

/// A stream the front end can run on: the reference and two microphones.
pub const FRONT_ROLES: [ChannelRole; 3] = [
    ChannelRole::PlaybackReference,
    ChannelRole::Microphone { index: 0 },
    ChannelRole::Microphone { index: 1 },
];

/// The stall bound of every front end here: no scripted run reaches it, and
/// a test of a stall sets its own on the [`Front`].
pub const UNREACHED_STALL: u64 = u64::MAX;

/// The cancelled microphones' and the beams' keys of [`front`].
pub const CANCELLED_KEY: u32 = 8;
pub const BEAMS_KEY: u32 = 9;

/// The front end over a [`scripted`](scripted_card::scripted) stream of [`FRONT_ROLES`] at [`RATE`],
/// in the epoch [`EPOCH_ID`]: two microphones, one partition, one beam, a
/// retention of 1000 frames, a queue of `queue_blocks`, `detail`'s lines on
/// `lines`, its figures over the front end's interval.
pub fn front(
    queue_blocks: usize,
    detail: front_end_lines::Detail,
    lines: SharedBuf,
) -> Front<Behind<SharedBuf>> {
    front_over(
        &FRONT_ROLES,
        SampleFormat::S16Le,
        front_args(detail),
        queue_blocks,
        lines,
    )
}

/// A stream the front end can run on whose files fill quickly: the
/// reference and five microphones, at [`SampleFormat::S32Le`] a block of
/// [`PERIOD`] is 480 bytes.
pub const WIDE_FRONT_ROLES: [ChannelRole; 6] = [
    ChannelRole::PlaybackReference,
    ChannelRole::Microphone { index: 0 },
    ChannelRole::Microphone { index: 1 },
    ChannelRole::Microphone { index: 2 },
    ChannelRole::Microphone { index: 3 },
    ChannelRole::Microphone { index: 4 },
];

/// The front end `front` configures over a [`scripted`](scripted_card::scripted) stream of `roles`
/// at [`RATE`] in `format`, in the epoch [`EPOCH_ID`], behind a queue of
/// `queue_blocks`, its lines on `lines`.
pub fn front_over(
    roles: &[ChannelRole],
    format: SampleFormat,
    front: FrontArgs,
    queue_blocks: usize,
    lines: SharedBuf,
) -> Front<Behind<SharedBuf>> {
    built_front(roles, RATE, format, front, None, queue_blocks, lines)
}

/// The front end `front` configures, with the wake scoring and the deciding
/// `wake` configures on `models` behind it, over a [`scripted_at`] stream
/// of `roles` at `rate_hz` in [`SampleFormat::S16Le`], in the epoch
/// [`EPOCH_ID`], behind a queue of `queue_blocks`, its lines on `lines`.
pub fn wake_front_over(
    roles: &[ChannelRole],
    rate_hz: u32,
    front: FrontArgs,
    wake: WakeConfig,
    models: OwwModels,
    queue_blocks: usize,
    lines: SharedBuf,
) -> Front<Behind<SharedBuf>> {
    built_front(
        roles,
        rate_hz,
        SampleFormat::S16Le,
        front,
        Some((wake, models)),
        queue_blocks,
        lines,
    )
}

/// The front end `front` configures, with the wake scoring and the deciding
/// `wake`'s settings configure on its models behind it when given, built over
/// a scripted stream as this process builds it and started in the epoch
/// [`EPOCH_ID`].
fn built_front(
    roles: &[ChannelRole],
    rate_hz: u32,
    format: SampleFormat,
    front: FrontArgs,
    wake: Option<(WakeConfig, OwwModels)>,
    queue_blocks: usize,
    lines: SharedBuf,
) -> Front<Behind<SharedBuf>> {
    let args = CardArgs {
        card: "scripted".to_owned(),
        rate_hz,
        format,
        roles: roles.to_vec(),
        op_all: None,
        playback_mixer: None,
        record: RecordArgs {
            dir: MEM_DIR.to_owned(),
            limits: unreached(),
            pod_id: POD_ID.to_owned(),
            build_commit: COMMIT.to_owned(),
            stream_key: STREAM_KEY,
            clock_id: CLOCK_ID,
        },
    };
    let built = match wake {
        None => crate::front::build(&args, &front, None),
        Some((wake, models)) => crate::front::build(&args, &front, Some((&wake, models))),
    }
    .expect("the scripted front end builds");
    crate::front::start(
        built,
        brenn_stage::EpochId(EPOCH_ID),
        flex_card::RelayArgs {
            queue_blocks,
            stall_frames: UNREACHED_STALL,
        },
        event_lines::Lines::new("flex_capture", lines),
    )
}

/// The front-end settings of [`front`], with `detail`'s lines.
pub fn front_args(detail: front_end_lines::Detail) -> FrontArgs {
    FrontArgs {
        pipeline: PipelineArgs {
            cancelled_stream_key: CANCELLED_KEY,
            beams_stream_key: BEAMS_KEY,
            canceller_partitions: 1,
            canceller_drift: 0.99,
            array_mics: 2,
            array_spacing_frames: 1.0,
            beam_angles_deg: vec![90.0],
            retain_frames: 1000,
            reference_block_frames: 256,
            reference_floor: 0.0,
        },
        lines: LinesArgs {
            lines: detail,
            lines_out: "scripted.jsonl".to_owned(),
        },
    }
}

/// A capture with no front end behind it.
pub fn no_front() -> Option<Front<Behind<io::Sink>>> {
    None
}

/// A front end whose consumer a test wraps.
pub trait Wrap<K> {
    /// The same front end with its consumer replaced by `wrap`'s.
    fn wrapped<D>(self, wrap: impl FnOnce(K) -> D) -> Front<D>;
}

impl<K> Wrap<K> for Front<K> {
    fn wrapped<D>(self, wrap: impl FnOnce(K) -> D) -> Front<D> {
        Front {
            consumer: wrap(self.consumer),
            relay: self.relay,
            announcement: self.announcement,
            on_end: self.on_end,
        }
    }
}

/// A writer over a buffer the test keeps a handle to: the front end's lines,
/// written on the relay's thread and read by the test after the run.
#[derive(Clone, Default)]
pub struct SharedBuf(Arc<Mutex<Vec<u8>>>);

impl SharedBuf {
    /// Everything written so far.
    pub fn bytes(&self) -> Vec<u8> {
        self.0.lock().unwrap().clone()
    }
}

impl Write for SharedBuf {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// What a [`FakeOut`] states it opened: [`RATE`], two channels.
pub fn fake_out_opened() -> Opened {
    Opened {
        card: None,
        device: "scripted-out".to_owned(),
        granted: StreamGranted {
            rate_hz: RATE,
            channels: OUT_CHANNELS as u32,
            format: SampleFormat::S16Le,
            period_frames: PERIOD,
            buffer_frames: PERIOD * 4,
        },
    }
}

/// The samples of a [`loaded`] file of `frames` frames: each frame's two
/// samples are its index, so a reordering or a lost run is visible.
pub fn file_samples(frames: usize) -> Vec<i16> {
    (0..frames).flat_map(|i| [i as i16; OUT_CHANNELS]).collect()
}

/// A file of `frames` frames, [`file_samples`], for a stream at [`RATE`], to
/// play at `starts`, in frames.
pub fn loaded(frames: usize, starts: Vec<u64>) -> Item {
    loaded_at(RATE, frames, starts)
}

/// [`loaded`], for a stream at `rate_hz`.
pub fn loaded_at(rate_hz: u32, frames: usize, starts: Vec<u64>) -> Item {
    Item {
        source: Source::File {
            path: "scripted.wav".to_owned(),
            file_channels: 1,
        },
        clip: Clip::for_stream(
            file_samples(frames).into(),
            stream(rate_hz),
            stream(rate_hz),
            Gain::UNITY,
        )
        .expect("at least one whole frame"),
        starts,
    }
}

/// A text said as `frames` frames of `-1 - i` for frame `i`, so its frames
/// are told from a [`loaded`] file's, to play at `starts`, in frames.
pub fn spoken(frames: usize, starts: Vec<u64>) -> Item {
    let samples: Vec<i16> = (0..frames)
        .flat_map(|i| [-1 - i as i16; OUT_CHANNELS])
        .collect();
    Item {
        source: Source::Speech {
            text: "Hello there.".to_owned(),
        },
        clip: Clip::for_stream(samples.into(), stream(RATE), stream(RATE), Gain::UNITY)
            .expect("at least one whole frame"),
        starts,
    }
}

/// The plays of `file` and `text`, each when given, through `out`.
pub fn plays_of(file: Option<Item>, text: Option<Item>, out: FakeOut) -> Plays<FakeOut> {
    let schedule = Schedule::of(file, text).expect("something to play");
    Plays::new(schedule, out, fake_out_opened())
}
