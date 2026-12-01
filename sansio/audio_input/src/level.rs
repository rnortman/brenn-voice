//! Each channel's level over an interval, read from blocks in their source
//! format.

use std::fmt;

use crate::block::{InputBlock, SampleFormat, StreamSpec, for_each_sample};

/// One channel's samples over an interval.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ChannelLevel {
    /// The smallest sample, in the source's integer units; 0 over no frames.
    pub min: i32,
    /// The largest sample, in the source's integer units; 0 over no frames.
    pub max: i32,
    /// The sum of the squares of the samples scaled to full scale, as
    /// [`InputBlock::to_planar_f32`] scales them.
    pub sum_squares: f64,
    /// The largest magnitude of a sample scaled to full scale, as
    /// `sum_squares`' samples are.
    pub peak: f64,
    /// Frames of the blocks read into this level: a count of frames, which is
    /// a duration only at the stream's nominal rate and only where no gap lay
    /// between the blocks.
    pub frames: u64,
}

impl ChannelLevel {
    /// [`peak`](Self::peak) in dB relative to full scale. `None` over no
    /// frames and for digital silence.
    pub fn peak_dbfs(&self) -> Option<f32> {
        if self.frames == 0 || self.peak == 0.0 {
            return None;
        }
        Some((20.0 * self.peak.log10()) as f32)
    }

    /// The root mean square of the samples, in dB relative to full scale.
    /// `None` over no frames and for digital silence.
    pub fn rms_dbfs(&self) -> Option<f32> {
        if self.frames == 0 || self.sum_squares == 0.0 {
            return None;
        }
        let rms = (self.sum_squares / self.frames as f64).sqrt();
        Some((20.0 * rms.log10()) as f32)
    }
}

/// Reads blocks into one [`ChannelLevel`] per channel, held in storage the
/// caller supplies, over intervals of a number of frames.
///
/// An interval is a count of the frames of the blocks given, a duration only
/// at the stream's nominal rate; it reads no index, so it spans a gap between
/// two blocks as if none were there.
#[derive(Debug)]
pub struct LevelMeter<'m> {
    levels: &'m mut [ChannelLevel],
    format: SampleFormat,
    interval_frames: u64,
    in_interval: u64,
}

impl<'m> LevelMeter<'m> {
    /// `levels` holds one level per channel of `spec`. The storage is reset.
    pub fn new(
        levels: &'m mut [ChannelLevel],
        spec: &StreamSpec<'_>,
        interval_frames: u64,
    ) -> Result<Self, LevelError> {
        if levels.len() != spec.channels() {
            return Err(LevelError::Channels {
                expected: spec.channels(),
                got: levels.len(),
            });
        }
        if interval_frames == 0 {
            return Err(LevelError::ZeroInterval);
        }
        let mut meter = Self {
            levels,
            format: spec.format(),
            interval_frames,
            in_interval: 0,
        };
        meter.reset();
        Ok(meter)
    }

    /// Reads `block` into the levels. `true` when the interval is complete:
    /// the first block that reaches the interval's frame count completes it,
    /// and a block is never split. Until [`reset`](Self::reset), every later
    /// block adds to the levels and returns `true` again.
    pub fn add(&mut self, block: &InputBlock<'_>) -> Result<bool, LevelError> {
        let spec = block.spec();
        if spec.channels() != self.levels.len() || spec.format() != self.format {
            return Err(LevelError::Block);
        }
        for level in self.levels.iter_mut().filter(|l| l.frames == 0) {
            level.min = i32::MAX;
            level.max = i32::MIN;
        }
        let scale = 1.0 / self.format.full_scale();
        let levels = &mut *self.levels;
        for_each_sample(block.bytes(), self.format, levels.len(), |_, channel, v| {
            let level = &mut levels[channel];
            level.min = level.min.min(v);
            level.max = level.max.max(v);
            let x = f64::from(v) * scale;
            level.sum_squares += x * x;
            level.peak = level.peak.max(x.abs());
        });
        let frames = block.frames() as u64;
        for level in self.levels.iter_mut() {
            level.frames += frames;
        }
        self.in_interval += frames;
        Ok(self.in_interval >= self.interval_frames)
    }

    /// The levels over the interval so far, one per channel in interleave
    /// order.
    pub fn levels(&self) -> &[ChannelLevel] {
        self.levels
    }

    /// Starts a new interval.
    pub fn reset(&mut self) {
        self.levels.fill(ChannelLevel::default());
        self.in_interval = 0;
    }
}

/// Why a meter or a block was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LevelError {
    /// The level storage does not hold one level per channel.
    Channels {
        expected: usize,
        got: usize,
    },
    ZeroInterval,
    /// The block's channel count or format is not the meter's.
    Block,
}

impl fmt::Display for LevelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Channels { expected, got } => {
                write!(f, "{got} levels for a stream of {expected} channels")
            }
            Self::ZeroInterval => f.write_str("a level interval is at least one frame"),
            Self::Block => f.write_str("the block's channels or format are not the meter's"),
        }
    }
}

