//! The playback path: a playback stream opened non-blocking at a rate and a
//! channel count, written through [`FramesOut`]. No call waits for the device
//! except [`Playback::wait`]. Nothing here names an `alsa` type.
//!
//! A stream is idle when it has been opened and never written, drained to
//! [`Drained::Idle`], or stopped: it is prepared and not running. An idle
//! stream is left alone; the next write starts it. A running stream given
//! nothing for longer than it has queued runs empty, the device stops it, and
//! the next write recovers it and returns [`PlaybackFault::Underrun`], so a
//! caller with no more frames for now ends the run with a drain or a stop.
//!
//! The end of a drain is read from the stream's state, never from what ALSA's
//! drain returns: on a non-blocking `hw:` device that returns `EAGAIN`
//! whether the drain is finished or not. Nothing is written while a drain is
//! under way; the device refuses a write to a draining stream. What plays
//! between the last frame and the end of its period is alsa-lib's: from
//! version 1.2.8 its drain fills that stretch with silence, and with an older
//! one up to a period of what the buffer held before may be heard.
//!
//! A stream that makes no progress for [`STALL_TIMEOUTS`] × [`WAIT_TIMEOUT`],
//! the capture's stall bound, is dead: a write that has found no room on every
//! call since then, or a drain that has not finished, is
//! [`PlaybackFault::Fatal`]. A running stream that is fed empties its 80 ms
//! buffer well within that bound; one that is not fed underruns.
//!
//! **Clocks.** A playback stream is on the playback device's clock, a clock
//! of its own even on the capture's card. Opening the device starts no count:
//! the stream is prepared and not running, and the first write to an idle
//! stream that takes frames starts it. A recovery, in a write or in
//! [`Playback::wait`], takes no frames and leaves the stream prepared and not
//! running; the next write that takes frames starts it. Each start is a new
//! epoch of the playback clock, with no identity: nothing numbers
//! the playback clock's frames and nothing mints or reads an epoch of it. The
//! stall bound is measured on this host's `CLOCK_MONOTONIC`. A rate is
//! nominal, and the 80 ms and 20 ms are at it.

use std::fmt;
use std::time::{Duration, Instant};

use alsa::pcm::State;
use alsa::{Direction, PCM};
use audio_input::SampleFormat;
use audio_output::{Drained, FramesOut, PlaybackFault};

use crate::{
    CardInfo, Opened, PcmParams, RecoveryBudget, Refused, Retry, STALL_TIMEOUTS, SelectError,
    StreamGranted, WAIT_TIMEOUT, alsa_format, card_named, demanded_period, open_exact,
};

/// Periods in a playback stream's buffer: 80 ms at a 20 ms period.
pub const PLAYBACK_BUFFER_PERIODS: u32 = 4;

/// The format of a playback stream's samples. Fixed by the `i16` that
/// [`FramesOut`] takes and [`Device::writei`] writes, not a setting.
const PLAYBACK_FORMAT: SampleFormat = SampleFormat::S16Le;
const _: () = assert!(
    matches!(PLAYBACK_FORMAT, SampleFormat::S16Le),
    "playback writes i16"
);

/// How long a stream may make no progress before it is dead.
const STALL: Duration =
    Duration::from_millis(WAIT_TIMEOUT.as_millis() as u64 * STALL_TIMEOUTS as u64);

/// The stream a playback is opened at. Its samples are S16_LE. `rate_hz` is
/// the nominal rate asked of the playback device's clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlaybackSpec {
    pub rate_hz: u32,
    pub channels: u32,
}

/// Why a playback stream could not be opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlaybackOpenError {
    /// The card list could not be read.
    Enumerate { detail: String },
    /// No single card answers to the name asked for.
    Select(SelectError),
    /// The device node would not open.
    Open { device: String, detail: String },
    /// The device refused the parameters, or granted others. `detail` names the
    /// device, what was demanded and what the device advertises.
    Params { device: String, detail: String },
}

impl fmt::Display for PlaybackOpenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Enumerate { detail } => write!(f, "cannot enumerate sound cards: {detail}"),
            Self::Select(e) => write!(f, "{e}"),
            Self::Open { device, detail } => write!(f, "cannot open {device}: {detail}"),
            Self::Params { detail, .. } => write!(f, "{detail}"),
        }
    }
}

impl std::error::Error for PlaybackOpenError {}

impl From<Refused> for PlaybackOpenError {
    fn from(refused: Refused) -> Self {
        match refused {
            Refused::Enumerate(detail) => Self::Enumerate { detail },
            Refused::Select(e) => Self::Select(e),
            Refused::Open { device, detail } => Self::Open { device, detail },
            Refused::Params { device, detail } => Self::Params { device, detail },
        }
    }
}

