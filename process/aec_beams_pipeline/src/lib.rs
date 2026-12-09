//! The front end's first pipeline: the capture's microphones and playback
//! reference, the reference's level block by block, an echo canceller, and
//! fixed beams over the cancelled microphones.
//!
//! [`Pipeline`] is glue in the sense of `brenn_stage`'s documentation: it
//! owns the frames it retains, in four rings, holds the states of the
//! reference's activity stage, the canceller and the beams, calls them in a
//! fixed order, and gives every message it passes on its full address. It
//! holds no decision: no threshold, timer or average of its own; the
//! reference's floor is the activity stage's configuration. It reads no clock and finds no loss for itself, so the frames in
//! its rings and the sequence of what it says are a function of the sequence
//! of calls and their arguments.
//!
//! It is fed what a capture produces, an [`InputBlock`] at a time, with the
//! capture's [`Gap`]s between, and the frames the capture delivered that its
//! driver dropped, with [`Pipeline::dropped`] and the drop's cause. Each call is given
//! a [`Tap`]: what the pipeline says goes to it, and it is shown the rings
//! wherever frames were written, so that a reader inside the call misses no
//! frame. Everything is allocated in [`Pipeline::new`]; no later call
//! allocates.
//!
//! Its state can be saved to bytes with [`Pipeline::save`] and restored into
//! a pipeline built from a configuration of the same lengths and angles with
//! [`Pipeline::restore`], which then continues exactly as the saved one
//! would: the same messages, the same frames in its rings.
//!
//! # Clocks
//!
//! Three streams: the capture's, the cancelled microphones' and the beams'.
//! Each is registered in a table of which clock each stream is on, and each
//! stage call asks the table which clock its streams share before it is made.
//! The pipeline holds, beside the table, one row per clock: its description,
//! the identity of its current epoch once [`Pipeline::epoch_began`] has
//! stated it, and the index of its latest break. Every index the pipeline
//! takes or returns is a frame of the capture's clock in the stated epoch,
//! and nothing of an earlier epoch is held once a new one is stated.

use std::fmt;

use audio_input::{
    ChannelRole, ConvertError, DropCause, Gap, InputBlock, LossCause, SampleFormat, StreamSpec,
};
use brenn_acoustics::activity::{Activity, ActivityConfig, ActivityError, Block};
use brenn_acoustics::array::LineArray;
use brenn_acoustics::beam::{BeamError, FixedBeams};
use brenn_acoustics::kalman_echo::{KalmanCanceller, KalmanConfig, KalmanError, Observation};
use brenn_stage::saved::{Put, Refused, Take};
use brenn_stage::{
    Address, Addressed, ClockEpochs, ClockError, ClockSpec, EpochId, FrameSink, FrameSource,
    Message, MessageSink, Span, StreamClocks, StreamKey, Timing,
};
use frame_retention::{Retention, RetentionError};

/// A ring of the pipeline's: `f32` frames in storage the pipeline allocated.
pub type Ring = Retention<f32, Box<[f32]>>;

/// How a [`Pipeline`] is built.
///
/// The three streams are registered on `clock`, the capture's. The cancelled
/// microphones and the beams are on it because the canceller and the beams
/// keep their input's clock, epoch and indices; that is a fact about those
/// two stages, and nothing else in the pipeline assumes the streams share a
/// clock. `retain_frames`, each ring's capacity, and `reference_block` are
/// lengths in frames of that clock and the only ones here; `reference_floor`
/// is a mean square of the reference's samples and on no clock;
/// `canceller_drift` is per block of the canceller's, and `array`'s spacing
/// and `beam_angles` are the stages' own.
#[derive(Clone, Copy, Debug)]
pub struct Config<'a> {
    /// The capture stream's key.
    pub captured: StreamKey,
    /// The cancelled microphones' key.
    pub cancelled: StreamKey,
    /// The beams' key.
    pub beams: StreamKey,
    /// The capture's clock.
    pub clock: ClockSpec,
    /// The canceller's partitions, as `KalmanConfig::partitions`.
    pub canceller_partitions: usize,
    /// The canceller's drift, as `KalmanConfig::drift`.
    pub canceller_drift: f32,
    /// The line of microphones the beams are steered on; its count is the
    /// microphones the pipeline takes from the capture.
    pub array: LineArray,
    /// One beam per angle, in radians, in the beams' channel order.
    pub beam_angles: &'a [f32],
    /// Each ring's capacity, in frames of the capture's clock.
    pub retain_frames: usize,
    /// The block over which the reference's level is said, as
    /// `ActivityConfig::block`: frames of the capture's clock.
    pub reference_block: usize,
    /// The mean square above which a block of the reference is active, as
    /// `ActivityConfig::floor`: at the scale of the reference ring's samples,
    /// `[-1, 1)`.
    pub reference_floor: f32,
}

/// What the pipeline says, each under its full address.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Said {
    /// The canceller's, one per microphone per block it completes, addressed
    /// to the stream the canceller stamps it with, the capture's, and the
    /// block's span.
    Observation(Addressed<Observation>),
    /// The playback reference's level over one block, addressed to the
    /// capture's stream, the stated epoch and the block's span: indices of
    /// the capture's clock. Of the reference channel, the one channel of
    /// [`Pipeline::captured_reference`]. Blocks sit on a grid anchored at the
    /// first frame after construction, a loss, a break or a new epoch; a
    /// block cut short by one of those is said before its
    /// [`Said::Discontinuity`], over the frames it holds. No order is stated
    /// between a `Reference` and an `Observation` of the same frames.
    Reference(Addressed<Block>),
    /// A discontinuity stated to the stages, addressed to the capture's
    /// stream: the lost frames, or the empty span at a break's index or at
    /// the end of an epoch, in the epoch that ended.
    Discontinuity(Addressed<Discontinuity>),
}

