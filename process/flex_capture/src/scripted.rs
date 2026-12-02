//! Test support: a capture stream that turns a script through the capture
//! accounting, a playback device that follows a script, a destination in
//! memory that can hold its writes, refuse its header or report itself under
//! the floor, a series' directory in memory whose one file is such a
//! destination, records over it or over a real directory, a real directory
//! that counts the items the recorder's writer has written, the device
//! states a recording carries, a consumer that counts what it is handed and
//! can hold items at a gate, and a run of a scripted capture to its end.

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use aec_beams_front_end::FrontArgs;
use alsa_pcm::{
    CaptureError, Captured, CardInfo, ClockPair, Opened, STALL_TIMEOUTS, StreamGranted,
    WAIT_TIMEOUT, clock_pair,
};
use audio_input::{
    CaptureAccounting, ChannelLevel, ChannelRole, LossCause, SampleFormat, StreamSpec, Waited,
};
use audio_output::{Drained, FramesOut, PlaybackFault};
use block_relay::{Consumer, Handed};
use capture_lines::CaptureLines;
use capture_recorder::{Destination, RecordDir, STOP_BOUND, SeriesDir, open_series};
use frame_log::capture_stream::{Limits, Recording, Truncate};
use frame_log::{
    CutShortWhy, DeviceState, Epoch, RegisterEntry, RegisterReading, RegisterRefusal, Timebase,
    UsbLocation,
};
use frame_log_file::LogFile;
use openwakeword::OwwModels;
use playback_lines::Source;
use reply_playback::{Clip, Gain};
use wake_scoring_front_end::WakeConfig;
use xvf_device_state::DeviceReading;
use xvf3800_usb::sysfs::UsbDevice;

use crate::cli::{Args, FrontFlags, RecordArgs};
use crate::front::{Behind, Front};
use crate::play::{Item, Plays, Schedule, stream};
use crate::recording;
use crate::run::{Record, Stream, run};

pub const RATE: u32 = 1000;
pub const PERIOD: u32 = 20;
pub const RECORD_ID: &str = "0123456789abcdef0123456789abcdef";
pub const POD_ID: &str = "flex-bench";
pub const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
pub const STREAM_KEY: u32 = 7;
pub const CLOCK_ID: u32 = 3;
pub const EPOCH_ID: u64 = 0x0123_4567_89ab_cdef;
pub const BOOT_ID: &str = "6f0c1d2e-3f40-4162-8384-95a6b7c8d9e0";

pub const SIX: [ChannelRole; 6] = [
    ChannelRole::Beam { index: 0 },
    ChannelRole::Beam { index: 1 },
    ChannelRole::Microphone { index: 0 },
    ChannelRole::Microphone { index: 1 },
    ChannelRole::Microphone { index: 2 },
    ChannelRole::Microphone { index: 3 },
];

pub const TWO: [ChannelRole; 2] = [
    ChannelRole::Microphone { index: 0 },
    ChannelRole::Microphone { index: 1 },
];

/// One step of a script.
pub enum Turn {
    /// A read that delivers `frames` with `backlog` frames waiting behind it.
    Period { frames: usize, backlog: u32 },
    /// A wait or read that failed and was recovered with `errno`.
    Recovered { cause: LossCause, errno: i32 },
    /// A wait that timed out.
    TimedOut,
    /// A turn that fails past recovery; the stream is stopped, as a capture
    /// stops it, before the error is returned.
    Fail(CaptureError),
    /// Run between turns, invisible to the loop.
    Act(Box<dyn FnMut()>),
}

pub fn periods(n: usize) -> impl Iterator<Item = Turn> {
    (0..n).map(|_| late(0))
}

/// `n` reads of `frames` frames each, none late.
pub fn periods_of(frames: u32, n: usize) -> impl Iterator<Item = Turn> {
    (0..n).map(move |_| Turn::Period {
        frames: frames as usize,
        backlog: 0,
    })
}

/// A period with `backlog` frames behind it: late from [`PERIOD`] on.
pub fn late(backlog: u32) -> Turn {
    Turn::Period {
        frames: PERIOD as usize,
        backlog,
    }
}

/// An overrun, recovered.
pub fn overrun() -> Turn {
    Turn::Recovered {
        cause: LossCause::Overrun,
        errno: 32,
    }
}