impl std::error::Error for LevelError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::ChannelRole;

    const TWO: [ChannelRole; 2] = [
        ChannelRole::Microphone { index: 0 },
        ChannelRole::Microphone { index: 1 },
    ];

    fn s16(samples: &[i16]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn a_known_block_reads_its_min_max_and_rms() {
        let spec = StreamSpec::new(16000, SampleFormat::S16Le, &TWO).unwrap();
        // Channel 0: ±16384, half scale. Channel 1: silence.
        let bytes = s16(&[16384, 0, -16384, 0, 16384, 0, -16384, 0]);
        let block = InputBlock::new(spec, 0, &bytes).unwrap();
        let mut storage = [ChannelLevel::default(); 2];
        let mut meter = LevelMeter::new(&mut storage, &spec, 100).unwrap();
        assert_eq!(meter.add(&block), Ok(false));
        let [a, b] = meter.levels() else {
            unreachable!()
        };
        assert_eq!((a.min, a.max, a.frames), (-16384, 16384, 4));
        assert_eq!(a.sum_squares, 1.0);
        assert_eq!(a.peak, 0.5);
        assert!(close(a.peak_dbfs().unwrap(), -6.0206));
        assert!(close(a.rms_dbfs().unwrap(), -6.0206));
        assert_eq!((b.min, b.max, b.frames), (0, 0, 4));
        assert_eq!(b.peak_dbfs(), None, "digital silence");
        assert_eq!(b.rms_dbfs(), None, "digital silence");
    }

    #[test]
    fn a_level_built_by_hand_reads_in_its_own_fields() {
        let level = ChannelLevel {
            min: -100,
            max: 100,
            sum_squares: 0.0,
            peak: 0.0,
            frames: 10,
        };
        assert_eq!(level.peak_dbfs(), None);
        let level = ChannelLevel {
            peak: 0.1,
            sum_squares: 0.1,
            ..level
        };
        assert!(close(level.peak_dbfs().unwrap(), -20.0));
        assert!(close(level.rms_dbfs().unwrap(), -20.0));
    }

    #[test]
    fn s32_full_scale_is_zero_dbfs() {
        let roles = [ChannelRole::Beam { index: 0 }];
        let spec = StreamSpec::new(16000, SampleFormat::S32Le, &roles).unwrap();
        let bytes: Vec<u8> = [i32::MIN, i32::MIN]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        let block = InputBlock::new(spec, 0, &bytes).unwrap();
        let mut storage = [ChannelLevel::default()];
        let mut meter = LevelMeter::new(&mut storage, &spec, 2).unwrap();
        assert_eq!(meter.add(&block), Ok(true));
        let level = meter.levels()[0];
        assert_eq!((level.min, level.max), (i32::MIN, i32::MIN));
        assert_eq!(level.peak_dbfs(), Some(0.0));
        assert_eq!(level.rms_dbfs(), Some(0.0));
    }

    #[test]
    fn the_interval_completes_on_the_block_that_reaches_it() {
        let spec = StreamSpec::new(16000, SampleFormat::S16Le, &TWO).unwrap();
        let bytes = s16(&[1, -2, 3, -4, 5, -6]);
        let block = InputBlock::new(spec, 0, &bytes).unwrap();
        let mut storage = [ChannelLevel::default(); 2];
        let mut meter = LevelMeter::new(&mut storage, &spec, 7).unwrap();
        assert_eq!(meter.add(&block), Ok(false));
        assert_eq!(meter.add(&block), Ok(false));
        assert_eq!(meter.add(&block), Ok(true), "9 frames reach 7; not split");
        assert_eq!(meter.levels()[0].frames, 9);
        assert_eq!((meter.levels()[0].min, meter.levels()[0].max), (1, 5));
        assert_eq!((meter.levels()[1].min, meter.levels()[1].max), (-6, -2));
        meter.reset();
        assert_eq!(meter.levels()[0].frames, 0);
        assert_eq!(meter.levels()[0].peak_dbfs(), None);
        assert_eq!(meter.add(&block), Ok(false));
        assert_eq!((meter.levels()[1].min, meter.levels()[1].max), (-6, -2));
    }

    #[test]
    fn a_meter_refuses_wrong_storage_a_zero_interval_and_a_foreign_block() {
        let spec = StreamSpec::new(16000, SampleFormat::S16Le, &TWO).unwrap();
        let mut three = [ChannelLevel::default(); 3];
        assert_eq!(
            LevelMeter::new(&mut three, &spec, 10).unwrap_err(),
            LevelError::Channels {
                expected: 2,
                got: 3
            }
        );
        let mut two = [ChannelLevel::default(); 2];
        assert_eq!(
            LevelMeter::new(&mut two, &spec, 0).unwrap_err(),
            LevelError::ZeroInterval
        );
        let mut meter = LevelMeter::new(&mut two, &spec, 10).unwrap();
        let other = StreamSpec::new(16000, SampleFormat::S32Le, &TWO).unwrap();
        let bytes = [0u8; 8];
        let block = InputBlock::new(other, 0, &bytes).unwrap();
        assert_eq!(meter.add(&block), Err(LevelError::Block));
        assert_eq!(meter.levels()[0].frames, 0);
    }
}