/// The four rings, as they stand at one call of [`Tap::wrote`].
///
/// Each ring is a [`FrameSource`] of its own stream: frames of that stream's
/// clock in the pipeline's stated epoch. No index or epoch is carried beside
/// them.
#[derive(Clone, Copy, Debug)]
pub struct Rings<'a> {
    /// As [`Pipeline::captured_mics`].
    pub captured_mics: &'a Ring,
    /// As [`Pipeline::captured_reference`].
    pub captured_reference: &'a Ring,
    /// As [`Pipeline::cancelled`].
    pub cancelled: &'a Ring,
    /// As [`Pipeline::beams`].
    pub beams: &'a Ring,
}

/// What a call of the pipeline's is given: where it says what it says, and
/// where a reader of its rings is shown them.
///
/// Every frame written to any of the four rings is held at some call of
/// [`Tap::wrote`]: a reader that at each call reads each ring from where it
/// last read to its `held().end()` misses no frame. `wrote` is called after
/// each piece of a block has been run through both stages, and at a
/// discontinuity or a new epoch after the stages' flushed tails are written
/// and before any ring restarts and before the [`Said::Discontinuity`] is
/// said, whether or not anything was written. A piece is at most
/// `retain_frames` less the stages' lags, so the frames written between two
/// calls are all held at the second.
///
/// What is shown at one call is of one epoch, the stated one: `wrote` comes
/// before the restart that a new epoch makes.
pub trait Tap: MessageSink<Said> {
    /// Frames were written and every one of them is held.
    fn wrote(&mut self, rings: Rings<'_>);
}

/// A closure that takes what the pipeline says reads no frames.
impl<F: FnMut(Said)> Tap for F {
    fn wrote(&mut self, _: Rings<'_>) {}
}

/// A discontinuity the stages were told of.
///
/// `frames` is a count of the capture's clock. The flushed spans are of the
/// cancelled stream and of the beams, on that clock in the stated epoch, and
/// lie before the discontinuity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Discontinuity {
    /// Why the frames are missing.
    pub cause: Cause,
    /// `None`: a break of the capture's clock, or the end of its epoch.
    /// `Some(n)`: a loss of `n` frames, of known length.
    pub frames: Option<u64>,
    /// What the canceller wrote when told.
    pub cancelled_flushed: Span,
    /// What the beams wrote when told.
    pub beams_flushed: Span,
}

/// Why frames did not reach the stages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// The capture lost them.
    Capture(LossCause),
    /// The capture delivered them and whatever drives the pipeline dropped
    /// them, for the cause stated.
    Dropped(DropCause),
    /// The capture clock's epoch ended: the frames after it count in
    /// another epoch.
    EpochEnded,
}

/// Why a [`Pipeline`] refused its configuration or a call.
///
/// Its indices are frames of the capture's clock in the stated epoch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PipelineError {
    /// The stream's spec has no playback reference.
    NoReference,
    /// The stream's spec has no `Microphone { index }` for this index below
    /// the array's count.
    NoMicrophone { index: usize },
    /// The stream's rate is not the clock's nominal rate.
    RateDiffers { spec_hz: u32, clock_hz: u32 },
    /// The table of clocks refused: two equal keys, or a stream not on it.
    Clock(ClockError),
    /// The canceller refused.
    Kalman(KalmanError),
    /// The beams refused.
    Beam(BeamError),
    /// The reference's activity stage refused.
    Activity(ActivityError),
    /// `retain_frames` is not above the sum of the stages' lags, so no frame
    /// fits.
    RetentionTooShort { retain_frames: usize, lags: u64 },
    /// `retain_frames` times a ring's channels does not fit in memory's
    /// indices.
    RetentionTooLarge { retain_frames: usize },
    /// No epoch has been stated with [`Pipeline::epoch_began`].
    NoEpoch,
    /// A block's spec is not the one the pipeline was built for.
    SpecDiffers,
    /// A block, gap or loss does not start at the index expected next.
    NotContinuous { expected: u64, got: u64 },
    /// A loss of no frames.
    NoFrames,
    /// A loss that ends past `u64::MAX`.
    LossPastEnd,
    /// A ring refused.
    Retention(RetentionError),
    /// The conversion of a block refused.
    Convert(ConvertError),
    /// [`Pipeline::restore`] refused the saved bytes: the part that refused,
    /// and why.
    Restore { part: Part, refused: Refused },
    /// An earlier call failed part-way and the pipeline is unusable.
    Unusable,
}

/// A part of a [`Pipeline`]'s saved state, as [`PipelineError::Restore`]
/// names it. No frame or clock passes through it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// The pipeline's own: its mark, the epochs, the index expected next, the
    /// latest break and whether the rings restart.
    Pipeline,
    /// The reference's activity stage.
    Reference,
    /// The echo canceller.
    Canceller,
    /// The beams, their angles included.
    Beams,
    /// The captured microphones' ring.
    CapturedMics,
    /// The captured reference's ring.
    CapturedReference,
    /// The cancelled microphones' ring.
    Cancelled,
    /// The beams' ring.
    BeamsRing,
}