/// A read whose recovery failed.
pub fn die() -> Turn {
    Turn::Fail(CaptureError::Stream {
        reason: "scripted: recovery failed".to_owned(),
    })
}

pub fn act(f: impl FnMut() + 'static) -> Turn {
    Turn::Act(Box::new(f))
}

#[derive(Default)]
pub struct PaceState {
    pub open: bool,
    /// While the gate is closed, items are let through it until `events`
    /// reaches this.
    pub admitted: u64,
    /// An item taken from the relay's queue is held at the gate.
    pub waiting: bool,
    /// Blocks handed on.
    pub blocks: u64,
    /// The frames of the blocks handed on.
    pub frames: u64,
    /// Blocks, gaps and losses handed on.
    pub events: u64,
    /// The consumer is handed nothing more: an item it was handed failed, or
    /// it was finished.
    pub ended: bool,
    /// Items, blocks and events, the recorder's writer has written to a
    /// [`CountedDir`]'s files.
    pub written: u64,
    /// Files a [`CountedDir`] has created.
    pub creates: u32,
    /// Files of a [`CountedDir`] not yet dropped.
    pub files_open: u32,
    /// The last open file of a [`CountedDir`] has been dropped: a roll
    /// creates the next file before it drops the last, so the series writing
    /// to it is gone and its writer writes nothing more.
    pub writer_ended: bool,
    /// Bytes written to the file a [`CountedDir`] created last.
    pub newest_bytes: u64,
    /// A directory over a [`CountedDir`] refused an operation as its test
    /// asked.
    pub refused: bool,
}

/// What a [`Paced`] consumer has been handed, the gate it waits at while
/// closed, and what the recorder's writer has written to a [`CountedDir`];
/// its clones share it. A wait on the consumer's counts also ends once the
/// consumer has ended, by failing an item, by being finished or by a panic
/// on the relay's thread, and a wait on the writer's once the writer has, so
/// a failure reaches the test's assertions instead of holding the run.
#[derive(Clone, Default)]
pub struct Pace(Arc<(Mutex<PaceState>, Condvar)>);

impl Pace {
    /// A pace whose gate is open from the start.
    pub fn open() -> Pace {
        let pace = Pace::default();
        pace.change(|s| s.open = true);
        pace
    }

    pub fn wait_until(&self, done: impl Fn(&PaceState) -> bool) {
        let (state, changed) = &*self.0;
        let mut s = state.lock().unwrap();
        while !done(&s) {
            s = changed.wait(s).unwrap();
        }
    }

    pub fn change(&self, f: impl FnOnce(&mut PaceState)) {
        let (state, changed) = &*self.0;
        f(&mut state.lock().unwrap());
        changed.notify_all();
    }

    /// `f` applied to the current state.
    pub fn read<T>(&self, f: impl FnOnce(&PaceState) -> T) -> T {
        f(&self.0.0.lock().unwrap())
    }

    /// A turn that waits until `blocks` blocks have been handed or the
    /// consumer has ended.
    pub fn handed(&self, blocks: u64) -> Turn {
        let pace = self.clone();
        act(move || pace.wait_until(|s| s.blocks >= blocks || s.ended))
    }

    /// A turn that, the gate closed, lets items through it until `events`
    /// blocks, gaps and losses have been handed, then waits until they have
    /// and the next item is held at the gate: the consumer then takes nothing
    /// from the relay's queue until the gate admits more. The wait also ends
    /// once the consumer has ended.
    pub fn admit_until_held(&self, events: u64) -> Turn {
        let pace = self.clone();
        act(move || {
            pace.change(|s| s.admitted = events);
            pace.wait_until(|s| (s.events >= events && s.waiting) || s.ended);
        })
    }

    /// A turn that waits until the recorder's writer has written `items`
    /// blocks and events to a [`CountedDir`] or has ended.
    pub fn written(&self, items: u64) -> Turn {
        let pace = self.clone();
        act(move || pace.wait_until(|s| s.written >= items || s.writer_ended))
    }
}

/// A consumer that holds each item, block, gap or loss, at the gate while it
/// is closed and admits none, counts the blocks and events it has handed on,
/// and marks its end.
pub struct Paced<K> {
    pub inner: K,
    pub pace: Pace,
}

impl<K: Consumer> Consumer for Paced<K> {
    type Error = K::Error;

