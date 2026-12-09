//! A whole session on the card: the record's directory, the boot identity,
//! the epoch, the card, its playback mixer and its playback device, the
//! chip's routing and
//! state, the recording's series, the loop, and the routing put back.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use alsa_mixer::{Asked, MixerError};
use alsa_pcm::{Capture, CardInfo, ClockPair, Opened, Playback, PlaybackSpec, SYS, clock_pair};
use audio_input::ChannelLevel;
use block_relay::Consumer;
use brenn_stage::EpochId;
use capture_lines::{CaptureLines, FailReason};
use capture_recorder::RecordDir;
use event_lines::note;
use frame_log::{DeviceControl, DeviceState, Epoch, Timebase};
use playback_lines::FailReason as PlaybackFail;
use route_lines::RefuseReason;
use xvf_routing::NotRestored;
use xvf3800_usb::DEV_BUS_USB;
use xvf3800_usb::sysfs::UsbDevice;

use crate::ended::{Ended, Failure};
use crate::run::{Announce, Beside, Front, Record, Stream, failed_as, open_record, opened, run};
use crate::{CardArgs, RecordArgs, recording};

/// What a process gives [`session`] beside its lines and what it runs.
pub struct Session<'a> {
    /// The card's and its recording's arguments.
    pub args: &'a CardArgs,
    /// The program's name, as the recording's writer and on stderr.
    pub program: &'a str,
    /// Where the host's boot identity is read, under `sys/kernel/random`.
    pub proc_root: &'a Path,
    /// Set by the stop signal; read by the chip's state read and the loop.
    pub stop: &'a AtomicBool,
    /// The card's playback device's stream, when it is to be opened.
    pub playback: Option<PlaybackSpec>,
    /// Told of a routing not put back by the routing's guard, which calls it
    /// only when it is dropped with the routing still written: when a panic
    /// unwinds the capture's thread. Every other routing not put back is
    /// `routing_restore_failed` on the session's lines and
    /// [`Failure::RoutingNotRestored`]. The guard takes a function, so each
    /// process gives its own.
    pub unrestored: fn(&NotRestored),
}

/// What [`session`] knows when its series is open and its capture not yet
/// started, handed to the process to build what runs beside and behind.
///
/// **Clocks.** `epoch` is the capture clock's epoch, minted directly before
/// the PCM was opened, one per session; `timebase` states it with the
/// stream's key, the clock's identity, the wall reading of its first sighting
/// and the host's boot. `granted` is the capture's grant, its rate the
/// clock's nominal rate. The playback device's frames are on its own clock,
/// which nothing numbers.
pub struct Opening<'a> {
    pub epoch: EpochId,
    pub timebase: &'a Timebase,
    /// The recording's identity, 32 lowercase hex digits.
    pub record_id: &'a str,
    /// The run the recording's files are named for.
    pub run: u32,
    /// The record's directory.
    pub dir: &'a Path,
    pub granted: &'a Opened,
    /// The card's playback device, opened, when the session was asked for it.
    pub playback: Option<Playback>,
    /// The device's state as the recording states it, read before the
    /// capture; [`state_not_read`] says what of it failed.
    pub device_state: Option<&'a DeviceState>,
}

/// What runs beside the capture on its thread, and behind it on a relay's.
pub struct Running<B, K, A> {
    pub beside: Option<B>,
    pub front: Option<Front<K, A>>,
}

