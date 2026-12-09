//! The input block, the gap beside it, and the conversion to planar `f32`.

use std::fmt;
use std::str::FromStr;

/// How one sample is laid out in a block's bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleFormat {
    /// Signed 16-bit, little-endian.
    S16Le,
    /// Signed 32-bit, little-endian.
    S32Le,
}

impl SampleFormat {
    /// Bytes one sample of one channel takes.
    pub const fn bytes_per_sample(self) -> usize {
        match self {
            Self::S16Le => 2,
            Self::S32Le => 4,
        }
    }

    /// The format's name, as it is written and parsed: `s16_le` or `s32_le`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::S16Le => "s16_le",
            Self::S32Le => "s32_le",
        }
    }

    /// The magnitude of the most negative sample, which converts to `-1.0`.
    pub(crate) const fn full_scale(self) -> f64 {
        match self {
            Self::S16Le => 32768.0,
            Self::S32Le => 2147483648.0,
        }
    }
}

impl fmt::Display for SampleFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for SampleFormat {
    type Err = ParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        [Self::S16Le, Self::S32Le]
            .into_iter()
            .find(|format| format.name() == s)
            .ok_or(ParseError::NotAFormat)
    }
}

/// What one channel of a stream carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelRole {
    /// One microphone's own signal; `index` is its place in the source's array.
    Microphone { index: u8 },
    /// A signal that processing upstream of the source produced.
    Beam { index: u8 },
    /// What the device is playing, as a channel of the capture stream: on the
    /// capture clock and index for index with the microphones, which is what
    /// a canceller needs of its reference.
    PlaybackReference,
}

impl fmt::Display for ChannelRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Microphone { index } => write!(f, "mic{index}"),
            Self::Beam { index } => write!(f, "beam{index}"),
            Self::PlaybackReference => f.write_str("reference"),
        }
    }
}

impl FromStr for ChannelRole {
    type Err = ParseError;

    /// `mic<N>`, `beam<N>` or `reference`, with `N` from 0 to 255 written as
    /// [`Display`](fmt::Display) writes it: decimal digits and no leading zero.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s == "reference" {
            return Ok(Self::PlaybackReference);
        }
        if let Some(n) = s.strip_prefix("mic") {
            return Ok(Self::Microphone {
                index: parse_index(n)?,
            });
        }
        if let Some(n) = s.strip_prefix("beam") {
            return Ok(Self::Beam {
                index: parse_index(n)?,
            });
        }
        Err(ParseError::NotARole)
    }
}

fn parse_index(s: &str) -> Result<u8, ParseError> {
    let canonical =
        !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) && (s == "0" || !s.starts_with('0'));
    if !canonical {
        return Err(ParseError::NotARole);
    }
    s.parse().map_err(|_| ParseError::NotARole)
}

/// Why a format or a role name was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseError {
    NotAFormat,
    NotARole,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAFormat => {
                f.write_str("not a sample format; the formats are s16_le and s32_le")
            }
            Self::NotARole => f.write_str(
                "not a channel role; a role is mic<N>, beam<N> or reference, with N from 0 to 255",
            ),
        }
    }
}

impl std::error::Error for ParseError {}

/// What a stream's samples are: their rate, their format, and one role per
/// channel in interleave order. The channel count is the number of roles.
///
/// Every channel of a spec is one stream on one clock. `rate_hz` is that
/// clock's nominal rate: what the device was asked for and granted, not a
/// measurement against any other clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamSpec<'a> {
    rate_hz: u32,
    format: SampleFormat,
    roles: &'a [ChannelRole],
}

impl<'a> StreamSpec<'a> {
    /// Refuses a nominal rate of 0, no roles, and a role named twice.
    pub fn new(
        rate_hz: u32,
        format: SampleFormat,
        roles: &'a [ChannelRole],
    ) -> Result<Self, SpecError> {
        if rate_hz == 0 {
            return Err(SpecError::ZeroRate);
        }
        if roles.is_empty() {
            return Err(SpecError::NoRoles);
        }
        for (i, role) in roles.iter().enumerate() {
            if roles[..i].contains(role) {
                return Err(SpecError::RoleTwice(*role));
            }
        }
        Ok(Self {
            rate_hz,
            format,
            roles,
        })
    }

    /// The nominal rate of the stream's clock, in frames per second.
    pub fn rate_hz(&self) -> u32 {
        self.rate_hz
    }

    pub fn format(&self) -> SampleFormat {
        self.format
    }