/// What is demanded of `device` for `spec`: its rate and channels, S16_LE, a
/// period of [`period_frames`](crate::period_frames) and
/// [`PLAYBACK_BUFFER_PERIODS`] periods.
fn wanted(device: &str, spec: PlaybackSpec) -> Result<PcmParams, PlaybackOpenError> {
    if spec.channels == 0 {
        return Err(PlaybackOpenError::Params {
            device: device.to_string(),
            detail: format!("{device}: a stream of no channels"),
        });
    }
    let period = demanded_period(device, spec.rate_hz)?;
    Ok(PcmParams {
        rate_hz: spec.rate_hz,
        channels: spec.channels,
        format: alsa_format(PLAYBACK_FORMAT),
        period_frames: i64::from(period),
        periods: PLAYBACK_BUFFER_PERIODS,
    })
}

/// A playback stream, opened non-blocking, on the playback device's clock;
/// its epochs are as the module documentation states. Its writes take frames
/// with no index.
pub struct Playback {
    opened: Opened,
    out: PcmOut<PCM>,
}

impl Playback {
    /// Find the one card whose name contains `needle` and open its `hw:` device
    /// for playback at `spec`.
    pub fn open_card(needle: &str, spec: PlaybackSpec) -> Result<Self, PlaybackOpenError> {
        let card = card_named(needle)?;
        Self::open(&card.hw_device(), Some(card), spec)
    }

    /// Open the PCM ALSA names `device` for playback at `spec`.
    pub fn open_device(device: &str, spec: PlaybackSpec) -> Result<Self, PlaybackOpenError> {
        Self::open(device, None, spec)
    }

    /// Demand [`wanted`] and refuse unless what the device grants is the rate,
    /// channels and format demanded. A name holding a NUL byte is refused as
    /// `Open` before ALSA is called.
    fn open(
        device: &str,
        card: Option<CardInfo>,
        spec: PlaybackSpec,
    ) -> Result<Self, PlaybackOpenError> {
        let wanted = wanted(device, spec)?;
        let (pcm, g) = open_exact(device, Direction::Playback, true, &wanted)?;
        let granted = StreamGranted::read_back(&g, PLAYBACK_FORMAT);
        Ok(Self {
            opened: Opened {
                card,
                device: device.to_string(),
                granted,
            },
            out: PcmOut::new(pcm, g.channels as usize),
        })
    }

    /// What was opened and what it was granted.
    pub fn opened(&self) -> &Opened {
        &self.opened
    }

    /// Wait at most `timeout` for the device to have room for a period; `true`
    /// when it has. A failure is recovered and reported as a write's is. For a
    /// caller that gives playback its own thread.
    pub fn wait(&mut self, timeout: Duration) -> Result<bool, PlaybackFault> {
        self.out.wait(timeout)
    }

    /// Recoveries since the stream opened. After each one the playback
    /// clock's count starts anew, so this counts new epochs begun by a
    /// recovery and no break. It is not a count of every epoch: a start after
    /// a drain or a stop is no recovery.
    pub fn recoveries(&self) -> u64 {
        self.out.budget.recoveries()
    }
}

impl FramesOut for Playback {
    fn write_frames(&mut self, samples: &[i16]) -> Result<usize, PlaybackFault> {
        self.out.write_frames(samples)
    }

    fn drain(&mut self) -> Result<Drained, PlaybackFault> {
        self.out.drain()
    }

    fn stop(&mut self) -> Result<(), PlaybackFault> {
        self.out.stop()
    }
}

/// The calls the playback path makes on its PCM: the private seam its
/// mapping to [`FramesOut`] is written over.
trait Device {
    /// One interleaved write; the frames taken.
    fn writei(&self, samples: &[i16]) -> alsa::Result<usize>;
    fn wait(&self, timeout_ms: u32) -> alsa::Result<bool>;
    fn state(&self) -> State;
    fn drain(&self) -> alsa::Result<()>;
    fn prepare(&self) -> alsa::Result<()>;
    fn drop(&self) -> alsa::Result<()>;
    /// ALSA's recovery from the failure `e`.
    fn recover(&self, e: alsa::Error) -> alsa::Result<()>;
    /// The monotonic clock the stall bound is measured on.
    fn now(&self) -> Instant;
}

impl Device for PCM {
    fn writei(&self, samples: &[i16]) -> alsa::Result<usize> {
        // SAFETY: a playback PCM is opened only through `Playback::open`, which
        // refuses one granted any format but `PLAYBACK_FORMAT`; the assertion
        // beside that constant holds it to S16_LE, the format of `i16`.
        unsafe { self.io_unchecked::<i16>() }.writei(samples)
    }

    fn wait(&self, timeout_ms: u32) -> alsa::Result<bool> {
        PCM::wait(self, Some(timeout_ms))
    }

