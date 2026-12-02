//! A reply's gain, applied once to a clip's samples when the clip is made.
//!
//! Gain is expressed in decibels throughout; the one linear conversion is the
//! sample multiply here. It is on no clock: it reads no rate and no index.

/// Q15 fixed-point unity: the linear factor is carried as `factor * 2^15` so
/// the multiply stays in integer arithmetic with round-half-away-from-zero.
const Q15_SHIFT: u32 = 15;

/// A gain in decibels: finite.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gain {
    db: f32,
}

impl Gain {
    /// 0 dB: changes no sample.
    pub const UNITY: Gain = Gain { db: 0.0 };

    /// A gain of `db` decibels. Refuses a figure that is not finite.
    pub fn from_db(db: f32) -> Option<Gain> {
        db.is_finite().then_some(Gain { db })
    }

    /// The gain in decibels.
    pub fn db(&self) -> f32 {
        self.db
    }

    /// Whether the gain changes no sample.
    pub(crate) fn is_unity(&self) -> bool {
        self.db == 0.0
    }

    /// The linear factor `10^(db/20)` in Q15, rounded and held to at most
    /// 2^31 so that an absurd gain cannot overflow the 64-bit product;
    /// anything above 2^16 already saturates every non-zero sample.
    pub(crate) fn factor_q15(&self) -> i64 {
        (f64::from(10f32.powf(self.db / 20.0)) * f64::from(1u32 << Q15_SHIFT))
            .round()
            .clamp(0.0, f64::from(1u32 << 31)) as i64
    }
}

/// `sample` multiplied by `factor` (Q15) in 64-bit integers, rounded half
/// away from zero and saturated to 16 bits; `true` when saturation changed it.
///
/// No limiter and no soft knee: a saturated sample is counted by the caller,
/// never hidden.
// TODO(reply-gain-no-limiter): limit the peak rather than hard-clip it.
pub(crate) fn scale(sample: i16, factor: i64) -> (i16, bool) {
    let half = 1i64 << (Q15_SHIFT - 1);
    let product = i64::from(sample) * factor;
    let rounded = if product >= 0 {
        (product + half) >> Q15_SHIFT
    } else {
        -((-product + half) >> Q15_SHIFT)
    };
    let saturated = rounded.clamp(i64::from(i16::MIN), i64::from(i16::MAX));
    (saturated as i16, saturated != rounded)
}