impl fmt::Display for Part {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Pipeline => "the front end's own state",
            Self::Reference => "the reference's activity",
            Self::Canceller => "the canceller",
            Self::Beams => "the beams",
            Self::CapturedMics => "the captured microphones' ring",
            Self::CapturedReference => "the captured reference's ring",
            Self::Cancelled => "the cancelled microphones' ring",
            Self::BeamsRing => "the beams' ring",
        })
    }
}

impl fmt::Display for PipelineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoReference => f.write_str("the stream has no playback reference"),
            Self::NoMicrophone { index } => write!(f, "the stream has no channel mic{index}"),
            Self::RateDiffers { spec_hz, clock_hz } => write!(
                f,
                "the stream's rate is {spec_hz} Hz and its clock's nominal rate {clock_hz} Hz"
            ),
            Self::Clock(error) => error.fmt(f),
            Self::Kalman(error) => write!(f, "the canceller: {error}"),
            Self::Beam(error) => write!(f, "the beams: {error}"),
            Self::Activity(error) => write!(f, "the reference's activity: {error}"),
            Self::RetentionTooShort {
                retain_frames,
                lags,
            } => write!(
                f,
                "a retention of {retain_frames} frames is not above the stages' lags, {lags} frames"
            ),
            Self::RetentionTooLarge { retain_frames } => {
                write!(f, "a retention of {retain_frames} frames is too large")
            }
            Self::NoEpoch => f.write_str("no epoch has been stated"),
            Self::SpecDiffers => f.write_str("a block of another stream spec"),
            Self::NotContinuous { expected, got } => {
                write!(f, "frames from {got} where frame {expected} is next")
            }
            Self::NoFrames => f.write_str("a loss of no frames"),
            Self::LossPastEnd => f.write_str("a loss that ends past the last index"),
            Self::Retention(error) => write!(f, "a ring: {error}"),
            Self::Convert(error) => write!(f, "the conversion: {error}"),
            Self::Restore { part, refused } => write!(f, "restoring {part}: {refused}"),
            Self::Unusable => f.write_str("an earlier call failed and the pipeline is unusable"),
        }
    }
}

impl std::error::Error for PipelineError {}

impl From<ClockError> for PipelineError {
    fn from(error: ClockError) -> Self {
        Self::Clock(error)
    }
}

impl From<KalmanError> for PipelineError {
    fn from(error: KalmanError) -> Self {
        Self::Kalman(error)
    }
}

impl From<BeamError> for PipelineError {
    fn from(error: BeamError) -> Self {
        Self::Beam(error)
    }
}

impl From<ActivityError> for PipelineError {
    fn from(error: ActivityError) -> Self {
        Self::Activity(error)
    }
}

impl From<RetentionError> for PipelineError {
    fn from(error: RetentionError) -> Self {
        Self::Retention(error)
    }
}

impl From<ConvertError> for PipelineError {
    fn from(error: ConvertError) -> Self {
        Self::Convert(error)
    }
}

/// The streams the pipeline registers, and so the most clocks it holds an
/// epoch for.
const STREAMS: usize = 3;

/// [`Pipeline`]'s mark in saved bytes.
const MARK: u32 = u32::from_le_bytes(*b"aep1");

/// The echo canceller ahead of fixed beams, over a capture stream's
/// microphones and playback reference. The [crate documentation](crate) says
/// what it is and its clocks.
///
/// A refusal documented as made "before anything changes" leaves the
/// pipeline as it was and usable. Any other error is a stage or a ring
/// refusing in the middle of a call, which would be a defect in this code;
/// it leaves the pipeline unusable, and every later call answers
/// [`PipelineError::Unusable`], [`Pipeline::epoch_began`] included: nothing
/// makes it usable again.
#[derive(Debug)]
pub struct Pipeline {
    captured: StreamKey,
    cancelled_key: StreamKey,
    beams_key: StreamKey,
    clocks: StreamClocks<STREAMS>,
    epochs: ClockEpochs<STREAMS>,
    /// The index of the capture clock's latest break in its stated epoch.
    last_break: Option<u64>,
    rate_hz: u32,
    format: SampleFormat,
    roles: Box<[ChannelRole]>,
    /// The capture channel of each microphone of the array, in index order.
    mic_channels: Box<[usize]>,
    reference_channel: usize,
    /// The configuration `canceller` was built from.
    canceller_config: KalmanConfig,
    /// The reference's activity, over the one channel of
    /// `captured_reference`.
    reference: Activity,
    canceller: KalmanCanceller,
    beams: FixedBeams,
    /// The angles `beams` was built with, which a restore must not change.
    angles: Box<[f32]>,
    captured_mics: Ring,
    captured_reference: Ring,
    cancelled: Ring,
    beams_ring: Ring,
    /// The most frames of a block handed to the stages at once.
    piece_frames: usize,
    /// The capture index the next block, gap or loss starts at, once known.
    expected: Option<u64>,
    /// The next block restarts the rings at its first index.
    restart_pending: bool,
    usable: bool,
}