/// One session on the card `session.args` names. In order: the record's
/// directory opened, a directory refused being `capture_failed` with its
/// reason; the host's boot identity read under `session.proc_root`, one that
/// cannot be read being `capture_failed`, reason `open`; the epoch minted and
/// first seen; the card's capture opened; the card's USB device found and
/// confirmed as an image whose routing `//io/xvf_route` writes, given the
/// capture's granted channels, `routing_refused` with reason `not_routable`
/// otherwise, so nothing is written to any other card; with
/// `card.playback_mixer`, the card's `PCM` playback elements set and read back,
/// `playback_mixer_set`, or `playback_failed` with reason `mixer` before the
/// playback device or the chip is touched; its playback device opened when
/// `session.playback` asks, one refused being `playback_failed`; the chip's
/// routing read and, where it is not what `card.roles` gives, written,
/// `routing_refused` where that cannot be done; the chip's state
/// read once, a read that failed or was cut short told on stderr; the
/// recording's header assembled and its series opened; then `open`, handed
/// what the session knows, and [`run`] with what it returns. An `Err` from
/// `open` is `capture_failed`, reason `open`, with its text, before the
/// stream starts; the recordings the series' opening deleted stay deleted,
/// and its first file stays in the directory, empty, holding its run, so the
/// next session there is of a later run than this one and than anything
/// `open` wrote under it. A routing written is put back after the run, however it
/// ended. Every line goes to `lines`. Returns how the session ended:
/// [`run`]'s failures, or the one refusal above that ended it, with
/// [`Failure::RoutingNotRestored`] after them when the routing was not put
/// back.
///
/// **Clocks.** The epoch is minted here, directly before the PCM is opened,
/// so one per session; its first sighting is the wall reading taken directly
/// after. Every position is a frame index of the capture's clock in that
/// epoch, and every reading on the lines is this host's, read through
/// `//io/alsa_pcm`.
pub fn session<W, B, K, A, F>(session: &Session<'_>, lines: &mut CaptureLines<W>, open: F) -> Ended
where
    W: Write,
    B: Beside,
    K: Consumer,
    A: Announce,
    F: FnOnce(Opening<'_>) -> Result<Running<B, K, A>, String>,
{
    let args = session.args;
    let record_dir = match RecordDir::open(Path::new(&args.record.dir)) {
        Ok(dir) => dir,
        Err(e) => {
            return Ended::on(failed_as(lines, FailReason::from(&e), e.to_string(), None));
        }
    };
    let spec = args.spec();
    let mut levels = vec![ChannelLevel::default(); spec.channels()];
    let host_boot_id = match alsa_pcm::boot_id(session.proc_root) {
        Ok(id) => id,
        Err(e) => {
            let detail = format!("the host's boot identity could not be read: {e}");
            return Ended::on(failed_as(lines, FailReason::Open, detail, None));
        }
    };
    let epoch_id = capture_recorder::epoch_id();
    let first_seen = clock_pair();
    let mut capture = match opened(Capture::open_card(&args.card, spec), lines) {
        Ok(capture) => capture,
        Err(failure) => return Ended::on(failure),
    };
    let timebase = timebase(&args.record, epoch_id, first_seen, host_boot_id);
    let card = capture
        .opened()
        .card
        .clone()
        .expect("a capture opened by card name records its card");
    let capture_channels = capture.opened().granted.channels;
    let device = match xvf_route::chip_device(&card, capture_channels, Path::new(SYS)) {
        Ok(device) => device,
        Err(why) => return Ended::on(refused(lines, RefuseReason::NotRoutable, &why)),
    };
    if let Some(figures) = &args.playback_mixer
        && let Err(failure) = mixer_set(&card, figures, lines)
    {
        return Ended::on(failure);
    }
    let playback = match session.playback {
        None => None,
        Some(spec) => match Playback::open_device(&card.hw_device(), spec) {
            Ok(playback) => Some(playback),
            Err(e) => return Ended::on(playback_failed(lines, PlaybackFail::of(&e), &e)),
        },
    };
    let held = Held {
        session,
        device: &device,
        record_dir,
        epoch: EpochId(epoch_id),
        timebase,
        playback,
    };
    let mut writer = match xvf_route::open_writer(&device, capture_channels, Path::new(DEV_BUS_USB))
    {
        Ok(writer) => writer,
        Err(e) => return Ended::on(refused(lines, RefuseReason::Open, &e)),
    };
    let node = PathBuf::from(writer.node_path());
    let settled = match route_lines::settle(
        &mut writer,
        &node,
        &args.roles,
        session.unrestored,
        lines.lines(),
    ) {
        Ok(settled) => settled,
        Err(refused) => return refusal_ended(refused),
    };
    let device_control = DeviceControl {
        performed: settled.written(),
    };
    let mut ended = captured(held, device_control, &mut capture, &mut levels, lines, open);
    if let Err(detail) = route_lines::restore(settled, lines.lines()) {
        ended.failures.push(Failure::RoutingNotRestored { detail });
    }
    ended
}

/// How a session the routing refused ended: the refusal, and the routing
/// not put back after a write that did not take, where it was not.
fn refusal_ended(refused: route_lines::Refused) -> Ended {
    let mut ended = Ended::on(Failure::Routing {
        reason: refused.reason,
        detail: refused.detail,
    });
    if let Some(detail) = refused.not_restored {
        ended.failures.push(Failure::RoutingNotRestored { detail });
    }
    ended
}

/// The name of the card's playback elements `card.playback_mixer` sets: on the
/// Flex, the two `PCM Playback Volume` controls with their switches.
pub(crate) const PLAYBACK_ELEMENT: &str = "PCM";

/// The card's [`PLAYBACK_ELEMENT`] elements set to `figures`, in index order,
/// and every playback switch of theirs on: `playback_mixer_set` on `lines`,
/// or `playback_failed`, reason `mixer`, and `Err` with that failure.
fn mixer_set<W: Write>(
    card: &CardInfo,
    figures: &[i64],
    lines: &mut CaptureLines<W>,
) -> Result<(), Failure> {
    let asked = Asked {
        name: PLAYBACK_ELEMENT,
        figures,
    };
    let set = u32::try_from(card.index)
        .map_err(|_| MixerError::Open {
            device: format!("hw:{}", card.index),
            detail: "the card's index is negative".to_owned(),
        })
        .and_then(|index| alsa_mixer::set(index, &asked));
    match set {
        Ok(set) => {
            playback_lines::mixer_set(lines.lines(), PLAYBACK_ELEMENT, &set, clock_pair());
            Ok(())
        }
        Err(e) => Err(playback_failed(lines, PlaybackFail::Mixer, &e)),
    }
}

/// `playback_failed` before the capture, for `reason` and `error`, and that
/// failure.
fn playback_failed<W: Write>(
    lines: &mut CaptureLines<W>,
    reason: PlaybackFail,
    error: &dyn std::fmt::Display,
) -> Failure {
    let detail = error.to_string();
    playback_lines::failed(lines.lines(), reason, &detail, None, clock_pair());
    Failure::Playback { reason, detail }
}

/// What the session holds between the card's opening and the capture.
struct Held<'a> {
    session: &'a Session<'a>,
    device: &'a UsbDevice,
    record_dir: RecordDir,
    epoch: EpochId,
    timebase: Timebase,
    playback: Option<Playback>,
}

/// The record's timebase: `record`'s stream key and clock identity, the epoch
/// `epoch_id` first seen at `first_seen`'s `CLOCK_REALTIME` reading, and the
/// boot `host_boot_id`. `first_seen`'s monotonic reading is not used.
fn timebase(
    record: &RecordArgs,
    epoch_id: u64,
    first_seen: ClockPair,
    host_boot_id: String,
) -> Timebase {
    Timebase {
        stream_key: record.stream_key,
        clock_id: record.clock_id,
        epoch: Epoch::new(epoch_id, first_seen.wall_us),
        host_boot_id,
    }
}

/// The capture, recorded in `held`'s directory: the device's state read
/// once, the recording assembled with it, `device_control` and `held`'s
/// timebase, its series opened, each deletion that makes as `capture_pruned`, then
/// [`begun`]. Returns how the capture ended; a recording refused is
/// `capture_failed` before the stream starts.
fn captured<'s, W, B, K, A, F>(
    held: Held<'_>,
    device_control: DeviceControl,
    capture: &mut Capture<'s>,
    levels: &mut [ChannelLevel],
    lines: &mut CaptureLines<W>,
    open: F,
) -> Ended
where
    W: Write,
    B: Beside,
    K: Consumer,
    A: Announce,
    F: FnOnce(Opening<'_>) -> Result<Running<B, K, A>, String>,
{
    let session = held.session;
    let card = capture
        .opened()
        .card
        .as_ref()
        .expect("a capture opened by card name records its card");
    let reading = xvf_device_state::read_device(
        card.index,
        Path::new(SYS),
        |device| xvf3800_usb::open_reader(device, Path::new(DEV_BUS_USB)),
        clock_pair,
        session.stop,
        xvf3800_usb::ReadError::interrupted,
    );
    note_reading(session.program, &reading.state);
    let recording = match recording(
        session.args,
        session.program,
        card,
        capture.opened(),
        held.device,
        reading,
        device_control,
        capture_recorder::record_id(),
        held.timebase,
    ) {
        Ok(recording) => recording,
        Err(detail) => return Ended::on(failed_as(lines, FailReason::Open, detail, None)),
    };
    match open_record(
        held.record_dir,
        session.args.record.limits,
        recording,
        capture_recorder::STOP_BOUND,
        lines,
    ) {
        Ok(record) => begun(
            capture,
            levels,
            session.stop,
            lines,
            record,
            held.epoch,
            held.playback,
            open,
        ),
        Err(failure) => Ended::on(failure),
    }
}

/// `open` handed what is known of the session in `epoch` with `record`'s
/// series open and `playback`, then [`run`] with what it returns. An `Err`
/// from `open` is `capture_failed`, reason `open`, with its text, before
/// the stream starts, and leaves the series' first file empty in its
/// directory.
#[allow(clippy::too_many_arguments)]
fn begun<'s, C, W, B, K, A, F>(
    capture: &mut C,
    levels: &mut [ChannelLevel],
    stop: &AtomicBool,
    lines: &mut CaptureLines<W>,
    record: Record<RecordDir>,
    epoch: EpochId,
    playback: Option<Playback>,
    open: F,
) -> Ended
where
    C: Stream<'s>,
    W: Write,
    B: Beside,
    K: Consumer,
    A: Announce,
    F: FnOnce(Opening<'_>) -> Result<Running<B, K, A>, String>,
{
    let series = &record.series;
    let recording = series.recording();
    let opening = Opening {
        epoch,
        timebase: &recording.timebase,
        record_id: &recording.record_id,
        run: series.run(),
        dir: series.dir().path(),
        granted: capture.opened(),
        playback,
        device_state: recording.device_state.as_ref(),
    };
    let Running { mut beside, front } = match open(opening) {
        Ok(running) => running,
        Err(detail) => return Ended::on(failed_as(lines, FailReason::Open, detail, None)),
    };
    run(capture, levels, stop, lines, record, beside.as_mut(), front)
}

/// A device state that could not be read, or whose read was cut short: one
/// line of prose on stderr under `program`. The capture goes on either way.
fn note_reading(program: &str, state: &DeviceState) {
    if let Some(line) = reading_note(state) {
        note(program, format_args!("{line}"));
    }
}

/// The line [`note_reading`] writes for `state`, or `None` when it writes none.
fn reading_note(state: &DeviceState) -> Option<String> {
    state_not_read(state)
        .map(|failure| format!("{failure}; the capture goes on and its record says so"))
}

/// What failed of the device's state read, for a state that could not be
/// read or whose read was cut short, with the reader's detail; `None` for a
/// state read whole or not attempted.
pub fn state_not_read(state: &DeviceState) -> Option<String> {
    match state {
        DeviceState::Unavailable { detail, .. } => {
            Some(format!("the device's state could not be read: {detail}"))
        }
        DeviceState::CutShort { detail, .. } => {
            Some(format!("the device's state read was cut short: {detail}"))
        }
        DeviceState::NotAttempted { .. } | DeviceState::Read { .. } => None,
    }
}

/// `routing_refused` on `lines`, and that failure: the session does not
/// capture.
fn refused<W: Write>(
    lines: &mut CaptureLines<W>,
    reason: RefuseReason,
    detail: &dyn std::fmt::Display,
) -> Failure {
    let detail = detail.to_string();
    route_lines::refused(lines.lines(), reason, &detail);
    Failure::Routing { reason, detail }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recording::tests::{ID, args, card, location, reading, timebase as header, usb};
    use crate::run::Halt;
    use block_relay::Handed;
    use capture_recorder::STOP_BOUND;
    use event_lines::Lines;
    use frame_log::{CutShortWhy, NotAttemptedWhy, UnavailableWhy};

    /// Beside the capture: nothing.
    struct Idle;

    impl Beside for Idle {
        fn step<W: Write>(&mut self, _: u64, _: &mut Lines<W>) -> Result<(), Halt> {
            Ok(())
        }
        fn stop<W: Write>(&mut self, _: u64, _: &mut Lines<W>) -> Result<(), Halt> {
            Ok(())
        }
    }

    /// Behind the capture: never started.
    struct Unstarted;

    impl Consumer for Unstarted {
        type Error = String;
        fn handed(&mut self, _: Handed<'_>) -> Result<(), String> {
            unreachable!("no relay is started")
        }
        fn spent(&mut self, _: u64, _: u64) {}
        fn finish(&mut self) -> Result<(), String> {
            unreachable!("no relay is started")
        }
    }

    struct Unannounced;

    impl Announce for Unannounced {
        fn started<W: Write>(&self, _: usize, _: &mut Lines<W>) {}
    }

    type Nothing = Running<Idle, Unstarted, Unannounced>;

    /// What an opening was handed, owned.
    #[derive(Debug, PartialEq)]
    struct Seen {
        epoch: EpochId,
        timebase: Timebase,
        record_id: String,
        run: u32,
        dir: PathBuf,
        device: String,
        playback: bool,
    }

    impl Seen {
        fn of(opening: &Opening<'_>) -> Seen {
            Seen {
                epoch: opening.epoch,
                timebase: opening.timebase.clone(),
                record_id: opening.record_id.to_owned(),
                run: opening.run,
                dir: opening.dir.to_owned(),
                device: opening.granted.device.clone(),
                playback: opening.playback.is_some(),
            }
        }
    }

    const EPOCH: EpochId = EpochId(0x0123_4567_89ab_cdef);

    /// A capture of `args()` on `null`, its series opened in `dir`, told
    /// to stop before its loop, through [`begun`] with `open`: how it
    /// ended, the lines, and what `open` was handed.
    fn begun_on_null(
        dir: &Path,
        open: impl FnOnce(Opening<'_>) -> Result<Nothing, String>,
    ) -> (Ended, Vec<serde_json::Value>, Seen) {
        let args = args();
        let stop = AtomicBool::new(true);
        let mut lines = CaptureLines::new(Lines::new("flex_card", Vec::new()));
        let mut levels = vec![ChannelLevel::default(); args.roles.len()];
        let mut capture = Capture::open_device("null", args.spec()).expect("null opens");
        let recording = recording(
            &args,
            "flex_card",
            &card(2),
            capture.opened(),
            &usb(Some("S1")),
            reading(Some(location())),
            DeviceControl { performed: false },
            ID.to_owned(),
            header(),
        )
        .unwrap();
        let record_dir = RecordDir::open(dir).expect("a directory that takes a recording");
        let Ok(record) = open_record(
            record_dir,
            args.record.limits,
            recording,
            STOP_BOUND,
            &mut lines,
        ) else {
            panic!("an empty directory takes a series");
        };
        let mut seen = None;
        let ended = begun(
            &mut capture,
            &mut levels,
            &stop,
            &mut lines,
            record,
            EPOCH,
            None,
            |opening| {
                seen = Some(Seen::of(&opening));
                open(opening)
            },
        );
        let lines = recorded_series::parsed(&lines.into_inner());
        (ended, lines, seen.expect("the opening is called"))
    }

    fn expected_seen(dir: &Path) -> Seen {
        Seen {
            epoch: EPOCH,
            timebase: header(),
            record_id: ID.to_owned(),
            run: 1,
            dir: dir.to_owned(),
            device: "null".to_owned(),
            playback: false,
        }
    }

    #[test]
    fn an_opening_that_refuses_is_capture_failed_open_before_capture_started() {
        let dir = tempfile::tempdir().unwrap();
        let (ended, lines, seen) =
            begun_on_null(dir.path(), |_| Err("the process refused".to_owned()));
        assert_eq!(
            ended,
            Ended::on(Failure::Capture {
                reason: FailReason::Open,
                detail: "the process refused".to_owned(),
            })
        );
        assert_eq!(seen, expected_seen(dir.path()));
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0]["event"], "capture_failed");
        assert_eq!(lines[0]["reason"], "open");
        assert_eq!(lines[0]["detail"], "the process refused");
        assert!(lines[0]["at_frame"].is_null(), "{}", lines[0]);
        assert!(lines[0].get("record_id").is_none(), "{}", lines[0]);
        let entries: Vec<(String, u64)> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                let name = e.file_name().into_string().unwrap();
                (name, e.metadata().unwrap().len())
            })
            .collect();
        assert_eq!(entries, [(format!("0000000001-{ID}-0000000000.flog"), 0)]);
        let (_, _, again) = begun_on_null(dir.path(), |_| Err("refused again".to_owned()));
        assert_eq!(again.run, 2, "the file left holds its run");
    }

    #[test]
    fn an_opening_that_builds_runs_the_capture_with_what_it_built() {
        let dir = tempfile::tempdir().unwrap();
        let (ended, lines, seen) = begun_on_null(dir.path(), |_| {
            Ok(Running {
                beside: Some(Idle),
                front: None,
            })
        });
        assert_eq!(ended, Ended::default());
        assert_eq!(ended.status(), crate::STOPPED);
        assert_eq!(seen, expected_seen(dir.path()));
        let events: Vec<&str> = lines.iter().map(|l| l["event"].as_str().unwrap()).collect();
        assert_eq!(events, ["capture_started", "capture_stopped"]);
        assert_eq!(lines[0]["record_id"], ID);
        assert_eq!(lines[1]["record_id"], ID);
    }

    #[test]
    fn a_refusal_before_the_capture_is_the_failure_its_line_states() {
        let mut lines = CaptureLines::new(Lines::new("flex_card", Vec::new()));
        let routing = refused(&mut lines, RefuseReason::NotRoutable, &"not on USB");
        let playback = playback_failed(&mut lines, PlaybackFail::Mixer, &"read back 3");
        let lines = recorded_series::parsed(&lines.into_inner());
        assert_eq!(
            routing,
            Failure::Routing {
                reason: RefuseReason::NotRoutable,
                detail: "not on USB".to_owned(),
            }
        );
        assert_eq!(lines[0]["event"], "routing_refused");
        assert_eq!(lines[0]["detail"], "not on USB");
        assert_eq!(
            playback,
            Failure::Playback {
                reason: PlaybackFail::Mixer,
                detail: "read back 3".to_owned(),
            }
        );
        assert_eq!(lines[1]["event"], "playback_failed");
        assert_eq!(lines[1]["reason"], "mixer");
        assert_eq!(lines[1]["detail"], "read back 3");
    }

    #[test]
    fn a_routing_refused_and_not_put_back_is_two_failures_in_that_order() {
        let refusal = |not_restored: Option<&str>| route_lines::Refused {
            reason: RefuseReason::Write,
            detail: "did not take".to_owned(),
            not_restored: not_restored.map(str::to_owned),
        };
        let routing = Failure::Routing {
            reason: RefuseReason::Write,
            detail: "did not take".to_owned(),
        };
        assert_eq!(refusal_ended(refusal(None)), Ended::on(routing.clone()));
        assert_eq!(
            refusal_ended(refusal(Some("ROUTING NOT RESTORED: gone"))),
            Ended {
                failures: vec![
                    routing,
                    Failure::RoutingNotRestored {
                        detail: "ROUTING NOT RESTORED: gone".to_owned(),
                    },
                ],
            }
        );
    }

    #[test]
    fn the_timebase_takes_each_identity_from_its_own_key_and_the_wall_reading() {
        let record = args().record;
        let first_seen = ClockPair {
            mono_us: 11,
            wall_us: 1_794_000_000_000_000,
        };
        let boot = "5f4c3887-6e7d-4daf-aa85-8b3d3ff103a7";
        let timebase = timebase(&record, 0x0123_4567_89ab_cdef, first_seen, boot.to_owned());
        assert_eq!(
            timebase,
            Timebase {
                stream_key: 7,
                clock_id: 3,
                epoch: Epoch::new(0x0123_4567_89ab_cdef, 1_794_000_000_000_000),
                host_boot_id: boot.to_owned(),
            }
        );
    }

    #[test]
    fn a_state_unread_or_cut_short_is_noted_and_any_other_is_not() {
        let unavailable = DeviceState::Unavailable {
            why: UnavailableWhy::Open,
            detail: "permission denied".to_owned(),
            kind: Some("xvf3800".to_owned()),
            begun_mono_us: None,
            wall_us: None,
        };
        assert_eq!(
            reading_note(&unavailable).as_deref(),
            Some(
                "the device's state could not be read: permission denied; \
                 the capture goes on and its record says so"
            )
        );
        let cut_short = DeviceState::CutShort {
            why: CutShortWhy::Stopped,
            at: "audio_mgr_op_l".to_owned(),
            detail: "scripted".to_owned(),
            kind: "xvf3800".to_owned(),
            begun_mono_us: 10,
            ended_mono_us: 2_000_020,
            wall_us: 1_794_000_000_000_010,
            registers: Default::default(),
        };
        assert_eq!(
            reading_note(&cut_short).as_deref(),
            Some(
                "the device's state read was cut short: scripted; \
                 the capture goes on and its record says so"
            )
        );
        let read = DeviceState::Read {
            kind: "xvf3800".to_owned(),
            begun_mono_us: 10,
            ended_mono_us: 50,
            wall_us: 1_794_000_000_000_010,
            registers: Default::default(),
        };
        assert_eq!(reading_note(&read), None);
        let not_attempted = DeviceState::NotAttempted {
            why: NotAttemptedWhy::NotUsb,
            detail: "card 2's device is not on USB".to_owned(),
        };
        assert_eq!(reading_note(&not_attempted), None);

        assert_eq!(
            state_not_read(&unavailable).as_deref(),
            Some("the device's state could not be read: permission denied")
        );
        assert_eq!(
            state_not_read(&cut_short).as_deref(),
            Some("the device's state read was cut short: scripted")
        );
        assert_eq!(state_not_read(&read), None);
        assert_eq!(state_not_read(&not_attempted), None);
    }
}