    fn handed(&mut self, handed: Handed<'_>) -> Result<(), K::Error> {
        let frames = match &handed {
            Handed::Block(block) => Some(block.frames() as u64),
            Handed::Gap(_) | Handed::NotTaken(_) => None,
        };
        self.pace.change(|s| s.waiting = true);
        self.pace.wait_until(|s| s.open || s.events < s.admitted);
        self.pace.change(|s| s.waiting = false);
        let result = self.inner.handed(handed);
        self.pace.change(|s| {
            s.events += 1;
            if let Some(frames) = frames {
                s.blocks += 1;
                s.frames += frames;
            }
            s.ended |= result.is_err();
        });
        result
    }

    fn spent(&mut self, frames: u64, spent_us: u64) {
        self.inner.spent(frames, spent_us);
    }

    fn finish(&mut self) {
        self.inner.finish();
        self.pace.change(|s| s.ended = true);
    }
}

/// A consumer dropped has ended, whether it was finished, failed an item, or
/// its thread unwound from a panic; the pace's lock is not held while the
/// inner consumer runs, so a panic there leaves it usable.
impl<K> Drop for Paced<K> {
    fn drop(&mut self) {
        self.pace.change(|s| s.ended = true);
    }
}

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

/// The cancelled microphones' and the beams' keys of [`front`].
pub const CANCELLED_KEY: u32 = 8;
pub const BEAMS_KEY: u32 = 9;

/// The front end over a [`scripted`] stream of [`FRONT_ROLES`] at [`RATE`],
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

/// The front end `front` configures over a [`scripted`] stream of `roles`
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
/// `wake`'s flags configure on its models behind it when given, built over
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
    let flags = FrontFlags {
        args: front.clone(),
        queue_blocks,
        wake: wake.as_ref().map(|(wake, _)| wake.clone()),
    };
    let args = Args {
        card: "scripted".to_owned(),
        rate_hz,
        format,
        roles: roles.to_vec(),
        op_all: None,
        record: RecordArgs {
            dir: MEM_DIR.to_owned(),
            limits: unreached(),
            pod_id: POD_ID.to_owned(),
            build_commit: COMMIT.to_owned(),
            stream_key: STREAM_KEY,
            clock_id: CLOCK_ID,
        },
        play: None,
        say: None,
        front: Some(flags),
    };
    let built = match wake {
        None => crate::front::build(&args, &front, None),
        Some((wake, models)) => crate::front::build(&args, &front, Some((&wake, models))),
    }
    .expect("the scripted front end builds");
    Front::new(
        built,
        brenn_stage::EpochId(EPOCH_ID),
        queue_blocks,
        event_lines::Lines::new("flex_capture", lines),
    )
}

/// The front-end flags of [`front`], with `detail`'s lines.
pub fn front_args(detail: front_end_lines::Detail) -> FrontArgs {
    FrontArgs {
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
        lines: detail,
        lines_out: "scripted.jsonl".to_owned(),
    }
}

/// A capture with no front end behind it.
pub fn no_front() -> Option<Front<Behind<io::Sink>>> {
    None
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

/// A stream that turns its script in order through a [`CaptureAccounting`]
/// of the granted period, and sets `stop` once the script is spent. Made by
/// [`scripted`], every delivered byte is its index in the delivered stream
/// modulo 251, so a block's bytes say which frames they are; made by
/// [`scripted_at`], the delivered frames are the supplied ones in order, and
/// silence past their end. `on_stop`, when set, is called once, when the
/// stream is stopped.
pub struct Scripted<'a> {
    accounting: CaptureAccounting<'static>,
    opened: Opened,
    pub start_fails: bool,
    pub stop_fails: bool,
    pub stopped: bool,
    pub on_stop: Option<Box<dyn FnOnce()>>,
    script: VecDeque<Turn>,
    stop: &'a AtomicBool,
    buf: Vec<u8>,
    delivered_bytes: usize,
    /// The bytes delivered in order, silence past their end; `None` delivers
    /// the generated bytes.
    supplied: Option<Vec<u8>>,
}

/// A stream of `roles` in `format` at [`RATE`] with a period of [`PERIOD`],
/// delivering the generated bytes.
pub fn scripted<'a>(
    stop: &'a AtomicBool,
    roles: &'static [ChannelRole],
    format: SampleFormat,
    script: impl IntoIterator<Item = Turn>,
) -> Scripted<'a> {
    stream_of(stop, roles, format, RATE, PERIOD, None, script)
}