impl Pipeline {
    /// A pipeline over the capture stream `spec`, nothing held, no epoch
    /// stated.
    ///
    /// The stream's rate is taken only to refuse a spec whose rate is not
    /// `config.clock`'s nominal rate; nothing here reads a clock. Roles are
    /// taken by [`ChannelRole`], never by position: the reference and
    /// `Microphone { index }` for each index below `config.array`'s count. A
    /// channel with any other role is not read.
    ///
    /// Refuses, before anything is built: a rate not the clock's
    /// ([`PipelineError::RateDiffers`]); a spec without a playback reference
    /// or without one of the microphones; two equal keys among the three
    /// ([`ClockError::StreamRegistered`]); a reference block or floor, a
    /// canceller or a beam configuration its stage refuses; and a `retain_frames` not above the sum of the two
    /// stages' lags. A block of any length is taken later.
    pub fn new(config: Config<'_>, spec: StreamSpec<'_>) -> Result<Pipeline, PipelineError> {
        let clock_hz = config.clock.nominal_hz.get();
        if spec.rate_hz() != clock_hz {
            return Err(PipelineError::RateDiffers {
                spec_hz: spec.rate_hz(),
                clock_hz,
            });
        }
        let roles = spec.roles();
        let reference_channel = roles
            .iter()
            .position(|r| *r == ChannelRole::PlaybackReference)
            .ok_or(PipelineError::NoReference)?;
        let mics = config.array.mics();
        let mut mic_channels = Vec::with_capacity(mics);
        for index in 0..mics {
            let role = u8::try_from(index)
                .ok()
                .map(|index| ChannelRole::Microphone { index });
            let channel = roles
                .iter()
                .position(|r| Some(*r) == role)
                .ok_or(PipelineError::NoMicrophone { index })?;
            mic_channels.push(channel);
        }

        let mut clocks = StreamClocks::new();
        clocks.register(config.captured, config.clock)?;
        clocks.register(config.cancelled, config.clock)?;
        clocks.register(config.beams, config.clock)?;

        let canceller_config = KalmanConfig {
            mics,
            partitions: config.canceller_partitions,
            drift: config.canceller_drift,
        };
        let reference = Activity::new(ActivityConfig {
            channel: 0,
            block: config.reference_block,
            floor: config.reference_floor,
        })?;
        let canceller = KalmanCanceller::new(canceller_config)?;
        let beams = FixedBeams::new(config.array, config.beam_angles)?;
        let lags = canceller.timing().lag + beams.timing().lag;
        let retain_frames = config.retain_frames;
        if retain_frames as u64 <= lags {
            return Err(PipelineError::RetentionTooShort {
                retain_frames,
                lags,
            });
        }
        let ring = |stream: StreamKey, channels: usize| -> Result<Ring, PipelineError> {
            let len = retain_frames
                .checked_mul(channels)
                .ok_or(PipelineError::RetentionTooLarge { retain_frames })?;
            Ok(Retention::new(
                stream,
                channels,
                vec![0.0; len].into_boxed_slice(),
                0,
            )?)
        };
        Ok(Pipeline {
            captured: config.captured,
            cancelled_key: config.cancelled,
            beams_key: config.beams,
            clocks,
            epochs: ClockEpochs::new(),
            last_break: None,
            rate_hz: spec.rate_hz(),
            format: spec.format(),
            roles: roles.into(),
            captured_mics: ring(config.captured, mics)?,
            captured_reference: ring(config.captured, 1)?,
            cancelled: ring(config.cancelled, mics)?,
            beams_ring: ring(config.beams, beams.beams())?,
            mic_channels: mic_channels.into_boxed_slice(),
            reference_channel,
            canceller_config,
            reference,
            canceller,
            beams,
            angles: config.beam_angles.into(),
            piece_frames: retain_frames - lags as usize,
            expected: None,
            restart_pending: true,
            usable: true,
        })
    }

    /// States the epoch of the capture's clock.
    ///
    /// The first call sets it, and a call with the identity already stated
    /// does nothing. A call with another identity, once the old epoch has had
    /// a block, gap or loss, tells each stage of a discontinuity, in the
    /// fixed order, says the reference's block cut short under the old
    /// epoch, writes what the others flush, and says one
    /// [`Said::Discontinuity`] of cause [`Cause::EpochEnded`] under the
    /// capture's key, the old epoch and the empty span at the index expected
    /// next; an epoch that had none leaves the stages nothing to flush and
    /// says nothing. Either way it then restarts all four rings so that
    /// nothing of the old epoch is held, and forgets the index expected next
    /// and the clock's latest break. The stages' learned state is kept across
    /// it: a filter learned in one epoch is a valid prior in another.
    pub fn epoch_began(
        &mut self,
        epoch: EpochId,
        said: &mut impl Tap,
    ) -> Result<(), PipelineError> {
        self.check_usable()?;
        let id = self.clocks.shared(&[self.captured])?.id;
        match self.epochs.of(id) {
            None => {
                self.epochs.began(id, epoch)?;
                Ok(())
            }
            Some(stated) if stated == epoch => Ok(()),
            Some(ended) => {
                self.usable = false;
                if let Some(at) = self.expected {
                    let (cancelled_flushed, beams_flushed) = self.flush(ended, said)?;
                    said.wrote(self.rings());
                    said.emit(Said::Discontinuity(Addressed {
                        address: Address {
                            stream: self.captured,
                            epoch: ended,
                            span: Span::new(at, at).expect("an empty span"),
                        },
                        body: Discontinuity {
                            cause: Cause::EpochEnded,
                            frames: None,
                            cancelled_flushed,
                            beams_flushed,
                        },
                    }));
                }
                for ring in self.rings_mut() {
                    ring.restart(0);
                }
                self.epochs.began(id, epoch)?;
                self.last_break = None;
                self.expected = None;
                self.restart_pending = true;
                self.usable = true;
                Ok(())
            }
        }
    }