    /// Role `i` describes interleave position `i`.
    pub fn roles(&self) -> &'a [ChannelRole] {
        self.roles
    }

    pub fn channels(&self) -> usize {
        self.roles.len()
    }

    /// Bytes one frame, one sample instant across every channel, takes.
    pub fn frame_bytes(&self) -> usize {
        self.roles.len() * self.format.bytes_per_sample()
    }
}

/// Why a stream's description was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecError {
    ZeroRate,
    NoRoles,
    RoleTwice(ChannelRole),
}

impl fmt::Display for SpecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroRate => f.write_str("a stream's rate is at least 1 Hz"),
            Self::NoRoles => f.write_str("a stream has at least one channel"),
            Self::RoleTwice(role) => write!(f, "the role {role} is named twice"),
        }
    }
}

impl std::error::Error for SpecError {}

/// One stretch of a stream: the source's own samples, interleaved, in the
/// format the source delivered them, borrowed from the buffer they were
/// captured into, and where in the stream they start.
///
/// Its indices are frames of the capture stream's clock, counted from 0 at
/// the capture's open, in the epoch the capturing process is in. A block
/// carries no stream key, no epoch and no clock reading; [`new`](Self::new)
/// takes any index and its caller vouches for it. Its frames follow one
/// another with none lost between: no break and no loss lies inside a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputBlock<'a> {
    spec: StreamSpec<'a>,
    first_frame: u64,
    bytes: &'a [u8],
}

impl<'a> InputBlock<'a> {
    /// Refuses no bytes and a length that is not a whole number of frames.
    pub fn new(
        spec: StreamSpec<'a>,
        first_frame: u64,
        bytes: &'a [u8],
    ) -> Result<Self, BlockError> {
        if bytes.is_empty() {
            return Err(BlockError::NoBytes);
        }
        let frame_bytes = spec.frame_bytes();
        if !bytes.len().is_multiple_of(frame_bytes) {
            return Err(BlockError::PartialFrame {
                bytes: bytes.len(),
                frame_bytes,
            });
        }
        Ok(Self {
            spec,
            first_frame,
            bytes,
        })
    }

    pub fn spec(&self) -> StreamSpec<'a> {
        self.spec
    }

    /// The stream index of the block's first frame, counted from the stream's
    /// start: a count of the capture clock in its epoch.
    pub fn first_frame(&self) -> u64 {
        self.first_frame
    }

    /// The number of frames the block holds, a count of the capture clock.
    pub fn frames(&self) -> usize {
        self.bytes.len() / self.spec.frame_bytes()
    }

    /// The stream index one past the block's last frame.
    pub fn end_frame(&self) -> u64 {
        self.first_frame + self.frames() as u64
    }

    /// The samples as the source delivered them.
    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    /// Writes channel `c` of the block to `out[c]`, as `f32` scaled so that the
    /// most negative sample is `-1.0`.
    ///
    /// `out` holds one slice per channel in interleave order, each
    /// [`frames`](Self::frames) long; a wrong count or length is refused before
    /// anything is written. An S16 output is exact and in `[-1, 1)`. An S32
    /// output is in `[-1, 1]`: the sample is rounded to the nearest `f32`, which
    /// holds 24 bits, so samples from 2147483584 up to `i32::MAX` come out as
    /// exactly `1.0`. One pass over the bytes, no allocation.
    ///
    /// The output carries no index: `out[c][i]` is frame `first_frame + i` of
    /// the block's stream, on its clock, and placing it there is the caller's.
    pub fn to_planar_f32(&self, out: &mut [&mut [f32]]) -> Result<(), ConvertError> {
        let channels = self.spec.channels();
        if out.len() != channels {
            return Err(ConvertError::Channels {
                expected: channels,
                got: out.len(),
            });
        }
        let frames = self.frames();
        if let Some((channel, o)) = out.iter().enumerate().find(|(_, o)| o.len() != frames) {
            return Err(ConvertError::Frames {
                channel,
                expected: frames,
                got: o.len(),
            });
        }
        let scale = (1.0 / self.spec.format.full_scale()) as f32;
        for_each_sample(
            self.bytes,
            self.spec.format,
            channels,
            |frame, channel, v| {
                out[channel][frame] = v as f32 * scale;
            },
        );
        Ok(())
    }

    /// Writes frames `from .. from + out.len()` of channel `channel` to `out`,
    /// scaled as [`to_planar_f32`](Self::to_planar_f32) scales, to the bit.
    ///
    /// A channel not below the block's count and a range that ends past the
    /// block are refused before anything is written. One strided pass over
    /// the bytes of the range, no allocation.
    ///
    /// `from` and `out.len()` count frames of the block's clock from the
    /// block's first frame; `from` is not a stream index. The output carries
    /// no index: `out[i]` is frame `first_frame + from + i` of the block's
    /// stream, on its clock, and placing it there is the caller's.
    pub fn channel_to_f32(
        &self,
        channel: usize,
        from: usize,
        out: &mut [f32],
    ) -> Result<(), ConvertError> {
        let channels = self.spec.channels();
        if channel >= channels {
            return Err(ConvertError::NoChannel { channel, channels });
        }
        let frames = self.frames();
        let len = out.len();
        let to = match from.checked_add(len) {
            Some(to) if to <= frames => to,
            _ => return Err(ConvertError::Range { from, len, frames }),
        };
        let frame_bytes = self.spec.frame_bytes();
        let rows = self.bytes[from * frame_bytes..to * frame_bytes].chunks_exact(frame_bytes);
        let scale = (1.0 / self.spec.format.full_scale()) as f32;
        match self.spec.format {
            SampleFormat::S16Le => {
                let at = 2 * channel;
                for (o, row) in out.iter_mut().zip(rows) {
                    let v = i32::from(i16::from_le_bytes([row[at], row[at + 1]]));
                    *o = v as f32 * scale;
                }
            }
            SampleFormat::S32Le => {
                let at = 4 * channel;
                for (o, row) in out.iter_mut().zip(rows) {
                    let v = i32::from_le_bytes([row[at], row[at + 1], row[at + 2], row[at + 3]]);
                    *o = v as f32 * scale;
                }
            }
        }
        Ok(())
    }
}