/// A stream of `roles` in [`SampleFormat::S16Le`] at `rate_hz` with a period
/// of `period` frames, delivering `samples`, interleaved frames in `roles`'
/// order, and silence past their end.
pub fn scripted_at<'a>(
    stop: &'a AtomicBool,
    roles: &'static [ChannelRole],
    rate_hz: u32,
    period: u32,
    samples: &[i16],
    script: impl IntoIterator<Item = Turn>,
) -> Scripted<'a> {
    assert_eq!(samples.len() % roles.len(), 0, "whole frames are supplied");
    let bytes = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    let format = SampleFormat::S16Le;
    stream_of(stop, roles, format, rate_hz, period, Some(bytes), script)
}

fn stream_of<'a>(
    stop: &'a AtomicBool,
    roles: &'static [ChannelRole],
    format: SampleFormat,
    rate_hz: u32,
    period: u32,
    supplied: Option<Vec<u8>>,
    script: impl IntoIterator<Item = Turn>,
) -> Scripted<'a> {
    let spec = StreamSpec::new(rate_hz, format, roles).unwrap();
    Scripted {
        accounting: CaptureAccounting::new(spec, period, STALL_TIMEOUTS).unwrap(),
        opened: Opened {
            card: None,
            device: "scripted".to_owned(),
            granted: StreamGranted {
                rate_hz,
                channels: roles.len() as u32,
                format,
                period_frames: period,
                buffer_frames: period * 16,
            },
        },
        start_fails: false,
        stop_fails: false,
        stopped: false,
        on_stop: None,
        script: script.into_iter().collect(),
        stop,
        buf: Vec::new(),
        delivered_bytes: 0,
        supplied,
    }
}

impl Scripted<'_> {
    /// The recording this process states for the stream, as for a card
    /// named `scripted` on a USB device at port `1-1` whose state was read
    /// as [`flex_reading`].
    pub fn recording(&self) -> Recording {
        recording_for(&self.opened, self.accounting.spec().roles())
    }

    /// [`Self::recording`], with the device's state read as `reading`.
    pub fn recording_read_as(&self, reading: DeviceReading) -> Recording {
        recording_read_as(&self.opened, self.accounting.spec().roles(), reading)
    }

    /// Before every turn of the script left that offers the recorder an item,
    /// a block or a gap the stream reports, insert a wait until `pace` counts
    /// enough items written that the items offered and not yet written
    /// number fewer than the recorder's queue holds: no offer then finds the
    /// queue full, whatever the writer thread's speed. The count starts at
    /// zero, so call it before the stream's first turn, with `pace` counting
    /// the writes of the record's [`CountedDir`].
    pub fn pace_writer(&mut self, pace: &Pace) {
        let capacity = capture_recorder::queue_capacity(&self.recording().granted) as u64;
        let mut offered = 0_u64;
        let mut paced = VecDeque::with_capacity(self.script.len());
        for turn in self.script.drain(..) {
            let offers = match turn {
                Turn::Period { frames, .. } => frames > 0,
                Turn::Recovered { .. } => true,
                Turn::TimedOut | Turn::Fail(_) | Turn::Act(_) => false,
            };
            if offers {
                if offered >= capacity {
                    paced.push_back(pace.written(offered + 1 - capacity));
                }
                offered += 1;
            }
            paced.push_back(turn);
        }
        self.script = paced;
    }

    /// The bytes a block of `frames` frames at `first_frame` carries.
    pub fn expected_bytes(&self, first_frame: u64, frames: u64) -> Vec<u8> {
        let frame_bytes = self.accounting.spec().frame_bytes();
        let start = first_frame as usize * frame_bytes;
        (start..start + frames as usize * frame_bytes)
            .map(|i| (i % 251) as u8)
            .collect()
    }
}

/// The recording this process states for the stream `opened` of `roles`, as
/// for a card named `scripted` on a USB device at port `1-1` whose state was
/// read as [`flex_reading`].
pub fn recording_for(opened: &Opened, roles: &[ChannelRole]) -> Recording {
    recording_read_as(opened, roles, flex_reading())
}

/// The location of the scripted card's USB device, at port `1-1`.
pub fn flex_location() -> UsbLocation {
    UsbLocation {
        port: "1-1".to_owned(),
        bus: 1,
        address: 2,
        serial: None,
        bcd_device: "0203".to_owned(),
    }
}