    /// Takes one block of the capture stream: converts its microphones and
    /// reference into the captured rings, hands the reference to the
    /// activity stage, both to the canceller and what the canceller writes
    /// to the beams. Each block of the reference's leaves through `said` as
    /// [`Said::Reference`] and each observation as [`Said::Observation`],
    /// under the capture's key, the stated epoch and the stage's block's
    /// span.
    ///
    /// The block's index is of the capture's clock in the stated epoch.
    /// Blocks follow one another with nothing unstated between: a block that
    /// does not start where the last block, gap or loss left off is refused,
    /// not coerced into a discontinuity. A block holds no break and no loss.
    /// A block of any length is taken, cut from its start into pieces of at
    /// most `retain_frames` less the two stages' lags; the stages' output is
    /// the same for any cut, so the cut changes no frame and no message, and
    /// a block longer than a piece leaves only its tail in the rings. The
    /// first block since construction, a new epoch or a loss of known length
    /// restarts the rings at its first index. The table of clocks is asked
    /// before each stage call.
    ///
    /// Refuses, before anything changes: a call before
    /// [`Pipeline::epoch_began`], a block of another spec, and a block that
    /// does not start at the index expected.
    pub fn block(
        &mut self,
        block: &InputBlock<'_>,
        said: &mut impl Tap,
    ) -> Result<(), PipelineError> {
        self.check_usable()?;
        self.check_epoch()?;
        let spec = block.spec();
        if spec.rate_hz() != self.rate_hz
            || spec.format() != self.format
            || spec.roles() != &*self.roles
        {
            return Err(PipelineError::SpecDiffers);
        }
        let first = block.first_frame();
        self.check_position(first)?;

        self.usable = false;
        if self.restart_pending {
            for ring in self.rings_mut() {
                ring.restart(first);
            }
            self.restart_pending = false;
        }
        let frames = block.frames();
        let mut from = 0;
        while from < frames {
            let len = self.piece_frames.min(frames - from);
            let piece = Span::from_len(first + from as u64, len as u64)
                .expect("a piece of a block ends where the block does or before");
            self.take(block, from, piece, said)?;
            from += len;
        }
        self.expected = Some(block.end_frame());
        self.usable = true;
        Ok(())
    }

    /// States a gap the capture reported: `frames: None` is a break of the
    /// capture's clock at `at_frame`, `Some(n)` a loss of `n` frames from it,
    /// of known length.
    ///
    /// Each stage is told, in the fixed order, and what it flushes is written
    /// at its own indices, or said as a [`Said::Reference`] under the stated
    /// epoch, before the discontinuity. At a break the rings are
    /// untouched, the index expected next stays, and the clock's latest break
    /// becomes `at_frame`. At a loss the rings restart at the index after it,
    /// which becomes the index expected next: a loss empties what is held, a
    /// break does not. One [`Said::Discontinuity`] follows, under the
    /// capture's key, the stated epoch and the lost frames, or the empty span
    /// at the break.
    ///
    /// Refuses, before anything changes: a call before
    /// [`Pipeline::epoch_began`], a gap not at the index expected, a loss of
    /// no frames and one ending past `u64::MAX`.
    pub fn gap(&mut self, gap: &Gap, said: &mut impl Tap) -> Result<(), PipelineError> {
        self.discontinuity(gap.at_frame, gap.frames, Cause::Capture(gap.cause), said)
    }

    /// States frames the capture delivered that whatever drives the pipeline
    /// dropped: a loss of known length, `span`, of the capture's indices in
    /// the stated epoch, with [`Cause::Dropped`] of `cause`. The stages are
    /// told what they are told of any loss; only the cause said differs.
    /// Otherwise as [`Pipeline::gap`] for a loss.
    pub fn dropped(
        &mut self,
        span: Span,
        cause: DropCause,
        said: &mut impl Tap,
    ) -> Result<(), PipelineError> {
        self.discontinuity(span.start(), Some(span.len()), Cause::Dropped(cause), said)
    }

    /// The captured microphones, one channel per microphone of the array in
    /// index order, under the capture's key: frames of the capture's clock in
    /// the stated epoch.
    pub fn captured_mics(&self) -> &Ring {
        &self.captured_mics
    }

    /// The captured playback reference, one channel, under the capture's key:
    /// frames of the capture's clock in the stated epoch.
    pub fn captured_reference(&self) -> &Ring {
        &self.captured_reference
    }

    /// The cancelled microphones, one channel per microphone: frames of the
    /// cancelled stream's clock in the stated epoch.
    pub fn cancelled(&self) -> &Ring {
        &self.cancelled
    }

    /// The beams, one channel per angle: frames of the beams' clock in the
    /// stated epoch.
    pub fn beams(&self) -> &Ring {
        &self.beams_ring
    }

    /// The part of `stream`'s held frames at or after its clock's latest
    /// break: the frames a stage may be handed as one span. Only the latest
    /// break is kept, so frames held before it are not offered. A span of
    /// the stream's clock in the stated epoch.
    ///
    /// Refuses a stream that is not one of the pipeline's three.
    pub fn unbroken(&self, stream: StreamKey) -> Result<Span, PipelineError> {
        self.clocks.shared(&[stream])?;
        let held = if stream == self.captured {
            self.captured_mics.held()
        } else if stream == self.cancelled_key {
            self.cancelled.held()
        } else {
            self.beams_ring.held()
        };
        let from = self.last_break.unwrap_or(0);
        let start = held.start().max(from).min(held.end());
        Ok(Span::new(start, held.end()).expect("the start is at or before the end"))
    }

    /// The configuration the canceller was built from: one channel per
    /// microphone of the array, the partitions and the drift as configured.
    /// No frame, index or clock reading passes through it.
    pub fn canceller_config(&self) -> KalmanConfig {
        self.canceller_config
    }

    /// The canceller's lag and context, in frames of the capture's clock.
    pub fn canceller_timing(&self) -> Timing {
        self.canceller.timing()
    }