/// Writes `input`, samples of full scale 1 as
/// [`InputBlock::to_planar_f32`] scales S16, to `out` as S16 at `gain`: each
/// sample times 32 768 times `gain`, in `f64`, rounded to nearest, saturated
/// to the 16-bit range. Returns how many samples were saturated.
///
/// `f64::from(x) * 32768.0` is exact, so at a `gain` of 1 a sample that
/// `to_planar_f32` made from S16 comes back to that S16 sample, and at any
/// gain the result is `round(s16 * gain)`, saturated, of the original.
///
/// Refuses, before anything is written, an `out` of another length than
/// `input`, a `gain` that is not finite and an input sample that is not
/// finite. One pass after the check, no allocation.
///
/// It takes samples and no index: `out[i]` is `input[i]`, of whatever frame
/// that is, and it assumes nothing of one call after another.
pub fn f32_to_s16(input: &[f32], gain: f64, out: &mut [i16]) -> Result<u64, ConvertError> {
    if out.len() != input.len() {
        return Err(ConvertError::Lengths {
            input: input.len(),
            output: out.len(),
        });
    }
    if !gain.is_finite() {
        return Err(ConvertError::Gain);
    }
    if let Some(at) = input.iter().position(|x| !x.is_finite()) {
        return Err(ConvertError::NonFinite { at });
    }
    let mut saturated = 0;
    for (o, &x) in out.iter_mut().zip(input) {
        *o = to_s16(
            f64::from(x) * SampleFormat::S16Le.full_scale() * gain,
            &mut saturated,
        );
    }
    Ok(saturated)
}

/// Multiplies every sample of `samples` by `gain`, in place: each sample
/// times `gain`, in `f64`, rounded to nearest, saturated to the 16-bit range,
/// as [`f32_to_s16`] converts. Returns how many samples were saturated.
///
/// Refuses a `gain` that is not finite before anything is written. One pass,
/// no allocation.
///
/// It takes samples and no index: each sample is gained where it is, of
/// whatever frame that is, and it assumes nothing of one call after another.
pub fn gain_s16(samples: &mut [i16], gain: f64) -> Result<u64, ConvertError> {
    if !gain.is_finite() {
        return Err(ConvertError::Gain);
    }
    let mut saturated = 0;
    for s in samples.iter_mut() {
        *s = to_s16(f64::from(*s) * gain, &mut saturated);
    }
    Ok(saturated)
}

/// `v` rounded to nearest and saturated to the 16-bit range; a saturated
/// sample is counted in `saturated`.
fn to_s16(v: f64, saturated: &mut u64) -> i16 {
    let v = v.round();
    if v > f64::from(i16::MAX) {
        *saturated += 1;
        i16::MAX
    } else if v < f64::from(i16::MIN) {
        *saturated += 1;
        i16::MIN
    } else {
        v as i16
    }
}