/// The scripted card's device at [`flex_location`], its state read as
/// [`read_state`].
pub fn flex_reading() -> DeviceReading {
    DeviceReading {
        usb: Some(flex_location()),
        state: read_state(),
    }
}

/// A `read` state with one register read and one refused of each kind.
pub fn read_state() -> DeviceState {
    let entry = |resid, cmd, reading| RegisterEntry {
        resid,
        cmd,
        reading,
    };
    DeviceState::Read {
        kind: "xvf3800".to_owned(),
        begun_mono_us: 10,
        ended_mono_us: 50,
        wall_us: 1_794_000_000_000_010,
        registers: [
            (
                "version",
                entry(
                    48,
                    0,
                    RegisterReading::Read {
                        bytes: "020102".to_owned(),
                        value: serde_json::json!([2, 1, 2]),
                    },
                ),
            ),
            (
                "bld_repo_hash",
                entry(
                    48,
                    3,
                    RegisterReading::Refused {
                        refused: RegisterRefusal::Status {
                            status: 3,
                            attempts: 1,
                        },
                    },
                ),
            ),
            (
                "aec_asroutgain",
                entry(
                    33,
                    36,
                    RegisterReading::Refused {
                        refused: RegisterRefusal::Declined,
                    },
                ),
            ),
        ]
        .into_iter()
        .map(|(name, e)| (name.to_owned(), e))
        .collect(),
    }
}

/// A `cut_short` state for `why`, holding `read_state()`'s registers.
pub fn cut_short_state(why: CutShortWhy) -> DeviceState {
    let DeviceState::Read { registers, .. } = read_state() else {
        unreachable!("read_state is read");
    };
    DeviceState::CutShort {
        why,
        at: "audio_mgr_op_l".to_owned(),
        detail: "scripted".to_owned(),
        kind: "xvf3800".to_owned(),
        begun_mono_us: 10,
        ended_mono_us: 2_000_020,
        wall_us: 1_794_000_000_000_010,
        registers,
    }
}

/// [`recording_for`], with the device's state read as `reading`.
pub fn recording_read_as(
    opened: &Opened,
    roles: &[ChannelRole],
    reading: DeviceReading,
) -> Recording {
    let g = &opened.granted;
    let args = Args {
        card: "scripted".to_owned(),
        rate_hz: g.rate_hz,
        format: g.format,
        roles: roles.to_vec(),
        op_all: None,
        record: RecordArgs {
            dir: MEM_DIR.to_owned(),
            limits: unreached(),
            pod_id: POD_ID.to_owned(),
            build_commit: COMMIT.to_owned(),
            stream_key: STREAM_KEY,
            clock_id: CLOCK_ID,
        },
        play: None,
        say: None,
        front: None,
    };
    let card = CardInfo {
        index: 0,
        name: "scripted".to_owned(),
        long_name: "scripted at usb-1-1".to_owned(),
    };
    let usb = UsbDevice {
        dir: PathBuf::from("/sys/bus/usb/devices/1-1"),
        port: "1-1".to_owned(),
        bus: 1,
        address: 2,
        vendor: 0x2886,
        product: 0x0022,
        bcd_device: 0x0203,
        serial: None,
    };
    recording::recording(
        &args,
        &card,
        opened,
        &usb,
        reading,
        RECORD_ID.to_owned(),
        Timebase {
            stream_key: STREAM_KEY,
            clock_id: CLOCK_ID,
            epoch: Epoch::new(EPOCH_ID, 1_794_000_000_000_000),
            host_boot_id: BOOT_ID.to_owned(),
        },
    )
    .expect("the scripted card's header is one the format states")
}