    /// The beams' lag and context, in frames of the capture's clock.
    pub fn beams_timing(&self) -> Timing {
        self.beams.timing()
    }

    /// The reference's activity stage's lag and context, in frames of the
    /// capture's clock: a block is said once its last frame is taken.
    pub fn reference_timing(&self) -> Timing {
        self.reference.timing()
    }

    /// Converts `piece` of `block`, starting `from` frames into it, into the
    /// captured rings and runs the stages over it.
    fn take(
        &mut self,
        block: &InputBlock<'_>,
        from: usize,
        piece: Span,
        said: &mut impl Tap,
    ) -> Result<(), PipelineError> {
        for (ring_channel, &channel) in self.mic_channels.iter().enumerate() {
            convert(
                block,
                channel,
                from,
                piece,
                &mut self.captured_mics,
                ring_channel,
            )?;
        }
        convert(
            block,
            self.reference_channel,
            from,
            piece,
            &mut self.captured_reference,
            0,
        )?;
        self.captured_mics.wrote(piece)?;
        self.captured_reference.wrote(piece)?;

        let clock = self.clocks.shared(&[self.captured])?;
        let epoch = self.epochs.of(clock.id).ok_or(PipelineError::NoEpoch)?;
        self.reference
            .process(&self.captured_reference, piece, &mut |m: Message<Block>| {
                said.emit(Said::Reference(m.addressed(epoch)))
            })?;

        let clock = self.clocks.shared(&[self.captured, self.cancelled_key])?;
        let epoch = self.epochs.of(clock.id).ok_or(PipelineError::NoEpoch)?;
        // TODO(front-end-zero-run-costs-cancellation): a run of frames zero in
        // every channel reaches the canceller as audio.
        // TODO(front-end-mic-level-step-costs-cancellation): a step in the
        // microphones' level at a constant reference costs a re-convergence.
        let written = self.canceller.process(
            &self.captured_reference,
            &self.captured_mics,
            piece,
            &mut self.cancelled,
            &mut |m: Message<Observation>| said.emit(Said::Observation(m.addressed(epoch))),
        )?;
        self.cancelled.wrote(written)?;
        if !written.is_empty() {
            self.clocks.shared(&[self.cancelled_key, self.beams_key])?;
            let beams = self
                .beams
                .process(&self.cancelled, written, &mut self.beams_ring)?;
            self.beams_ring.wrote(beams)?;
        }
        said.wrote(self.rings());
        Ok(())
    }

    /// The index of the capture's clock, in the stated epoch, that the next
    /// block, gap or loss must start at: the end of the last block or loss,
    /// or a break's index. `None` before the first block, gap or loss of the
    /// stated epoch, and between a new epoch and its first.
    pub fn expected(&self) -> Option<u64> {
        self.expected
    }

    /// Saves the pipeline's state, as `brenn_stage::saved` states: behind its
    /// mark, the epochs, the latest break, the index expected next, whether
    /// the rings restart at the next block, then the reference's activity,
    /// the canceller, the beams and the four rings, each by its own `save`.
    /// The table of clocks, the stream's spec and the roles are configuration
    /// and are not saved. The angles are configuration too, and are saved
    /// within the beams' state, which [`Pipeline::restore`] refuses where they
    /// differ from this pipeline's. Allocates nothing where `put`'s vector
    /// has room.
    ///
    /// Refuses [`PipelineError::Unusable`] on a pipeline that is.
    ///
    /// **Clocks.** The saved indices, the rings' held spans and the stages'
    /// cursors included, are of the capture's clock in the stated epoch,
    /// which the saved epochs name; saving reads no clock.
    pub fn save(&self, put: &mut Put<'_>) -> Result<(), PipelineError> {
        self.check_usable()?;
        put.mark(MARK);
        self.epochs.save(put);
        put.option(self.last_break, Put::u64);
        put.option(self.expected, Put::u64);
        put.bool(self.restart_pending);
        self.reference.save(put);
        self.canceller.save(put);
        self.beams.save(put);
        for ring in self.rings_list() {
            ring.save(put);
        }
        Ok(())
    }