    fn state(&self) -> State {
        PCM::state(self)
    }

    fn drain(&self) -> alsa::Result<()> {
        PCM::drain(self)
    }

    fn prepare(&self) -> alsa::Result<()> {
        PCM::prepare(self)
    }

    fn drop(&self) -> alsa::Result<()> {
        PCM::drop(self)
    }

    fn recover(&self, e: alsa::Error) -> alsa::Result<()> {
        self.try_recover(e, true)
    }

    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// A device's results as [`FramesOut`]'s, with the recovery budget and the
/// stall bound.
struct PcmOut<D> {
    device: D,
    channels: usize,
    budget: RecoveryBudget,
    /// The first of the calls in a row that saw no progress, if the last call
    /// saw none.
    stalled_since: Option<Instant>,
}

impl<D: Device> PcmOut<D> {
    fn new(device: D, channels: usize) -> Self {
        Self {
            device,
            channels,
            budget: RecoveryBudget::new(),
            stalled_since: None,
        }
    }

    /// A call that saw no progress: `Fatal` once [`STALL`] has passed since
    /// the first of them in a row. `stalled` says what the stream has not done.
    fn no_progress(&mut self, stalled: &str) -> Result<(), PlaybackFault> {
        let now = self.device.now();
        let since = *self.stalled_since.get_or_insert(now);
        let waited = now.saturating_duration_since(since);
        if waited >= STALL {
            return Err(PlaybackFault::Fatal(format!(
                "the stream has {stalled} for {} ms",
                waited.as_millis()
            )));
        }
        Ok(())
    }

    /// Charge a failure and recover. `None` is a signal interruption, which
    /// the caller reissues; past the budget, or a recovery that fails, is
    /// `Fatal`.
    fn fail(&mut self, e: alsa::Error) -> Result<Option<PlaybackFault>, PlaybackFault> {
        let device = &self.device;
        match self
            .budget
            .recover_with("playback", e, |e| device.recover(e))
            .map_err(PlaybackFault::Fatal)?
        {
            Retry::Interrupted => Ok(None),
            Retry::Recovered => Ok(Some(PlaybackFault::Underrun)),
        }
    }

    fn wait(&mut self, timeout: Duration) -> Result<bool, PlaybackFault> {
        let ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
        match self.device.wait(ms) {
            Ok(room) => Ok(room),
            Err(e) => match self.fail(e)? {
                None => Ok(false),
                Some(fault) => Err(fault),
            },
        }
    }

    /// One drain call by the state read; the state is the only state the
    /// drain has.
    fn drain_step(&mut self) -> Result<Drained, PlaybackFault> {
        match self.device.state() {
            State::Draining => Ok(Drained::Playing),
            State::Setup => self
                .device
                .prepare()
                .map(|()| Drained::Idle)
                .map_err(|e| PlaybackFault::Fatal(format!("the stream would not prepare: {e}"))),
            State::Prepared | State::Running | State::XRun => match self.device.drain() {
                Ok(()) => Ok(Drained::Playing),
                Err(e) if e.errno() == libc::EAGAIN => Ok(Drained::Playing),
                Err(e) => Err(PlaybackFault::Fatal(format!(
                    "the stream would not drain: {e}"
                ))),
            },
            other => Err(PlaybackFault::Fatal(format!(
                "the stream is {other:?} at drain"
            ))),
        }
    }
}

impl<D: Device> FramesOut for PcmOut<D> {
    /// `EAGAIN`, a device with no room, takes nothing and is not a failure
    /// until the device has taken nothing for [`STALL`].
    fn write_frames(&mut self, samples: &[i16]) -> Result<usize, PlaybackFault> {
        if !samples.len().is_multiple_of(self.channels) {
            return Err(PlaybackFault::Fatal(format!(
                "{} samples are not a whole number of {}-channel frames",
                samples.len(),
                self.channels
            )));
        }
        loop {
            match self.device.writei(samples) {
                Ok(0) => break,
                Ok(frames) => {
                    self.budget.note_success();
                    self.stalled_since = None;
                    return Ok(frames);
                }
                Err(e) if e.errno() == libc::EAGAIN => break,
                Err(e) => {
                    if let Some(fault) = self.fail(e)? {
                        self.stalled_since = None;
                        return Err(fault);
                    }
                }
            }
        }
        self.no_progress("taken no frames")?;
        Ok(0)
    }

    /// Reads the stream's state and acts on it. An underrun found at drain
    /// time is a finished play, not a recovery. A drain still `Playing`
    /// [`STALL`] after the first call in a row that was is `Fatal`.
    fn drain(&mut self) -> Result<Drained, PlaybackFault> {
        match self.drain_step()? {
            Drained::Playing => {
                self.no_progress("not finished draining")?;
                Ok(Drained::Playing)
            }
            Drained::Idle => {
                self.stalled_since = None;
                Ok(Drained::Idle)
            }
        }
    }