/// Calls `f(frame, channel, sample)` for every sample of `bytes`, in memory
/// order. `bytes` is a whole number of frames of `channels` samples.
pub(crate) fn for_each_sample(
    bytes: &[u8],
    format: SampleFormat,
    channels: usize,
    mut f: impl FnMut(usize, usize, i32),
) {
    match format {
        SampleFormat::S16Le => {
            for (frame, samples) in bytes.chunks_exact(2 * channels).enumerate() {
                for (channel, s) in samples.as_chunks::<2>().0.iter().enumerate() {
                    f(frame, channel, i32::from(i16::from_le_bytes(*s)));
                }
            }
        }
        SampleFormat::S32Le => {
            for (frame, samples) in bytes.chunks_exact(4 * channels).enumerate() {
                for (channel, s) in samples.as_chunks::<4>().0.iter().enumerate() {
                    f(frame, channel, i32::from_le_bytes(*s));
                }
            }
        }
    }
}

/// Why bytes were refused as a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockError {
    NoBytes,
    PartialFrame { bytes: usize, frame_bytes: usize },
}

impl fmt::Display for BlockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoBytes => f.write_str("a block has at least one frame"),
            Self::PartialFrame { bytes, frame_bytes } => write!(
                f,
                "{bytes} bytes are not a whole number of {frame_bytes}-byte frames"
            ),
        }
    }
}

impl std::error::Error for BlockError {}

/// Why output buffers were refused by [`InputBlock::to_planar_f32`] or
/// [`InputBlock::channel_to_f32`], or samples by [`f32_to_s16`] or
/// [`gain_s16`].
///
/// Its frame counts are of the block's clock; `Range::from` is counted from
/// the block's first frame and is not a stream index. `Lengths` and
/// `NonFinite` count samples of one call's slices and are not indices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConvertError {
    /// The output holds `output` samples for an input of `input`.
    Lengths { input: usize, output: usize },
    /// The gain is NaN or infinite.
    Gain,
    /// Input sample `at` is NaN or infinite.
    NonFinite { at: usize },
    /// The number of output slices is not the block's channel count.
    Channels { expected: usize, got: usize },
    /// Output slice `channel` is not the block's frame count long.
    Frames {
        channel: usize,
        expected: usize,
        got: usize,
    },
    /// The channel asked for is not below the block's count.
    NoChannel { channel: usize, channels: usize },
    /// `len` frames from frame `from` of the block end past its `frames`.
    Range {
        from: usize,
        len: usize,
        frames: usize,
    },
}

impl fmt::Display for ConvertError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Lengths { input, output } => {
                write!(f, "{output} output samples for {input} input samples")
            }
            Self::Gain => f.write_str("the gain is not finite"),
            Self::NonFinite { at } => write!(f, "input sample {at} is not finite"),
            Self::Channels { expected, got } => {
                write!(f, "{got} output channels for a block of {expected}")
            }
            Self::Frames {
                channel,
                expected,
                got,
            } => write!(
                f,
                "output channel {channel} holds {got} frames for a block of {expected}"
            ),
            Self::NoChannel { channel, channels } => {
                write!(f, "channel {channel} of a block of {channels} channels")
            }
            Self::Range { from, len, frames } => write!(
                f,
                "{len} frames from frame {from} end past a block of {frames}"
            ),
        }
    }
}

impl std::error::Error for ConvertError {}

/// Why samples were lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LossCause {
    /// The source produced samples faster than they were taken.
    Overrun,
    /// The source was suspended.
    Suspend,
    /// A transfer from the source failed for any other reason.
    TransferError,
}

impl LossCause {
    /// `overrun`, `suspend` or `transfer_error`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Overrun => "overrun",
            Self::Suspend => "suspend",
            Self::TransferError => "transfer_error",
        }
    }
}

impl fmt::Display for LossCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Why a block the capture delivered was not handed to what runs behind it.
///
/// Every name starts `dropped_`: the block's audio was dropped, though the
/// capture delivered it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropCause {
    /// The queue behind the capture had no free place when the block was
    /// offered.
    QueueFull,
    /// Notices of earlier events, drops or the capture's gaps, were still
    /// waiting for a place, and a block is taken only after them. The block
    /// may have found a free place: it was dropped to keep order.
    CatchingUp,
    /// A replay only: the recording says the live front end dropped the block
    /// and not why.
    CauseNotRecorded,
    /// A replay only: the recorder dropped the block, so its frames are not
    /// in the recording.
    ByRecorder,
}