    /// Restores a state [`Pipeline::save`] saved into this pipeline, built
    /// from a configuration whose lengths are the saved one's: it then stands
    /// where the saved one stood and continues exactly as it would. Figures
    /// that shape no state (the canceller's drift, the reference's floor)
    /// are this pipeline's own from here on.
    ///
    /// Refuses [`PipelineError::Restore`], naming the part: another mark or
    /// bytes that end early; whatever a stage or a ring refuses, another
    /// count of microphones, partitions or beams or another retention among
    /// it; and beams whose saved angles are not the angles this pipeline was
    /// built with, which are configuration here. A refusal of the pipeline's
    /// own part changes nothing; a refusal of any later part leaves the
    /// pipeline unusable, since the parts before it are restored. Refuses
    /// [`PipelineError::Unusable`] on a pipeline that is. Allocates nothing.
    /// Bytes left after the state are the caller's to refuse.
    ///
    /// **Clocks.** The restored pipeline is in the saved epoch of the
    /// capture's clock, and its caller hands it next the capture stream from
    /// the saved index expected, in that epoch, or states a discontinuity or
    /// a new epoch first.
    pub fn restore(&mut self, take: &mut Take<'_>) -> Result<(), PipelineError> {
        self.check_usable()?;
        let refused = |part| move |refused| PipelineError::Restore { part, refused };
        let mut ahead = take.clone();
        let mut epochs = ClockEpochs::new();
        let (last_break, expected, restart_pending) = (|| {
            ahead.mark(MARK)?;
            epochs.restore(&mut ahead)?;
            let last_break = ahead.option("latest break", |take| take.u64())?;
            let expected = ahead.option("index expected", |take| take.u64())?;
            let restart_pending = ahead.bool("restart pending")?;
            Ok((last_break, expected, restart_pending))
        })()
        .map_err(refused(Part::Pipeline))?;

        self.usable = false;
        self.reference
            .restore(&mut ahead)
            .map_err(refused(Part::Reference))?;
        self.canceller
            .restore(&mut ahead)
            .map_err(refused(Part::Canceller))?;
        self.beams
            .restore(&mut ahead)
            .map_err(refused(Part::Beams))?;
        let built = self.angles.iter().map(|a| a.to_bits());
        if !built.eq(self.beams.angles().iter().map(|a| a.to_bits())) {
            return Err(PipelineError::Restore {
                part: Part::Beams,
                refused: Refused::Value {
                    what: "beam angles",
                },
            });
        }
        let parts = [
            Part::CapturedMics,
            Part::CapturedReference,
            Part::Cancelled,
            Part::BeamsRing,
        ];
        for (ring, part) in self.rings_mut().into_iter().zip(parts) {
            ring.restore(&mut ahead).map_err(refused(part))?;
        }
        self.epochs = epochs;
        self.last_break = last_break;
        self.expected = expected;
        self.restart_pending = restart_pending;
        *take = ahead;
        self.usable = true;
        Ok(())
    }

    /// Whether the pipeline takes calls: `false` once an error other than a
    /// refusal before anything changes has left it unusable, for good.
    pub fn usable(&self) -> bool {
        self.usable
    }

    /// The four rings together, as a [`Tap`] is shown them: each as its own
    /// accessor states it, frames of its stream's clock in the stated epoch.
    /// What they hold is what was held after the last thing handed; after a
    /// loss of known length they hold nothing before the index after it.
    pub fn rings(&self) -> Rings<'_> {
        Rings {
            captured_mics: &self.captured_mics,
            captured_reference: &self.captured_reference,
            cancelled: &self.cancelled,
            beams: &self.beams_ring,
        }
    }

    /// Tells every stage of a discontinuity, in the fixed order: says the
    /// reference's block cut short, if one was filling, under `epoch`, the
    /// one the frames before the discontinuity are in; then writes what the
    /// other two flush: the canceller's tail, the beams over it, the beams'
    /// tail. Returns the cancelled span and the beams' span flushed.
    fn flush(
        &mut self,
        epoch: EpochId,
        said: &mut impl Tap,
    ) -> Result<(Span, Span), PipelineError> {
        self.clocks.shared(&[self.captured])?;
        self.reference
            .lost(&mut |m: Message<Block>| said.emit(Said::Reference(m.addressed(epoch))));
        self.clocks.shared(&[self.captured, self.cancelled_key])?;
        let cancelled = self.canceller.lost(&mut self.cancelled)?;
        self.cancelled.wrote(cancelled)?;
        self.clocks.shared(&[self.cancelled_key, self.beams_key])?;
        let over = if cancelled.is_empty() {
            None
        } else {
            let over = self
                .beams
                .process(&self.cancelled, cancelled, &mut self.beams_ring)?;
            self.beams_ring.wrote(over)?;
            Some(over)
        };
        let tail = self.beams.lost(&mut self.beams_ring)?;
        self.beams_ring.wrote(tail)?;
        let beams = match over {
            Some(over) => Span::new(over.start(), tail.end())
                .expect("the beams' tail follows what they wrote over the flush"),
            None => tail,
        };
        Ok((cancelled, beams))
    }

    fn discontinuity(
        &mut self,
        at: u64,
        frames: Option<u64>,
        cause: Cause,
        said: &mut impl Tap,
    ) -> Result<(), PipelineError> {
        self.check_usable()?;
        let epoch = self.check_epoch()?;
        self.check_position(at)?;
        let lost = match frames {
            Some(0) => return Err(PipelineError::NoFrames),
            Some(n) => Some(Span::from_len(at, n).ok_or(PipelineError::LossPastEnd)?),
            None => None,
        };

        self.usable = false;
        let (cancelled_flushed, beams_flushed) = self.flush(epoch, said)?;
        said.wrote(self.rings());
        match lost {
            None => {
                self.last_break = Some(at);
                self.expected = Some(at);
            }
            Some(lost) => {
                for ring in self.rings_mut() {
                    ring.restart(lost.end());
                }
                self.restart_pending = false;
                self.expected = Some(lost.end());
            }
        }
        said.emit(Said::Discontinuity(Addressed {
            address: Address {
                stream: self.captured,
                epoch,
                span: lost.unwrap_or(Span::new(at, at).expect("an empty span")),
            },
            body: Discontinuity {
                cause,
                frames,
                cancelled_flushed,
                beams_flushed,
            },
        }));
        self.usable = true;
        Ok(())
    }

    fn check_usable(&self) -> Result<(), PipelineError> {
        if self.usable {
            Ok(())
        } else {
            Err(PipelineError::Unusable)
        }
    }

    /// The capture clock's stated epoch.
    fn check_epoch(&self) -> Result<EpochId, PipelineError> {
        let id = self.clocks.shared(&[self.captured])?.id;
        self.epochs.of(id).ok_or(PipelineError::NoEpoch)
    }

    fn check_position(&self, at: u64) -> Result<(), PipelineError> {
        match self.expected {
            Some(expected) if expected != at => {
                Err(PipelineError::NotContinuous { expected, got: at })
            }
            _ => Ok(()),
        }
    }

    fn rings_list(&self) -> [&Ring; 4] {
        [
            &self.captured_mics,
            &self.captured_reference,
            &self.cancelled,
            &self.beams_ring,
        ]
    }

    fn rings_mut(&mut self) -> [&mut Ring; 4] {
        [
            &mut self.captured_mics,
            &mut self.captured_reference,
            &mut self.cancelled,
            &mut self.beams_ring,
        ]
    }
}