    fn stop(&mut self) -> Result<(), PlaybackFault> {
        self.stalled_since = None;
        self.device
            .drop()
            .map_err(|e| PlaybackFault::Fatal(format!("the stream would not stop: {e}")))?;
        self.device
            .prepare()
            .map_err(|e| PlaybackFault::Fatal(format!("the stream would not prepare: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, OnceCell, RefCell};
    use std::collections::VecDeque;

    use audio_output::Play;

    use super::*;
    use crate::{PcmError, open_pcm};

    const STEREO_16K: PlaybackSpec = PlaybackSpec {
        rate_hz: 16_000,
        channels: 2,
    };

    // ── On the `null` device ─────────────────────────────────────────────────

    fn null() -> Playback {
        Playback::open_device("null", STEREO_16K)
            .expect("the ALSA configuration in force must define the `null` PCM for playback")
    }

    #[test]
    fn null_opens_for_playback_non_blocking_and_grants_what_was_demanded() {
        let playback = null();
        assert_eq!(
            playback.opened(),
            &Opened {
                card: None,
                device: "null".to_string(),
                granted: StreamGranted {
                    rate_hz: 16_000,
                    channels: 2,
                    format: SampleFormat::S16Le,
                    period_frames: 320,
                    buffer_frames: 320 * PLAYBACK_BUFFER_PERIODS,
                },
            }
        );
        assert_eq!(playback.out.device.state(), State::Prepared);
    }

    #[test]
    fn the_wanted_playback_parameters_are_the_boards_own() {
        assert_eq!(
            wanted("hw:2,0", STEREO_16K).expect("wanted").to_string(),
            "16000 Hz S16_LE 2 ch, period 320 frames × 4"
        );
    }

    #[test]
    fn a_write_on_null_is_taken_in_whole_frames_and_counted() {
        let mut playback = null();
        let samples = vec![0i16; 2 * 100];
        let taken = playback.write_frames(&samples).expect("write");
        assert!(taken > 0 && taken <= 100, "{taken}");
        assert_eq!(playback.recoveries(), 0);
    }

    #[test]
    fn a_partial_frame_is_refused_as_fatal() {
        let mut playback = null();
        assert!(matches!(
            playback.write_frames(&[1, 2, 3]),
            Err(PlaybackFault::Fatal(_))
        ));
    }

    #[test]
    fn wait_on_null_reports_room_on_an_idle_stream() {
        let mut playback = null();
        assert_eq!(playback.wait(Duration::from_millis(100)), Ok(true));
    }

    /// Drain until idle, at most `calls` calls; how many it took.
    fn drain_to_idle(playback: &mut Playback, calls: usize) -> usize {
        for call in 1..=calls {
            if playback.drain().expect("drain") == Drained::Idle {
                return call;
            }
        }
        panic!("not idle after {calls} drains");
    }

    #[test]
    fn a_drain_on_null_reaches_idle_and_the_stream_takes_frames_after() {
        let mut playback = null();
        let samples = vec![0i16; 2 * 100];
        assert!(
            drain_to_idle(&mut playback, 2) <= 2,
            "a never-written stream"
        );
        assert!(playback.write_frames(&samples).expect("write") > 0);
        assert!(drain_to_idle(&mut playback, 2) <= 2, "after a write");
        assert_eq!(playback.out.device.state(), State::Prepared);
        assert!(
            playback.write_frames(&samples).expect("write") > 0,
            "the stream is idle, not dead"
        );
        playback.stop().expect("stop");
        assert_eq!(playback.out.device.state(), State::Prepared);
        assert!(playback.write_frames(&samples).expect("write") > 0);
        assert_eq!(playback.recoveries(), 0);
    }

    #[test]
    fn a_play_on_null_ends() {
        let mut playback = null();
        let samples = vec![0i16; 2 * 1000];
        let mut play = Play::new(&samples, 2).expect("play");
        for _ in 0..100 {
            if play.turn(&mut playback).expect("turn") == audio_output::PlayTurn::Ended {
                assert_eq!(play.frames_taken(), 1000);
                return;
            }
        }
        panic!("the play did not end");
    }

    #[test]
    fn open_card_with_a_name_no_card_has_is_no_match() {
        match Playback::open_card("no card is called this", STEREO_16K) {
            Err(PlaybackOpenError::Select(SelectError::NoMatch { needle, .. })) => {
                assert_eq!(needle, "no card is called this");
            }
            Err(other) => panic!("expected Select(NoMatch), got {other:?}"),
            Ok(_) => panic!("a card that is not there was opened"),
        }
    }

    #[test]
    fn a_device_name_holding_a_nul_byte_is_refused() {
        let params = wanted("null", STEREO_16K).expect("wanted");
        for direction in [Direction::Playback, Direction::Capture] {
            match open_pcm("nu\0ll", direction, false, &params) {
                Err(PcmError::Name { device }) => assert_eq!(device, "nu\0ll"),
                Err(other) => panic!("expected Name, got {other:?}"),
                Ok(_) => panic!("a name holding a NUL byte was opened"),
            }
        }
        match Playback::open_device("nu\0ll", STEREO_16K) {
            Err(PlaybackOpenError::Open { device, detail }) => {
                assert_eq!(device, "nu\0ll");
                assert!(detail.contains("NUL"), "{detail}");
            }
            Err(other) => panic!("expected Open, got {other:?}"),
            Ok(_) => panic!("a name holding a NUL byte was opened"),
        }
    }

    #[test]
    fn a_stream_of_no_channels_or_no_period_is_refused_as_parameters() {
        for spec in [
            PlaybackSpec {
                rate_hz: 16_000,
                channels: 0,
            },
            PlaybackSpec {
                rate_hz: 49,
                channels: 2,
            },
        ] {
            match Playback::open_device("null", spec) {
                Err(PlaybackOpenError::Params { device, .. }) => assert_eq!(device, "null"),
                Err(other) => panic!("expected Params, got {other:?}"),
                Ok(_) => panic!("{spec:?} was opened"),
            }
        }
    }

    // ── On a scripted device ─────────────────────────────────────────────────

    /// What a write answers.
    enum W {
        Took(usize),
        Fail(i32),
    }

    /// Answers each call from its script and records the calls made.
    #[derive(Default)]
    struct Scripted {
        writes: RefCell<VecDeque<W>>,
        /// What each `wait` answers: room or not, or a failure's errno.
        waits: RefCell<VecDeque<Result<bool, i32>>>,
        states: RefCell<VecDeque<State>>,
        /// What `drain` answers: `None` is success, `Some(errno)` a failure.
        drain_errno: Option<i32>,
        prepare_errno: Option<i32>,
        drop_errno: Option<i32>,
        recover_errno: Option<i32>,
        write_calls: Cell<usize>,
        drain_calls: Cell<usize>,
        prepare_calls: Cell<usize>,
        drop_calls: Cell<usize>,
        recover_calls: Cell<usize>,
        /// The timeout the last `wait` was given.
        waited_ms: Cell<Option<u32>>,
        /// The clock: its first reading, and how far it has been moved since.
        epoch: OnceCell<Instant>,
        advanced: Cell<Duration>,
    }

    impl Scripted {
        fn advance(&self, by: Duration) {
            self.advanced.set(self.advanced.get() + by);
        }
    }

    fn answer(func: &'static str, errno: Option<i32>) -> alsa::Result<()> {
        match errno {
            None => Ok(()),
            Some(errno) => Err(alsa::Error::new(func, errno)),
        }
    }

    fn bump(c: &Cell<usize>) {
        c.set(c.get() + 1);
    }

    impl Device for Scripted {
        fn writei(&self, samples: &[i16]) -> alsa::Result<usize> {
            bump(&self.write_calls);
            match self
                .writes
                .borrow_mut()
                .pop_front()
                .expect("wrote past the script")
            {
                W::Took(n) => Ok(n.min(samples.len() / 2)),
                W::Fail(errno) => Err(alsa::Error::new("snd_pcm_writei", errno)),
            }
        }

        fn wait(&self, timeout_ms: u32) -> alsa::Result<bool> {
            self.waited_ms.set(Some(timeout_ms));
            self.waits
                .borrow_mut()
                .pop_front()
                .expect("waited past the script")
                .map_err(|errno| alsa::Error::new("snd_pcm_wait", errno))
        }

        fn state(&self) -> State {
            self.states
                .borrow_mut()
                .pop_front()
                .expect("read the state past the script")
        }

        fn drain(&self) -> alsa::Result<()> {
            bump(&self.drain_calls);
            answer("snd_pcm_drain", self.drain_errno)
        }

        fn prepare(&self) -> alsa::Result<()> {
            bump(&self.prepare_calls);
            answer("snd_pcm_prepare", self.prepare_errno)
        }

        fn drop(&self) -> alsa::Result<()> {
            bump(&self.drop_calls);
            answer("snd_pcm_drop", self.drop_errno)
        }

        fn recover(&self, _e: alsa::Error) -> alsa::Result<()> {
            bump(&self.recover_calls);
            answer("snd_pcm_recover", self.recover_errno)
        }

        fn now(&self) -> Instant {
            *self.epoch.get_or_init(Instant::now) + self.advanced.get()
        }
    }

    fn scripted(device: Scripted) -> PcmOut<Scripted> {
        PcmOut::new(device, 2)
    }

    fn writes(script: impl IntoIterator<Item = W>) -> Scripted {
        Scripted {
            writes: RefCell::new(script.into_iter().collect()),
            ..Scripted::default()
        }
    }

    fn states(script: impl IntoIterator<Item = State>) -> Scripted {
        Scripted {
            states: RefCell::new(script.into_iter().collect()),
            ..Scripted::default()
        }
    }

    const FRAMES: [i16; 20] = [0; 20];

    #[test]
    fn a_short_write_returns_the_frames_taken_and_eagain_takes_none() {
        let mut out = scripted(writes([W::Took(3), W::Fail(libc::EAGAIN)]));
        assert_eq!(out.write_frames(&FRAMES), Ok(3));
        assert_eq!(out.write_frames(&FRAMES), Ok(0));
        assert_eq!(out.budget.recoveries(), 0);
        assert_eq!(out.device.recover_calls.get(), 0, "no recovery attempted");
    }

    #[test]
    fn a_recovered_failure_is_an_underrun_and_an_interruption_is_reissued() {
        let mut out = scripted(writes([
            W::Fail(libc::EINTR),
            W::Took(10),
            W::Fail(libc::EPIPE),
        ]));
        assert_eq!(out.write_frames(&FRAMES), Ok(10));
        assert_eq!(
            out.device.write_calls.get(),
            2,
            "the interrupted write reissued"
        );
        assert_eq!(out.budget.recoveries(), 0, "an interruption is not counted");
        assert_eq!(out.write_frames(&FRAMES), Err(PlaybackFault::Underrun));
        assert_eq!(out.budget.recoveries(), 1);
        assert_eq!(out.device.recover_calls.get(), 1);
    }

    #[test]
    fn a_failure_past_the_budget_is_fatal_with_the_devices_reason() {
        let n = crate::MAX_CONSECUTIVE_RECOVERIES as usize + 1;
        let mut out = scripted(writes((0..n).map(|_| W::Fail(libc::EPIPE))));
        for _ in 1..n {
            assert_eq!(out.write_frames(&FRAMES), Err(PlaybackFault::Underrun));
        }
        match out.write_frames(&FRAMES) {
            Err(PlaybackFault::Fatal(why)) => {
                assert!(why.contains("snd_pcm_writei"), "{why}");
                assert!(why.contains("consecutive recoveries"), "{why}");
            }
            other => panic!("expected Fatal, got {other:?}"),
        }
    }

    #[test]
    fn a_recovery_that_fails_is_fatal() {
        let mut device = writes([W::Fail(libc::EIO)]);
        device.recover_errno = Some(libc::EIO);
        let mut out = scripted(device);
        match out.write_frames(&FRAMES) {
            Err(PlaybackFault::Fatal(why)) => assert!(why.contains("recovery failed"), "{why}"),
            other => panic!("expected Fatal, got {other:?}"),
        }
    }

    /// Three drains of the board's device: the state goes `Running`,
    /// `Draining`, `Setup`, and ALSA's drain answers `drain_errno`.
    fn the_boards_drain(drain_errno: Option<i32>) {
        let mut device = states([State::Running, State::Draining, State::Setup]);
        device.drain_errno = drain_errno;
        let mut out = scripted(device);
        let seen: Vec<_> = (0..3).map(|_| out.drain()).collect();
        assert_eq!(
            seen,
            [
                Ok(Drained::Playing),
                Ok(Drained::Playing),
                Ok(Drained::Idle)
            ]
        );
        assert_eq!(out.device.drain_calls.get(), 1);
        assert_eq!(out.device.prepare_calls.get(), 1);
        assert_eq!(out.device.recover_calls.get(), 0);
        assert_eq!(out.budget.recoveries(), 0);
    }

    #[test]
    fn a_drain_answering_eagain_every_time_ends_by_the_state() {
        the_boards_drain(Some(libc::EAGAIN));
    }

    #[test]
    fn a_drain_answering_success_ends_the_same_way() {
        the_boards_drain(None);
    }

    #[test]
    fn a_prepared_stream_never_written_drains_to_idle_on_the_second_call() {
        let mut out = scripted(states([State::Prepared, State::Setup]));
        assert_eq!(out.drain(), Ok(Drained::Playing));
        assert_eq!(out.drain(), Ok(Drained::Idle));
    }

    #[test]
    fn an_underrun_at_drain_time_is_a_finished_play_and_no_recovery() {
        let mut out = scripted(states([State::XRun, State::Setup]));
        assert_eq!(out.drain(), Ok(Drained::Playing));
        assert_eq!(out.drain(), Ok(Drained::Idle));
        assert_eq!(out.device.recover_calls.get(), 0);
        assert_eq!(out.budget.recoveries(), 0);
    }

    #[test]
    fn a_drain_or_prepare_that_fails_is_fatal_with_the_devices_text() {
        let mut device = states([State::Running]);
        device.drain_errno = Some(libc::EIO);
        match scripted(device).drain() {
            Err(PlaybackFault::Fatal(why)) => assert!(why.contains("snd_pcm_drain"), "{why}"),
            other => panic!("expected Fatal, got {other:?}"),
        }
        let mut device = states([State::Setup]);
        device.prepare_errno = Some(libc::EIO);
        match scripted(device).drain() {
            Err(PlaybackFault::Fatal(why)) => assert!(why.contains("snd_pcm_prepare"), "{why}"),
            other => panic!("expected Fatal, got {other:?}"),
        }
    }

    #[test]
    fn a_stream_in_any_other_state_is_fatal_at_drain_naming_it() {
        for state in [
            State::Open,
            State::Paused,
            State::Suspended,
            State::Disconnected,
        ] {
            let mut out = scripted(states([state]));
            match out.drain() {
                Err(PlaybackFault::Fatal(why)) => {
                    assert!(why.contains(&format!("{state:?}")), "{why}")
                }
                other => panic!("expected Fatal for {state:?}, got {other:?}"),
            }
            let d = &out.device;
            assert_eq!(
                d.drain_calls.get() + d.prepare_calls.get() + d.drop_calls.get(),
                0,
                "no call is made to the device in {state:?}"
            );
        }
    }

    #[test]
    fn stop_discards_and_prepares_and_a_failing_stop_is_fatal() {
        let mut out = scripted(Scripted::default());
        assert_eq!(out.stop(), Ok(()));
        assert_eq!(out.device.drop_calls.get(), 1);
        assert_eq!(out.device.prepare_calls.get(), 1);
        let device = Scripted {
            drop_errno: Some(libc::EIO),
            ..Scripted::default()
        };
        let mut out = scripted(device);
        match out.stop() {
            Err(PlaybackFault::Fatal(why)) => assert!(why.contains("snd_pcm_drop"), "{why}"),
            other => panic!("expected Fatal, got {other:?}"),
        }
        assert_eq!(out.device.prepare_calls.get(), 0);
        let device = Scripted {
            prepare_errno: Some(libc::EIO),
            ..Scripted::default()
        };
        let mut out = scripted(device);
        match out.stop() {
            Err(PlaybackFault::Fatal(why)) => {
                assert!(why.contains("would not prepare"), "{why}");
                assert!(why.contains("snd_pcm_prepare"), "{why}");
            }
            other => panic!("expected Fatal, got {other:?}"),
        }
        assert_eq!(out.device.drop_calls.get(), 1);
        assert_eq!(out.device.prepare_calls.get(), 1);
    }

    fn waits(script: impl IntoIterator<Item = Result<bool, i32>>) -> Scripted {
        Scripted {
            waits: RefCell::new(script.into_iter().collect()),
            ..Scripted::default()
        }
    }

    #[test]
    fn a_wait_reports_room_and_an_interrupted_wait_is_no_room_and_no_recovery() {
        let mut out = scripted(waits([Ok(true), Ok(false), Err(libc::EINTR)]));
        assert_eq!(out.wait(Duration::from_millis(100)), Ok(true));
        assert_eq!(out.device.waited_ms.get(), Some(100));
        assert_eq!(out.wait(Duration::from_millis(100)), Ok(false));
        assert_eq!(out.wait(Duration::from_millis(100)), Ok(false));
        assert_eq!(out.budget.recoveries(), 0);
        assert_eq!(out.device.recover_calls.get(), 0);
    }

    #[test]
    fn a_wait_longer_than_alsa_takes_is_clamped() {
        let mut out = scripted(waits([Ok(true)]));
        assert_eq!(out.wait(Duration::MAX), Ok(true));
        assert_eq!(out.device.waited_ms.get(), Some(u32::MAX));
    }

    #[test]
    fn a_failed_wait_is_recovered_as_an_underrun() {
        let mut out = scripted(waits([Err(libc::EPIPE)]));
        assert_eq!(
            out.wait(Duration::from_millis(100)),
            Err(PlaybackFault::Underrun)
        );
        assert_eq!(out.budget.recoveries(), 1);
        assert_eq!(out.device.recover_calls.get(), 1);
    }

    #[test]
    fn a_failed_wait_whose_recovery_fails_is_fatal() {
        let mut device = waits([Err(libc::EIO)]);
        device.recover_errno = Some(libc::EIO);
        match scripted(device).wait(Duration::from_millis(100)) {
            Err(PlaybackFault::Fatal(why)) => {
                assert!(why.contains("recovery failed"), "{why}");
                assert!(why.contains("snd_pcm_recover"), "{why}");
            }
            other => panic!("expected Fatal, got {other:?}"),
        }
    }

    #[test]
    fn waits_failing_past_the_budget_are_fatal() {
        let n = crate::MAX_CONSECUTIVE_RECOVERIES as usize + 1;
        let mut out = scripted(waits((0..n).map(|_| Err(libc::EPIPE))));
        for _ in 1..n {
            assert_eq!(
                out.wait(Duration::from_millis(100)),
                Err(PlaybackFault::Underrun)
            );
        }
        match out.wait(Duration::from_millis(100)) {
            Err(PlaybackFault::Fatal(why)) => {
                assert!(why.contains("consecutive recoveries"), "{why}")
            }
            other => panic!("expected Fatal, got {other:?}"),
        }
    }

    const JUST_SHORT: Duration = STALL.saturating_sub(Duration::from_millis(1));

    #[test]
    fn the_stall_bound_is_the_captures() {
        assert_eq!(STALL, Duration::from_secs(2));
    }

    #[test]
    fn a_stream_that_takes_nothing_for_the_stall_bound_is_fatal() {
        let mut out = scripted(writes([
            W::Fail(libc::EAGAIN),
            W::Took(0),
            W::Fail(libc::EAGAIN),
        ]));
        assert_eq!(out.write_frames(&FRAMES), Ok(0));
        out.device.advance(JUST_SHORT);
        assert_eq!(out.write_frames(&FRAMES), Ok(0));
        out.device.advance(Duration::from_millis(1));
        match out.write_frames(&FRAMES) {
            Err(PlaybackFault::Fatal(why)) => {
                assert_eq!(why, "the stream has taken no frames for 2000 ms")
            }
            other => panic!("expected Fatal, got {other:?}"),
        }
        assert_eq!(out.budget.recoveries(), 0);
    }

    #[test]
    fn frames_taken_an_underrun_or_a_stop_restart_the_stall_bound() {
        let mut out = scripted(writes([
            W::Fail(libc::EAGAIN),
            W::Took(3),
            W::Fail(libc::EAGAIN),
            W::Fail(libc::EPIPE),
            W::Fail(libc::EAGAIN),
            W::Fail(libc::EAGAIN),
            W::Fail(libc::EAGAIN),
        ]));
        assert_eq!(out.write_frames(&FRAMES), Ok(0));
        out.device.advance(JUST_SHORT);
        assert_eq!(out.write_frames(&FRAMES), Ok(3));
        assert_eq!(out.write_frames(&FRAMES), Ok(0));
        out.device.advance(JUST_SHORT);
        assert_eq!(out.write_frames(&FRAMES), Err(PlaybackFault::Underrun));
        assert_eq!(out.write_frames(&FRAMES), Ok(0));
        out.device.advance(JUST_SHORT);
        out.stop().expect("stop");
        assert_eq!(out.write_frames(&FRAMES), Ok(0));
        out.device.advance(JUST_SHORT);
        assert_eq!(out.write_frames(&FRAMES), Ok(0));
    }

    #[test]
    fn a_drain_that_does_not_finish_within_the_stall_bound_is_fatal() {
        let mut out = scripted(states([
            State::Running,
            State::Draining,
            State::Draining,
            State::Draining,
        ]));
        assert_eq!(out.drain(), Ok(Drained::Playing));
        out.device.advance(JUST_SHORT);
        assert_eq!(out.drain(), Ok(Drained::Playing));
        assert_eq!(out.drain(), Ok(Drained::Playing));
        out.device.advance(Duration::from_millis(1));
        match out.drain() {
            Err(PlaybackFault::Fatal(why)) => {
                assert_eq!(why, "the stream has not finished draining for 2000 ms")
            }
            other => panic!("expected Fatal, got {other:?}"),
        }
    }

    #[test]
    fn a_drain_reaching_idle_restarts_the_stall_bound() {
        let mut device = states([State::Draining, State::Setup]);
        device.writes = RefCell::new(VecDeque::from([W::Fail(libc::EAGAIN)]));
        let mut out = scripted(device);
        assert_eq!(out.drain(), Ok(Drained::Playing));
        out.device.advance(JUST_SHORT);
        assert_eq!(out.drain(), Ok(Drained::Idle));
        out.device.advance(JUST_SHORT);
        assert_eq!(out.write_frames(&FRAMES), Ok(0));
    }

    #[test]
    fn errors_render_what_failed() {
        let open = PlaybackOpenError::Open {
            device: "hw:2,0".into(),
            detail: "busy".into(),
        };
        assert_eq!(open.to_string(), "cannot open hw:2,0: busy");
    }
}