impl<'s> Stream<'s> for Scripted<'_> {
    fn spec(&self) -> StreamSpec<'s> {
        self.accounting.spec()
    }
    fn opened(&self) -> &Opened {
        &self.opened
    }
    fn start(&mut self) -> Result<ClockPair, CaptureError> {
        if self.start_fails {
            return Err(CaptureError::Stream {
                reason: "scripted: the stream would not start".to_owned(),
            });
        }
        Ok(clock_pair())
    }
    fn turn(&mut self) -> Result<Captured<'_>, CaptureError> {
        loop {
            let Some(turn) = self.script.pop_front() else {
                self.stop.store(true, Ordering::SeqCst);
                return Ok(Captured::Idle);
            };
            match turn {
                Turn::Act(mut f) => f(),
                Turn::Period { frames, backlog } => {
                    let n = frames * self.accounting.spec().frame_bytes();
                    let at = self.delivered_bytes..self.delivered_bytes + n;
                    self.buf = match &self.supplied {
                        None => at.map(|i| (i % 251) as u8).collect(),
                        Some(bytes) => at.map(|i| bytes.get(i).copied().unwrap_or(0)).collect(),
                    };
                    self.delivered_bytes += n;
                    let read_at = clock_pair();
                    let delivered = self
                        .accounting
                        .delivered(&self.buf, backlog)
                        .expect("a script delivers whole frames");
                    return Ok(match delivered {
                        None => Captured::Idle,
                        Some((block, lateness)) => Captured::Block {
                            block,
                            lateness,
                            backlog_frames: backlog,
                            read_at,
                        },
                    });
                }
                Turn::Recovered { cause, errno } => {
                    let at = clock_pair();
                    return Ok(Captured::Gap {
                        gap: self.accounting.recovered(cause),
                        detail: format!("scripted failure, errno {errno}"),
                        at,
                    });
                }
                Turn::TimedOut => {
                    return match self.accounting.timed_out() {
                        Waited::Waiting => Ok(Captured::Idle),
                        Waited::Stalled => {
                            self.stopped = true;
                            Err(CaptureError::Stalled {
                                waited_ms: WAIT_TIMEOUT.as_millis() as u64
                                    * u64::from(STALL_TIMEOUTS),
                                timeouts: STALL_TIMEOUTS,
                            })
                        }
                    };
                }
                Turn::Fail(e) => {
                    self.stopped = true;
                    return Err(e);
                }
            }
        }
    }
    fn stop(&mut self) -> Result<(), CaptureError> {
        self.stopped = true;
        if let Some(on_stop) = self.on_stop.take() {
            on_stop();
        }
        if self.stop_fails {
            return Err(CaptureError::Stream {
                reason: "scripted: the stream would not stop".to_owned(),
            });
        }
        Ok(())
    }
    fn position(&self) -> u64 {
        self.accounting.position()
    }
    fn gaps(&self) -> u64 {
        self.accounting.gaps()
    }
}

/// What a [`FakeOut`] write does.
#[derive(Debug, Clone, Copy)]
pub enum OutWrite {
    /// Take at most this many frames.
    Take(usize),
    /// Report a recovered underrun, taking nothing.
    Underrun,
    /// Die with a reason.
    Fatal(&'static str),
}

/// A playback device that records what it was given and follows a script: a
/// write takes what its script says, and everything offered once the script
/// is spent; a drain answers its script, and `Idle` once it is spent.
// TODO(reuse-third-scripted-frames-out-fake): one scripted seam for this
// suite, `reply_playback`'s and the turn pipeline's.
#[derive(Default)]
pub struct FakeOut {
    pub written: Vec<i16>,
    pub writes: VecDeque<OutWrite>,
    pub drains: VecDeque<Result<Drained, PlaybackFault>>,
    pub stop_fails: bool,
    pub write_calls: usize,
    pub drain_calls: usize,
    pub stops: usize,
    /// Writes between a drain's start and the next `Idle` or stop: a caller
    /// that broke the seam's contract.
    pub written_while_draining: usize,
    draining: bool,
}

impl FramesOut for FakeOut {
    fn write_frames(&mut self, samples: &[i16]) -> Result<usize, PlaybackFault> {
        self.write_calls += 1;
        if self.draining {
            self.written_while_draining += 1;
        }
        let offered = samples.len() / OUT_CHANNELS;
        let taken = match self.writes.pop_front() {
            None => offered,
            Some(OutWrite::Take(n)) => n.min(offered),
            Some(OutWrite::Underrun) => return Err(PlaybackFault::Underrun),
            Some(OutWrite::Fatal(why)) => return Err(PlaybackFault::Fatal(why.to_owned())),
        };
        self.written
            .extend_from_slice(&samples[..taken * OUT_CHANNELS]);
        Ok(taken)
    }

    fn drain(&mut self) -> Result<Drained, PlaybackFault> {
        self.drain_calls += 1;
        self.draining = true;
        let answer = self.drains.pop_front().unwrap_or(Ok(Drained::Idle));
        if answer == Ok(Drained::Idle) {
            self.draining = false;
        }
        answer
    }