/// Converts frames `from ..` of `block`'s `channel`, as many as `piece`
/// holds, into channel `ring_channel` of `ring` at `piece`'s indices, through
/// the ring's pieces: each sample read once and written once.
fn convert(
    block: &InputBlock<'_>,
    channel: usize,
    from: usize,
    piece: Span,
    ring: &mut Ring,
    ring_channel: usize,
) -> Result<(), ConvertError> {
    let mut rest = piece;
    let mut at = from;
    while !rest.is_empty() {
        let out = ring.chunk_mut(ring_channel, rest);
        let len = out.len();
        block.channel_to_f32(channel, at, out)?;
        at += len;
        rest = Span::new(rest.start() + len as u64, rest.end()).expect("a piece within the rest");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use brenn_stage::ClockId;

    use super::*;

    const ROLES: [ChannelRole; 3] = [
        ChannelRole::PlaybackReference,
        ChannelRole::Microphone { index: 0 },
        ChannelRole::Microphone { index: 1 },
    ];

    fn config() -> Config<'static> {
        Config {
            captured: StreamKey(1),
            cancelled: StreamKey(2),
            beams: StreamKey(3),
            clock: ClockSpec {
                id: ClockId(1),
                nominal_hz: NonZeroU32::new(16_000).unwrap(),
            },
            canceller_partitions: 1,
            canceller_drift: 0.99999,
            array: LineArray::new(2, 1.0).unwrap(),
            beam_angles: &[std::f32::consts::FRAC_PI_2],
            retain_frames: 4_096,
            reference_block: 256,
            reference_floor: 0.0,
        }
    }

    /// The index expected next follows a block's end, a break's index and a
    /// loss's end, and is forgotten at a new epoch.
    #[test]
    fn the_index_expected_follows_what_was_handed() {
        let spec = StreamSpec::new(16_000, SampleFormat::S16Le, &ROLES).unwrap();
        let mut pipeline = Pipeline::new(config(), spec).unwrap();
        pipeline.epoch_began(EpochId(1), &mut |_| {}).unwrap();
        assert_eq!(pipeline.expected(), None);
        let bytes = vec![0; 320 * spec.frame_bytes()];
        let block = InputBlock::new(spec, 0, &bytes).unwrap();
        pipeline.block(&block, &mut |_| {}).unwrap();
        assert_eq!(pipeline.expected(), Some(320));
        let at = |at_frame, frames| Gap {
            at_frame,
            frames,
            cause: LossCause::Overrun,
        };
        pipeline.gap(&at(320, None), &mut |_| {}).unwrap();
        assert_eq!(pipeline.expected(), Some(320));
        pipeline.gap(&at(320, Some(80)), &mut |_| {}).unwrap();
        assert_eq!(pipeline.expected(), Some(400));
        pipeline
            .dropped(
                Span::new(400, 450).unwrap(),
                DropCause::QueueFull,
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(pipeline.expected(), Some(450));
        assert_eq!(
            pipeline.gap(&at(451, None), &mut |_| {}),
            Err(PipelineError::NotContinuous {
                expected: 450,
                got: 451
            })
        );
        assert_eq!(pipeline.expected(), Some(450));
        assert!(pipeline.usable());
        pipeline.epoch_began(EpochId(2), &mut |_| {}).unwrap();
        assert_eq!(pipeline.expected(), None);
    }

    /// No failure in the middle of a call is reachable through the public
    /// interface, so the state one leaves is set here: every call refuses,
    /// `epoch_began` with a new identity included, and nothing is said.
    #[test]
    fn an_unusable_pipeline_refuses_every_call() {
        let spec = StreamSpec::new(16_000, SampleFormat::S16Le, &ROLES).unwrap();
        let mut pipeline = Pipeline::new(config(), spec).unwrap();
        pipeline.epoch_began(EpochId(1), &mut |_| {}).unwrap();
        assert!(pipeline.usable());
        pipeline.usable = false;
        assert!(!pipeline.usable());

        let bytes = vec![0; 320 * spec.frame_bytes()];
        let block = InputBlock::new(spec, 0, &bytes).unwrap();
        let gap = Gap {
            at_frame: 0,
            frames: None,
            cause: LossCause::Overrun,
        };
        let mut said = Vec::new();
        assert_eq!(
            pipeline.block(&block, &mut |s| said.push(s)),
            Err(PipelineError::Unusable)
        );
        assert_eq!(
            pipeline.gap(&gap, &mut |s| said.push(s)),
            Err(PipelineError::Unusable)
        );
        assert_eq!(
            pipeline.dropped(
                Span::new(0, 320).unwrap(),
                DropCause::CatchingUp,
                &mut |s| said.push(s)
            ),
            Err(PipelineError::Unusable)
        );
        assert_eq!(
            pipeline.epoch_began(EpochId(2), &mut |s| said.push(s)),
            Err(PipelineError::Unusable)
        );
        assert_eq!(
            pipeline.block(&block, &mut |s| said.push(s)),
            Err(PipelineError::Unusable)
        );
        assert!(said.is_empty());
    }
}