impl DropCause {
    /// `dropped_queue_full`, `dropped_catching_up`,
    /// `dropped_cause_not_recorded` or `dropped_by_recorder`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::QueueFull => "dropped_queue_full",
            Self::CatchingUp => "dropped_catching_up",
            Self::CauseNotRecorded => "dropped_cause_not_recorded",
            Self::ByRecorder => "dropped_by_recorder",
        }
    }
}

impl fmt::Display for DropCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Samples a stream lost, reported between the blocks around it.
///
/// `at_frame` is the stream index of the first missing frame, a count of the
/// capture clock in its epoch. `frames: None` is a loss whose length is not
/// known, a break of the capture clock: the stream's index does not advance
/// over it, and the next block starts at `at_frame`. The epoch does not
/// change and every index stays unique, but across a break the index no
/// longer measures elapsed time, so an offset to any other clock has to be
/// found again; the rate is not affected. `frames: Some(n)` is a measured
/// loss, of known length: the next block starts at `at_frame + n`, and the
/// index still tracks time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gap {
    pub at_frame: u64,
    pub frames: Option<u64>,
    pub cause: LossCause,
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIX: [ChannelRole; 6] = [
        ChannelRole::Beam { index: 0 },
        ChannelRole::Beam { index: 1 },
        ChannelRole::Microphone { index: 0 },
        ChannelRole::Microphone { index: 1 },
        ChannelRole::Microphone { index: 2 },
        ChannelRole::Microphone { index: 3 },
    ];
    const TWO: [ChannelRole; 2] = [
        ChannelRole::Microphone { index: 0 },
        ChannelRole::PlaybackReference,
    ];

    fn s16(samples: &[i16]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    fn s32(samples: &[i32]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    #[test]
    fn a_spec_refuses_a_zero_rate_no_roles_and_a_role_twice() {
        assert_eq!(
            StreamSpec::new(0, SampleFormat::S16Le, &SIX),
            Err(SpecError::ZeroRate)
        );
        assert_eq!(
            StreamSpec::new(16000, SampleFormat::S16Le, &[]),
            Err(SpecError::NoRoles)
        );
        let twice = [
            ChannelRole::Microphone { index: 0 },
            ChannelRole::Beam { index: 0 },
            ChannelRole::Microphone { index: 0 },
        ];
        assert_eq!(
            StreamSpec::new(16000, SampleFormat::S16Le, &twice),
            Err(SpecError::RoleTwice(ChannelRole::Microphone { index: 0 }))
        );
        let spec = StreamSpec::new(16000, SampleFormat::S32Le, &SIX).unwrap();
        assert_eq!(spec.channels(), 6);
        assert_eq!(spec.frame_bytes(), 24);
        assert_eq!(spec.roles(), &SIX);
    }

    #[test]
    fn a_block_refuses_no_bytes_and_a_partial_frame() {
        let spec = StreamSpec::new(16000, SampleFormat::S16Le, &SIX).unwrap();
        assert_eq!(InputBlock::new(spec, 0, &[]), Err(BlockError::NoBytes));
        assert_eq!(
            InputBlock::new(spec, 0, &[0; 13]),
            Err(BlockError::PartialFrame {
                bytes: 13,
                frame_bytes: 12
            })
        );
        let bytes = [0; 36];
        let block = InputBlock::new(spec, 100, &bytes).unwrap();
        assert_eq!(block.frames(), 3);
        assert_eq!(block.first_frame(), 100);
        assert_eq!(block.end_frame(), 103);
        assert_eq!(block.bytes().len(), 36);
        assert_eq!(block.spec(), spec);
    }

    #[test]
    fn formats_and_roles_read_back_what_they_write() {
        for format in [SampleFormat::S16Le, SampleFormat::S32Le] {
            assert_eq!(format.to_string().parse(), Ok(format));
        }
        assert_eq!(SampleFormat::S16Le.name(), "s16_le");
        assert_eq!(SampleFormat::S32Le.name(), "s32_le");
        for role in SIX.iter().chain(&TWO).chain(&[
            ChannelRole::Microphone { index: 255 },
            ChannelRole::Beam { index: 10 },
        ]) {
            assert_eq!(role.to_string().parse(), Ok(*role));
        }
        assert_eq!(
            "beam0".parse(),
            Ok(ChannelRole::Beam { index: 0 }),
            "the Flex's first channel"
        );
        assert_eq!("reference".parse(), Ok(ChannelRole::PlaybackReference));
    }

    #[test]
    fn names_that_are_no_format_or_role_are_refused() {
        for s in ["", "s16", "S16_LE", "s24_le", "s16_le "] {
            assert_eq!(
                s.parse::<SampleFormat>(),
                Err(ParseError::NotAFormat),
                "{s:?}"
            );
        }
        for s in [
            "",
            "mic",
            "beam",
            "mic256",
            "mic01",
            "mic+1",
            "mic-1",
            "Mic0",
            "mic 0",
            "ref",
            "reference0",
            "speaker0",
        ] {
            assert_eq!(s.parse::<ChannelRole>(), Err(ParseError::NotARole), "{s:?}");
        }
    }

    #[test]
    fn s16_converts_exactly_with_full_scale_negative_at_minus_one() {
        let spec = StreamSpec::new(16000, SampleFormat::S16Le, &SIX).unwrap();
        let samples = [
            i16::MIN,
            i16::MAX,
            0,
            1,
            -1,
            16384, //
            -16384,
            2,
            3,
            4,
            5,
            6,
        ];
        let bytes = s16(&samples);
        let block = InputBlock::new(spec, 0, &bytes).unwrap();
        let mut planes = [[9.0f32; 2]; 6];
        let mut out: Vec<&mut [f32]> = planes.iter_mut().map(|p| &mut p[..]).collect();
        block.to_planar_f32(&mut out).unwrap();
        let s = 1.0 / 32768.0;
        assert_eq!(planes[0], [-1.0, -0.5]);
        assert_eq!(planes[1], [32767.0 * s, 2.0 * s]);
        assert!(planes[1][0] < 1.0);
        assert_eq!(planes[2], [0.0, 3.0 * s]);
        assert_eq!(planes[3], [s, 4.0 * s]);
        assert_eq!(planes[4], [-s, 5.0 * s]);
        assert_eq!(planes[5], [0.5, 6.0 * s]);
    }

    #[test]
    fn s32_converts_to_the_nearest_f32_with_full_scale_at_one() {
        let spec = StreamSpec::new(16000, SampleFormat::S32Le, &TWO).unwrap();
        let samples = [
            i32::MIN,
            i32::MAX,
            2147483520,
            1 << 30,
            -(1 << 30),
            2147483584,
            0,
            256,
        ];
        let bytes = s32(&samples);
        let block = InputBlock::new(spec, 0, &bytes).unwrap();
        let mut mic = [0.0f32; 4];
        let mut reference = [0.0f32; 4];
        block
            .to_planar_f32(&mut [&mut mic, &mut reference])
            .unwrap();
        assert_eq!(mic, [-1.0, 2147483520.0 / 2147483648.0, -0.5, 0.0]);
        assert_eq!(reference, [1.0, 0.5, 1.0, 256.0 / 2147483648.0]);
        assert!(mic[1] < 1.0, "the largest S32 an f32 holds under 2^31");
    }

    #[test]
    fn wrong_outputs_are_refused_and_left_untouched() {
        let spec = StreamSpec::new(16000, SampleFormat::S16Le, &TWO).unwrap();
        let bytes = s16(&[100, 200, 300, 400]);
        let block = InputBlock::new(spec, 0, &bytes).unwrap();
        let mut a = [7.0f32; 2];
        let mut b = [7.0f32; 2];
        let mut c = [7.0f32; 2];
        assert_eq!(
            block.to_planar_f32(&mut [&mut a, &mut b, &mut c]),
            Err(ConvertError::Channels {
                expected: 2,
                got: 3
            })
        );
        let mut short = [7.0f32; 1];
        assert_eq!(
            block.to_planar_f32(&mut [&mut a, &mut short]),
            Err(ConvertError::Frames {
                channel: 1,
                expected: 2,
                got: 1
            })
        );
        assert_eq!(a, [7.0; 2]);
        assert_eq!(b, [7.0; 2]);
        assert_eq!(short, [7.0]);
    }

    /// Each channel of `block` converted whole by `to_planar_f32`.
    fn planes(block: &InputBlock<'_>) -> Vec<Vec<f32>> {
        let mut planes = vec![vec![0.0f32; block.frames()]; block.spec().channels()];
        let mut out: Vec<&mut [f32]> = planes.iter_mut().map(|p| &mut p[..]).collect();
        block.to_planar_f32(&mut out).unwrap();
        planes
    }

    #[test]
    fn one_channel_over_a_range_is_to_planar_f32s_channel_in_s16_and_s32() {
        let frames = 7;
        let s16_bytes = s16(&(0..frames * SIX.len())
            .map(|i| (i as i16).wrapping_mul(4099))
            .chain([i16::MIN, i16::MAX].into_iter().cycle().take(SIX.len()))
            .collect::<Vec<_>>());
        let s32_bytes = s32(&(0..frames * TWO.len())
            .map(|i| (i as i32).wrapping_mul(0x2468_ACE1))
            .chain([i32::MIN, i32::MAX])
            .collect::<Vec<_>>());
        let s16_spec = StreamSpec::new(16000, SampleFormat::S16Le, &SIX).unwrap();
        let s32_spec = StreamSpec::new(16000, SampleFormat::S32Le, &TWO).unwrap();
        for block in [
            InputBlock::new(s16_spec, 40, &s16_bytes).unwrap(),
            InputBlock::new(s32_spec, 40, &s32_bytes).unwrap(),
        ] {
            let whole = planes(&block);
            let n = block.frames();
            for (channel, plane) in whole.iter().enumerate() {
                let mut out = vec![9.0f32; n];
                block.channel_to_f32(channel, 0, &mut out).unwrap();
                let bits = |p: &[f32]| p.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
                assert_eq!(bits(&out), bits(plane), "channel {channel}");
                for from in 0..=n {
                    for len in 0..=n - from {
                        let mut out = vec![9.0f32; len];
                        block.channel_to_f32(channel, from, &mut out).unwrap();
                        assert_eq!(out[..], plane[from..from + len], "{channel} {from} {len}");
                    }
                }
            }
        }
    }

    #[test]
    fn one_channel_refuses_a_channel_and_a_range_and_writes_nothing() {
        let spec = StreamSpec::new(16000, SampleFormat::S16Le, &TWO).unwrap();
        let bytes = s16(&[100, 200, 300, 400, 500, 600]);
        let block = InputBlock::new(spec, 0, &bytes).unwrap();
        let mut out = [7.0f32; 2];
        assert_eq!(
            block.channel_to_f32(2, 0, &mut out),
            Err(ConvertError::NoChannel {
                channel: 2,
                channels: 2
            })
        );
        assert_eq!(
            block.channel_to_f32(1, 2, &mut out),
            Err(ConvertError::Range {
                from: 2,
                len: 2,
                frames: 3
            })
        );
        assert_eq!(
            block.channel_to_f32(0, usize::MAX, &mut out),
            Err(ConvertError::Range {
                from: usize::MAX,
                len: 2,
                frames: 3
            })
        );
        assert_eq!(out, [7.0; 2]);
        block.channel_to_f32(1, 1, &mut out).unwrap();
        let s = 1.0 / 32768.0;
        assert_eq!(out, [400.0 * s, 600.0 * s]);
        assert!(
            !ConvertError::Range {
                from: 2,
                len: 2,
                frames: 3
            }
            .to_string()
            .is_empty()
        );
    }

    /// Every S16 value, converted by a one-channel block as `to_planar_f32`
    /// converts it.
    fn every_s16() -> (Vec<i16>, Vec<f32>) {
        let samples: Vec<i16> = (i16::MIN..=i16::MAX).collect();
        let roles = [ChannelRole::Microphone { index: 0 }];
        let spec = StreamSpec::new(16000, SampleFormat::S16Le, &roles).unwrap();
        let bytes = s16(&samples);
        let block = InputBlock::new(spec, 0, &bytes).unwrap();
        let mut plane = vec![0.0f32; samples.len()];
        block.to_planar_f32(&mut [&mut plane[..]]).unwrap();
        (samples, plane)
    }

    #[test]
    fn f32_to_s16_at_gain_1_inverts_the_block_conversion_for_every_value() {
        let (samples, plane) = every_s16();
        let mut back = vec![0i16; plane.len()];
        assert_eq!(f32_to_s16(&plane, 1.0, &mut back), Ok(0));
        assert_eq!(back, samples);
    }

    #[test]
    fn f32_to_s16_is_the_rounded_product_saturated_at_any_gain() {
        let (samples, plane) = every_s16();
        let mut back = vec![0i16; plane.len()];
        for gain in [0.5f64, 10f64.powf(10.0 / 20.0), 10.0, 0.0, -1.0] {
            let saturated = f32_to_s16(&plane, gain, &mut back).unwrap();
            let mut want_saturated = 0u64;
            for (&s, &b) in samples.iter().zip(&back) {
                let v = (f64::from(s) * gain).round();
                let want = if v > 32767.0 {
                    want_saturated += 1;
                    i16::MAX
                } else if v < -32768.0 {
                    want_saturated += 1;
                    i16::MIN
                } else {
                    v as i16
                };
                assert_eq!(b, want, "sample {s} at gain {gain}");
            }
            assert_eq!(saturated, want_saturated, "gain {gain}");
        }
    }

    #[test]
    fn f32_to_s16_counts_what_it_saturates() {
        let input = [0.5f32, -0.5, 0.25, -0.75, 0.0];
        let mut out = [0i16; 5];
        assert_eq!(f32_to_s16(&input, 2.0, &mut out), Ok(2));
        assert_eq!(out, [i16::MAX, i16::MIN, 16384, i16::MIN, 0]);
        // Exactly full scale at 1 is one past i16::MAX.
        let mut one = [0i16; 2];
        assert_eq!(f32_to_s16(&[1.0, -1.0], 1.0, &mut one), Ok(1));
        assert_eq!(one, [i16::MAX, i16::MIN]);
    }

    #[test]
    fn f32_to_s16_refusals_write_nothing() {
        let mut out = [7i16; 3];
        assert_eq!(
            f32_to_s16(&[0.1, 0.2], 1.0, &mut out),
            Err(ConvertError::Lengths {
                input: 2,
                output: 3
            })
        );
        for gain in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                f32_to_s16(&[0.1, 0.2, 0.3], gain, &mut out),
                Err(ConvertError::Gain)
            );
        }
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(
                f32_to_s16(&[0.1, 0.2, bad], 1.0, &mut out),
                Err(ConvertError::NonFinite { at: 2 })
            );
        }
        assert_eq!(out, [7; 3]);
        assert_eq!(
            ConvertError::Lengths {
                input: 2,
                output: 3
            }
            .to_string(),
            "3 output samples for 2 input samples"
        );
        assert_eq!(ConvertError::Gain.to_string(), "the gain is not finite");
        assert_eq!(
            ConvertError::NonFinite { at: 2 }.to_string(),
            "input sample 2 is not finite"
        );
    }

    #[test]
    fn gain_s16_at_gain_1_is_the_identity_for_every_value() {
        let (samples, _) = every_s16();
        let mut gained = samples.clone();
        assert_eq!(gain_s16(&mut gained, 1.0), Ok(0));
        assert_eq!(gained, samples);
    }

    #[test]
    fn gain_s16_equals_f32_to_s16_of_the_same_samples_at_any_gain() {
        let (samples, plane) = every_s16();
        let mut want = vec![0i16; plane.len()];
        for gain in [0.5f64, 10f64.powf(10.0 / 20.0), 10.0, 0.0, -1.0, 1e300] {
            let want_saturated = f32_to_s16(&plane, gain, &mut want).unwrap();
            let mut gained = samples.clone();
            assert_eq!(gain_s16(&mut gained, gain), Ok(want_saturated), "{gain}");
            assert_eq!(gained, want, "gain {gain}");
        }
    }

    #[test]
    fn gain_s16_rounds_to_nearest_and_counts_what_it_saturates() {
        let mut samples = [1i16, -1, 3, -3, 20000, -20000, 0];
        assert_eq!(gain_s16(&mut samples, 0.5), Ok(0));
        // 0.5 and 1.5 round away from zero.
        assert_eq!(samples, [1, -1, 2, -2, 10000, -10000, 0]);
        let mut loud = [20000i16, -20000, 16383, -16384, 0];
        assert_eq!(gain_s16(&mut loud, 2.0), Ok(2));
        assert_eq!(loud, [i16::MAX, i16::MIN, 32766, i16::MIN, 0]);
    }

    #[test]
    fn gain_s16_refuses_a_gain_that_is_not_finite_and_writes_nothing() {
        let mut samples = [7i16, -7, 0];
        for gain in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(gain_s16(&mut samples, gain), Err(ConvertError::Gain));
        }
        assert_eq!(samples, [7, -7, 0]);
    }

    #[test]
    fn loss_causes_are_named_in_snake_case() {
        assert_eq!(LossCause::Overrun.name(), "overrun");
        assert_eq!(LossCause::Suspend.name(), "suspend");
        assert_eq!(LossCause::TransferError.to_string(), "transfer_error");
    }

    #[test]
    fn drop_causes_are_named_as_audio_dropped() {
        assert_eq!(DropCause::QueueFull.name(), "dropped_queue_full");
        assert_eq!(DropCause::CatchingUp.name(), "dropped_catching_up");
        assert_eq!(
            DropCause::CauseNotRecorded.name(),
            "dropped_cause_not_recorded"
        );
        assert_eq!(DropCause::ByRecorder.to_string(), "dropped_by_recorder");
    }
}