    fn stop(&mut self) -> Result<(), PlaybackFault> {
        self.stops += 1;
        self.draining = false;
        if self.stop_fails {
            return Err(PlaybackFault::Fatal(
                "scripted: the stream would not stop".into(),
            ));
        }
        Ok(())
    }
}

/// The channels a [`FakeOut`] plays.
pub const OUT_CHANNELS: usize = 2;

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

#[derive(Default)]
struct DestState {
    data: Mutex<Vec<u8>>,
    /// Writes wait while this is true.
    closed: Mutex<bool>,
    opened: Condvar,
    /// Writes waiting at the closed gate now.
    blocked: AtomicU32,
    /// Writes that landed: the header, then one per record.
    writes: AtomicU32,
    /// The first write, the header, is refused.
    refuse_header: AtomicBool,
    free: AtomicU64,
    syncs: AtomicU32,
}

/// A destination in memory; its clones share it.
#[derive(Clone)]
pub struct MemDest(Arc<DestState>);

impl MemDest {
    pub fn new() -> Self {
        let state = DestState::default();
        state.free.store(u64::MAX, Ordering::SeqCst);
        MemDest(Arc::new(state))
    }

    /// Writes from now on wait until [`Self::open`].
    pub fn close(&self) {
        *self.0.closed.lock().unwrap() = true;
    }

    pub fn open(&self) {
        *self.0.closed.lock().unwrap() = false;
        self.0.opened.notify_all();
    }

    /// Wait until a write is held at the closed gate.
    pub fn until_blocked(&self) {
        while self.0.blocked.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Wait until `n` writes have landed.
    pub fn until_writes(&self, n: u32) {
        while self.0.writes.load(Ordering::SeqCst) < n {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Wait until `n` syncs have been asked for.
    pub fn until_syncs(&self, n: u32) {
        while self.0.syncs.load(Ordering::SeqCst) < n {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    pub fn refuse_header(&self) {
        self.0.refuse_header.store(true, Ordering::SeqCst);
    }

    pub fn set_free(&self, bytes: u64) {
        self.0.free.store(bytes, Ordering::SeqCst);
    }

    pub fn bytes(&self) -> Vec<u8> {
        self.0.data.lock().unwrap().clone()
    }
}

impl Write for MemDest {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut closed = self.0.closed.lock().unwrap();
        while *closed {
            self.0.blocked.fetch_add(1, Ordering::SeqCst);
            closed = self.0.opened.wait(closed).unwrap();
            self.0.blocked.fetch_sub(1, Ordering::SeqCst);
        }
        drop(closed);
        if self.0.refuse_header.load(Ordering::SeqCst) && self.0.writes.load(Ordering::SeqCst) == 0
        {
            return Err(io::Error::other("scripted: no space left on device"));
        }
        self.0.data.lock().unwrap().extend_from_slice(buf);
        self.0.writes.fetch_add(1, Ordering::SeqCst);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Truncate for MemDest {
    fn truncate(&mut self, len: u64) -> io::Result<()> {
        self.0.data.lock().unwrap().truncate(len as usize);
        Ok(())
    }
}

impl Destination for MemDest {
    fn free_bytes(&self) -> io::Result<u64> {
        Ok(self.0.free.load(Ordering::SeqCst))
    }

    fn sync(&self) -> io::Result<()> {
        self.0.syncs.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// How the lines name the directory of [`MemDir`].
pub const MEM_DIR: &str = "mem:/scripted";

/// A series' directory in memory that lists nothing and whose one file is the
/// destination it was given: under [`unreached`] limits its series never
/// rolls or deletes.
pub struct MemDir(Option<MemDest>);

impl fmt::Display for MemDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(MEM_DIR)
    }
}

impl SeriesDir for MemDir {
    type File = MemDest;

    fn list(&self) -> io::Result<Vec<(String, Option<u64>)>> {
        Ok(Vec::new())
    }

    fn create(&mut self, _name: &str) -> io::Result<MemDest> {
        self.0
            .take()
            .ok_or_else(|| io::Error::other("scripted: the series' one file is taken"))
    }

    fn remove(&mut self, _name: &str) -> io::Result<()> {
        Err(io::Error::other("scripted: nothing to remove"))
    }
}

/// Limits no test reaches.
pub fn unreached() -> Limits {
    Limits::new(1 << 40, 1 << 41).expect("limits a series takes")
}

/// A record of `recording` whose series' one file is `dest`, ended within
/// `stop_bound`.
pub fn mem_record(dest: &MemDest, recording: Recording, stop_bound: Duration) -> Record<MemDir> {
    let series = open_series(
        MemDir(Some(dest.clone())),
        unreached(),
        recording,
        clock_pair,
        &mut |e| panic!("an empty directory has nothing to delete: {e:?}"),
    )
    .expect("an empty directory takes a series");
    Record { series, stop_bound }
}

/// A directory on a file system whose files count in a [`Pace`] the items the
/// recorder's writer has written to them, the files created and open, and
/// the bytes written to the newest. A frame writer writes a file's header
/// and prelude and flushes once, then writes each item, block or event,
/// whole and flushes once (held by `frame_log`'s
/// `the_header_and_prelude_are_one_write_and_each_item_another`), so every
/// flush of a file after its first is one item written.
pub struct CountedDir {
    dir: RecordDir,
    pace: Pace,
}

impl CountedDir {
    /// The directory at `dir`, counting in `pace`.
    pub fn open(dir: &Path, pace: &Pace) -> CountedDir {
        CountedDir {
            dir: RecordDir::open(dir).expect("a directory that takes a recording"),
            pace: pace.clone(),
        }
    }
}

impl fmt::Display for CountedDir {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.dir, f)
    }
}

impl SeriesDir for CountedDir {
    type File = CountedFile;

    fn list(&self) -> io::Result<Vec<(String, Option<u64>)>> {
        self.dir.list()
    }

    fn create(&mut self, name: &str) -> io::Result<CountedFile> {
        let file = self.dir.create(name)?;
        self.pace.change(|s| {
            s.creates += 1;
            s.files_open += 1;
            s.newest_bytes = 0;
        });
        Ok(CountedFile {
            file,
            pace: self.pace.clone(),
            headed: false,
        })
    }

    fn remove(&mut self, name: &str) -> io::Result<()> {
        self.dir.remove(name)
    }
}

/// A file of a [`CountedDir`].
pub struct CountedFile {
    file: LogFile,
    pace: Pace,
    /// The first flush, the header and prelude's, has been made.
    headed: bool,
}

impl Write for CountedFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.file.write(buf)?;
        self.pace.change(|s| s.newest_bytes += n as u64);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()?;
        if self.headed {
            self.pace.change(|s| s.written += 1);
        }
        self.headed = true;
        Ok(())
    }
}

impl Drop for CountedFile {
    fn drop(&mut self) {
        self.pace.change(|s| {
            s.files_open -= 1;
            s.writer_ended |= s.files_open == 0;
        });
    }
}

impl Truncate for CountedFile {
    fn truncate(&mut self, len: u64) -> io::Result<()> {
        self.file.truncate(len)
    }
}

impl Destination for CountedFile {
    fn free_bytes(&self) -> io::Result<u64> {
        self.file.free_bytes()
    }

    fn sync(&self) -> io::Result<()> {
        self.file.sync()
    }
}

/// [`dir_record`], in a [`CountedDir`] whose writes `pace` counts.
pub fn counted_dir_record(
    dir: &Path,
    recording: Recording,
    pace: &Pace,
) -> (Record<CountedDir>, PathBuf) {
    record_in(CountedDir::open(dir, pace), dir, recording)
}

/// A record of `recording` in a series opened in the directory `dir`, and
/// the path of its first file.
pub fn dir_record(dir: &Path, recording: Recording) -> (Record<RecordDir>, PathBuf) {
    let opened = RecordDir::open(dir).expect("a directory that takes a recording");
    record_in(opened, dir, recording)
}

/// A record of `recording` in a series opened in `series_dir`, the directory
/// at `dir`, and the path of its first file.
fn record_in<S: SeriesDir>(
    series_dir: S,
    dir: &Path,
    recording: Recording,
) -> (Record<S>, PathBuf) {
    let series = open_series(series_dir, unreached(), recording, clock_pair, &mut |e| {
        panic!("an empty directory has nothing to delete: {e:?}")
    })
    .expect("an empty directory takes a series");
    let first = dir.join(series.first_file());
    let record = Record {
        series,
        stop_bound: STOP_BOUND,
    };
    (record, first)
}
