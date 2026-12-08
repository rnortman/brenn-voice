//! The volume state of one pod: the operator's bounds, the standing volume,
//! the automatic policy, what a reply's `<volume/>` mark changes of them, and
//! the gain of one play.
//!
//! - [`Config`] is how a [`Volume`] starts; [`Volume::new`] refuses one that
//!   is not valid with an [`InvalidConfig`], and [`Config::contract`] gives
//!   the facts the contract document states of a valid one.
//! - [`Volume::mark`] applies a mark's persistent attributes whole or not at
//!   all, leaving out each one a later message already set, and says what it
//!   did as a [`Said`].
//! - [`Volume::resolve`] gives the gain of one play as a [`Resolution`]: the
//!   standing volume plus the automatic term, or the play's own override,
//!   clamped into the operator's bounds, with the reason the automatic term is
//!   what it is.
//! - [`Volume::state`] is the state as an utterance reports it.
//! - [`Volume::save`] and [`Volume::restore`] carry the state to bytes in
//!   `brenn_stage`'s saved layout and back.
//!
//! # Saved state
//!
//! A mark replaces the standing volume and the policy's `enabled`,
//! `k_ambient`, `ambient_ref_dbfs`, `min_db` and `max_db`, and stamps each
//! figure it set with its message's stamp, so those figures and their stamps
//! are state: [`Volume::save`] writes them, and [`Volume::restore`] puts them
//! in place of whatever the restoring state was built with. A state restored
//! under a configuration of other such figures runs on the saved ones, a
//! figure its configuration seeded included. The operator's bounds and the
//! policy's level source are not
//! movable: they are not saved, the restoring state's rule, and a saved
//! standing volume outside its bounds is refused, not clamped.
//!
//! Every gain is in decibels relative to the synthesiser's natural level (0 is
//! as produced, negative is quieter); every level is dBFS.
//!
//! # Priors and observations
//!
//! The room's level is the prior: [`Volume::resolve`] takes a [`Level`] from
//! whoever measured it. [`Said`] and [`Resolution`] are the observations:
//! every change of state and every play's gain, with the reason the automatic
//! term was or was not applied.
//!
//! # Clocks
//!
//! Nothing here is on a frame clock, reads a clock or carries a frame index.
//! [`Ambient::age_ms`](brain_codec::Ambient::age_ms) is a duration in
//! milliseconds as whoever made the level states it; [`Volume::resolve`]
//! compares it with [`AMBIENT_FRESH_MS`] and [`AMBIENT_STALE_MS`] and with
//! nothing else.
//!
//! A mark's stamp, handed to [`Volume::mark`], is the bus server's wall clock
//! in milliseconds since the Unix epoch, as the caller states it: when the
//! message that carries the mark became current on the server. Stamps are
//! compared with each other and with nothing else, on the assumption that one
//! server stamped them all; a server clock set back makes its newer marks
//! older than those it stamped before, and [`Said::Stale`] shows it. Marks
//! handed out of their stamps' order leave each figure at the latest stamped
//! value of the marks applied. Whether a mark is applied can depend on that
//! order: one is refused whole where it would leave `min` above `max`, and
//! which of two marks that set `min` and `max` apart is refused depends on
//! which is handed first.
//!
//! # Allocation
//!
//! None in any operation: [`Volume`] is plain `Copy` data, so a copy continues
//! exactly as the original. The library names `brain_codec`'s types, which
//! allocate elsewhere, and is not in the constrained tier.

use std::fmt;

use brain_codec::{
    ContractLevels, ContractVolume, Invalid, Level, LevelAdmission, LevelSource, VolumeMark,
    VolumeState,
};
use brenn_stage::saved;

#[cfg(test)]
mod tests;

/// [`Volume`]'s mark in saved bytes.
const VOLUME_MARK: u32 = u32::from_le_bytes(*b"vol2");

/// How many figures a mark can move: the standing volume and the policy's
/// `enabled`, `k_ambient`, `ambient_ref_dbfs`, `min_db` and `max_db`, in that
/// order wherever they are listed.
const FIGURES: usize = 6;

/// An ambient reading up to this old is the room, at full weight.
pub const AMBIENT_FRESH_MS: u32 = 30_000;
/// An ambient reading this old or older is not evidence of the room: weight 0.
/// Between [`AMBIENT_FRESH_MS`] and this the weight falls linearly from 1 to 0.
pub const AMBIENT_STALE_MS: u32 = 300_000;

/// The lowest ambient reference a [`Config`] may start with, dBFS.
pub const AMBIENT_REF_MIN_DBFS: f32 = -100.0;
/// The highest ambient reference a [`Config`] may start with, dBFS.
pub const AMBIENT_REF_MAX_DBFS: f32 = 0.0;

/// How much an ambient reading `age_ms` old counts, 0 to 1. `age_ms` is
/// milliseconds as the level's maker states them.
pub fn ambient_weight(age_ms: u32) -> f32 {
    if age_ms <= AMBIENT_FRESH_MS {
        1.0
    } else if age_ms >= AMBIENT_STALE_MS {
        0.0
    } else {
        // Both spans are under 2^24, so the `f32` division is exact enough.
        #[allow(clippy::cast_precision_loss)]
        let w = (AMBIENT_STALE_MS - age_ms) as f32 / (AMBIENT_STALE_MS - AMBIENT_FRESH_MS) as f32;
        w
    }
}

/// The operator's bounds on an applied gain, decibels. A [`Volume`] starts
/// only from bounds with `min_db <= max_db`, both finite.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub min_db: f32,
    pub max_db: f32,
}

impl Bounds {
    /// `db` clamped into `[min_db, max_db]`; a NaN `db` clamps to the floor,
    /// the quiet side. The bounds are ordered wherever this is called.
    fn clamp(&self, db: f32) -> f32 {
        if db.is_nan() {
            return self.min_db;
        }
        db.clamp(self.min_db, self.max_db)
    }
}

/// The automatic policy: off or on, which measured levels it admits, its
/// slope, its reference and its swing.
///
/// The swing limits the automatic term only; the operator's bounds clamp the
/// applied total afterwards, so the swing need not lie inside them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutoPolicy {
    pub enabled: bool,
    pub level_source: LevelAdmission,
    /// dB of gain per dB the room is above `ambient_ref_dbfs`, and of
    /// attenuation per dB it is below.
    pub k_ambient: f32,
    /// The room level at which speech plays at the standing volume, dBFS.
    pub ambient_ref_dbfs: f32,
    /// The swing's floor: the automatic term never subtracts more, dB.
    pub min_db: f32,
    /// The swing's ceiling: the automatic term never adds more, dB.
    pub max_db: f32,
}

impl AutoPolicy {
    /// The automatic term for a play resolved against `level`, an utterance's
    /// or, for a play that answers none, the room's as last heard; the
    /// weight its ambient reading carried, and why the term is
    /// what it is:
    ///
    /// `k_ambient · (ambient − ambient_ref) · weight(age)`, held inside the
    /// swing. 0 when the policy is off, no level or no ambient reading is
    /// given, the level's source is not admitted, or the reading is too old to
    /// count. The weight is `Some` exactly when a reading was weighed.
    ///
    /// Computed in `f64`: every input is a finite `f32` (a [`Volume`] keeps
    /// its policy finite, and a [`Level`] put into an utterance is finite), and
    /// no product of finite `f32`s overflows an `f64`, so the term is finite
    /// even for a `k_ambient` near `f32::MAX`.
    fn term(&self, level: Option<&Level>) -> (f32, Option<f32>, AutoStatus) {
        if !self.enabled {
            return (0.0, None, AutoStatus::Off);
        }
        let Some(level) = level else {
            return (0.0, None, AutoStatus::NoLevel);
        };
        if !admits(self.level_source, level.source) {
            return (0.0, None, AutoStatus::SourceRejected);
        }
        let Some(ambient) = level.ambient else {
            return (0.0, None, AutoStatus::NoLevel);
        };
        let weight = ambient_weight(ambient.age_ms);
        if weight == 0.0 {
            return (0.0, Some(weight), AutoStatus::Stale);
        }
        let f = f64::from;
        let raw = f(self.k_ambient) * (f(ambient.dbfs) - f(self.ambient_ref_dbfs)) * f(weight);
        // `max` then `min` rather than `clamp`: never panics, whatever the
        // swing. The result lies inside the `f32` swing, so narrowing is exact
        // enough and finite.
        #[allow(clippy::cast_possible_truncation)]
        let term = raw.max(f(self.min_db)).min(f(self.max_db)) as f32;
        (term, Some(weight), AutoStatus::Applied)
    }
}

/// Whether `admission` lets a level measured on `source` drive the term.
fn admits(admission: LevelAdmission, source: LevelSource) -> bool {
    match admission {
        LevelAdmission::Any => true,
        LevelAdmission::RawMic => source == LevelSource::RawMic,
    }
}

/// How a [`Volume`] starts. No field has a default.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Config {
    pub bounds: Bounds,
    /// The standing volume at start, dB.
    pub held_db: f32,
    pub auto: AutoPolicy,
}

/// Why a [`Config`] was refused. [`Volume::new`] and [`Config::contract`]
/// check in this order and give the first that applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvalidConfig {
    /// A number that is not finite, named by its field.
    NonFinite { field: &'static str },
    /// The operator's `min_db` is above its `max_db`.
    Bounds,
    /// The standing volume lies outside the operator's bounds.
    HeldOutside,
    /// The automatic swing's `min_db` is above its `max_db`.
    AutoSwing,
    /// The ambient reference lies outside [`AMBIENT_REF_MIN_DBFS`] to
    /// [`AMBIENT_REF_MAX_DBFS`].
    AmbientRef,
}

impl fmt::Display for InvalidConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InvalidConfig::NonFinite { field } => write!(f, "{field} is not a finite number"),
            InvalidConfig::Bounds => f.write_str("the volume's min_db is above its max_db"),
            InvalidConfig::HeldOutside => {
                f.write_str("the standing volume lies outside the volume's bounds")
            }
            InvalidConfig::AutoSwing => {
                f.write_str("the automatic adjustment's min_db is above its max_db")
            }
            InvalidConfig::AmbientRef => write!(
                f,
                "the ambient reference lies outside {AMBIENT_REF_MIN_DBFS} to \
                 {AMBIENT_REF_MAX_DBFS} dBFS"
            ),
        }
    }
}

impl std::error::Error for InvalidConfig {}

impl Config {
    /// `Ok` when a [`Volume`] can start from this configuration, else the
    /// first refusal in [`InvalidConfig`]'s order.
    fn check(&self) -> Result<(), InvalidConfig> {
        for (field, value) in [
            ("bounds.min_db", self.bounds.min_db),
            ("bounds.max_db", self.bounds.max_db),
            ("held_db", self.held_db),
            ("auto.k_ambient", self.auto.k_ambient),
            ("auto.ambient_ref_dbfs", self.auto.ambient_ref_dbfs),
            ("auto.min_db", self.auto.min_db),
            ("auto.max_db", self.auto.max_db),
        ] {
            if !value.is_finite() {
                return Err(InvalidConfig::NonFinite { field });
            }
        }
        if self.bounds.min_db > self.bounds.max_db {
            return Err(InvalidConfig::Bounds);
        }
        if !(self.bounds.min_db..=self.bounds.max_db).contains(&self.held_db) {
            return Err(InvalidConfig::HeldOutside);
        }
        if self.auto.min_db > self.auto.max_db {
            return Err(InvalidConfig::AutoSwing);
        }
        if !(AMBIENT_REF_MIN_DBFS..=AMBIENT_REF_MAX_DBFS).contains(&self.auto.ambient_ref_dbfs) {
            return Err(InvalidConfig::AmbientRef);
        }
        Ok(())
    }

    /// The facts the contract document states, of a configuration
    /// [`Volume::new`] accepts; of any other, the refusal `new` gives.
    /// `levels` is the caller's fact, whether its utterances carry a measured
    /// level, passed on as given.
    pub fn contract(&self, levels: ContractLevels) -> Result<ContractVolume, InvalidConfig> {
        self.check()?;
        ContractVolume::new(
            self.bounds.min_db,
            self.bounds.max_db,
            self.auto.enabled,
            self.auto.k_ambient,
            self.auto.ambient_ref_dbfs,
            self.auto.min_db,
            self.auto.max_db,
            levels,
        )
        .map_err(|refused| match refused {
            Invalid::NonFinite { field } => InvalidConfig::NonFinite { field },
            Invalid::Turn { .. } | Invalid::EmptyText => {
                unreachable!("ContractVolume::new refuses only a number that is not finite")
            }
        })
    }
}

/// What [`Volume::mark`] did with a mark.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Said {
    /// The mark was applied; `state` is the state after it.
    Set {
        asked: VolumeMark,
        state: VolumeState,
    },
    /// The mark was refused whole and the state is unchanged.
    Refused { asked: VolumeMark, why: Refusal },
    /// At least one persistent attribute of the mark was left out because a
    /// message of a later stamp had already set its figure. `asked` is the
    /// mark as handed, `stamp_unix_ms` its stamp. Said before what was done
    /// with the rest, if anything was left.
    Stale {
        asked: VolumeMark,
        stamp_unix_ms: i64,
    },
}

/// Why a mark was refused whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// A persistent attribute was not a finite number, whatever produced the
    /// mark.
    NonFinite,
    /// The result would leave the swing's floor above its ceiling.
    MinAboveMax,
}

/// Why the automatic term of one play is what it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoStatus {
    /// The policy ran on the given level.
    Applied,
    /// The automatic adjustment is off.
    Off,
    /// No level, or a level with no ambient reading, was given.
    NoLevel,
    /// An ambient reading was given and is too old to count: its weight is 0.
    Stale,
    /// A level was given, measured on a source the policy does not admit.
    SourceRejected,
    /// The play carried its own gain, which replaces the standing volume and
    /// the automatic term.
    Overridden,
}

/// How the gain of one play was decided. Made only by [`Volume::resolve`], so
/// every applied gain was bounded by the state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Resolution {
    /// The standing volume when the play was resolved.
    pub held_db: f32,
    /// The automatic term added to `held_db`, inside the swing; 0 unless
    /// `auto` is [`AutoStatus::Applied`].
    pub auto_db: f32,
    pub auto: AutoStatus,
    /// The weight, 0 to 1, the ambient reading's age gave it, when a reading
    /// was weighed.
    pub ambient_weight: Option<f32>,
    /// The play's own gain as asked, before clamping, when it carried one.
    pub override_db: Option<f32>,
    applied_db: f32,
}

impl Resolution {
    /// The gain applied to the play's samples, inside the operator's bounds.
    pub fn applied_db(&self) -> f32 {
        self.applied_db
    }
}

/// The volume state of one pod.
///
/// Invariants, upheld by every method: the standing volume lies inside the
/// operator's bounds, and the policy's numbers are finite with the swing's
/// floor not above its ceiling. It lives in memory only: a restart returns it
/// to its configuration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Volume {
    bounds: Bounds,
    held_db: f32,
    auto: AutoPolicy,
    /// The stamp of the mark that last set each figure, in [`FIGURES`]'
    /// order; `None` for a figure its configuration seeded.
    stamps: [Option<i64>; FIGURES],
}

impl Volume {
    /// The state `config` describes, or why it cannot start from it. No
    /// figure carries a stamp.
    pub fn new(config: Config) -> Result<Volume, InvalidConfig> {
        config.check()?;
        Ok(Volume {
            bounds: config.bounds,
            held_db: config.held_db,
            auto: config.auto,
            stamps: [None; FIGURES],
        })
    }

    /// The persistent attributes of `mark`, stamped `stamp_unix_ms`, applied
    /// whole or not at all, less each whose figure carries a later stamp.
    ///
    /// An attribute whose figure a mark of a later stamp set is left out, and
    /// [`Said::Stale`] is said once where any was; an equal stamp does not
    /// leave one out, so two marks of one stamp apply in the order handed.
    /// Of what is left, `hold` is clamped into the operator's bounds; `auto`,
    /// `k_ambient`, `ambient_ref`, `min` and `max` replace the policy's values
    /// as given, and each figure applied takes `stamp_unix_ms`. What is left
    /// holding an attribute that is not finite, or whose result would leave
    /// the swing's floor above its ceiling, is refused, and the state and its
    /// stamps are unchanged. Says [`Said::Set`] or [`Said::Refused`] once
    /// where anything was left; a mark with no persistent attribute (only
    /// `db`, which is a play's own) says nothing and changes nothing.
    ///
    /// Clocks: `stamp_unix_ms` is the bus server's wall clock (see the crate's
    /// clock paragraph), compared only with the stamps of earlier marks.
    pub fn mark(&mut self, mark: &VolumeMark, stamp_unix_ms: i64, said: &mut impl FnMut(Said)) {
        let asked = [
            mark.hold_db.is_some(),
            mark.auto.is_some(),
            mark.k_ambient.is_some(),
            mark.ambient_ref_dbfs.is_some(),
            mark.auto_min_db.is_some(),
            mark.auto_max_db.is_some(),
        ];
        let mut kept = asked;
        for (keep, stamp) in kept.iter_mut().zip(self.stamps) {
            if stamp.is_some_and(|stamp| stamp > stamp_unix_ms) {
                *keep = false;
            }
        }
        if kept != asked {
            said(Said::Stale {
                asked: *mark,
                stamp_unix_ms,
            });
        }
        let [hold, auto, k_ambient, ambient_ref, min, max] = kept;
        let keep = |on: bool, value: Option<f32>| value.filter(|_| on);
        let hold_db = keep(hold, mark.hold_db);
        let auto = mark.auto.filter(|_| auto);
        let k_ambient = keep(k_ambient, mark.k_ambient);
        let ambient_ref_dbfs = keep(ambient_ref, mark.ambient_ref_dbfs);
        let min_db = keep(min, mark.auto_min_db);
        let max_db = keep(max, mark.auto_max_db);
        let numbers = [hold_db, k_ambient, ambient_ref_dbfs, min_db, max_db];
        if numbers.iter().all(Option::is_none) && auto.is_none() {
            return;
        }
        if numbers.iter().flatten().any(|v| !v.is_finite()) {
            said(Said::Refused {
                asked: *mark,
                why: Refusal::NonFinite,
            });
            return;
        }
        let mut next = *self;
        if let Some(hold) = hold_db {
            next.held_db = self.bounds.clamp(hold);
        }
        let a = &mut next.auto;
        a.enabled = auto.unwrap_or(a.enabled);
        a.k_ambient = k_ambient.unwrap_or(a.k_ambient);
        a.ambient_ref_dbfs = ambient_ref_dbfs.unwrap_or(a.ambient_ref_dbfs);
        a.min_db = min_db.unwrap_or(a.min_db);
        a.max_db = max_db.unwrap_or(a.max_db);
        if a.min_db > a.max_db {
            said(Said::Refused {
                asked: *mark,
                why: Refusal::MinAboveMax,
            });
            return;
        }
        for (stamp, applied) in next.stamps.iter_mut().zip(kept) {
            if applied {
                *stamp = Some(stamp_unix_ms);
            }
        }
        *self = next;
        said(Said::Set {
            asked: *mark,
            state: self.state(),
        });
    }

    /// The gain of one play resolved against `level`, an utterance's or, for
    /// a play that answers none, the room's as last heard:
    ///
    /// - with `override_db` (a mark's `db`), the override clamped into the
    ///   operator's bounds, and the automatic term is not computed;
    /// - otherwise the standing volume plus the automatic term (inside the
    ///   swing), clamped into the operator's bounds.
    ///
    /// The level's ambient `age_ms` is milliseconds as the level's maker
    /// states them, compared with [`AMBIENT_FRESH_MS`] and
    /// [`AMBIENT_STALE_MS`]; the speech's own level does not enter the term.
    /// A read: the state does not change. Never panics.
    pub fn resolve(&self, override_db: Option<f32>, level: Option<&Level>) -> Resolution {
        let (auto_db, ambient_weight, auto, applied_db) = match override_db {
            Some(db) => (0.0, None, AutoStatus::Overridden, self.bounds.clamp(db)),
            None => {
                let (auto_db, weight, auto) = self.auto.term(level);
                (
                    auto_db,
                    weight,
                    auto,
                    self.bounds.clamp(self.held_db + auto_db),
                )
            }
        };
        Resolution {
            held_db: self.held_db,
            auto_db,
            auto,
            ambient_weight,
            override_db,
            applied_db,
        }
    }

    /// Appends the figures a mark can move to `put`: the standing volume and
    /// the policy's `enabled`, `k_ambient`, `ambient_ref_dbfs`, `min_db` and
    /// `max_db`, whether a mark ever moved them or not, then each figure's
    /// stamp. The operator's bounds and the policy's level source are
    /// configuration and are not saved. It allocates nothing where `put`'s
    /// vector has room.
    ///
    /// Clocks: the stamps are the bus server's wall clock, as
    /// [`Volume::mark`] took them; nothing saved is an index or an age.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        put.mark(VOLUME_MARK);
        put.f32(self.held_db);
        put.bool(self.auto.enabled);
        put.f32(self.auto.k_ambient);
        put.f32(self.auto.ambient_ref_dbfs);
        put.f32(self.auto.min_db);
        put.f32(self.auto.max_db);
        for stamp in self.stamps {
            put.option(stamp, saved::Put::i64);
        }
    }

    /// Restores the figures and stamps [`Volume::save`] saved, replacing this
    /// state's standing volume, movable policy figures and their stamps with
    /// the saved ones under
    /// this state's own bounds and level source. Refuses, changing nothing
    /// and clamping nothing, another mark, a number that is not finite, a
    /// standing volume outside this state's bounds, a swing whose floor is
    /// above its ceiling, and bytes that end early. An ambient reference
    /// outside [`AMBIENT_REF_MIN_DBFS`] to [`AMBIENT_REF_MAX_DBFS`] is taken:
    /// [`Volume::mark`] can set one there, so a state can hold one.
    ///
    /// Clocks: the stamps are taken as saved, on the clock [`Volume::save`]
    /// states.
    pub fn restore(&mut self, take: &mut saved::Take<'_>) -> Result<(), saved::Refused> {
        let mut ahead = take.clone();
        ahead.mark(VOLUME_MARK)?;
        let held_db = ahead.f32()?;
        let enabled = ahead.bool("automatic adjustment")?;
        let k_ambient = ahead.f32()?;
        let ambient_ref_dbfs = ahead.f32()?;
        let min_db = ahead.f32()?;
        let max_db = ahead.f32()?;
        let mut stamps = [None; FIGURES];
        for stamp in &mut stamps {
            *stamp = ahead.option("volume stamp", saved::Take::i64)?;
        }
        if ![held_db, k_ambient, ambient_ref_dbfs, min_db, max_db]
            .iter()
            .all(|value| value.is_finite())
        {
            return Err(saved::Refused::Value {
                what: "volume figure",
            });
        }
        if !(self.bounds.min_db..=self.bounds.max_db).contains(&held_db) {
            return Err(saved::Refused::Value {
                what: "standing volume",
            });
        }
        if min_db > max_db {
            return Err(saved::Refused::Value {
                what: "automatic swing",
            });
        }
        *take = ahead;
        self.held_db = held_db;
        self.stamps = stamps;
        self.auto = AutoPolicy {
            enabled,
            level_source: self.auto.level_source,
            k_ambient,
            ambient_ref_dbfs,
            min_db,
            max_db,
        };
        Ok(())
    }

    /// The state as an utterance reports it.
    pub fn state(&self) -> VolumeState {
        VolumeState {
            held_db: self.held_db,
            auto: self.auto.enabled,
            level_source: self.auto.level_source,
            k_ambient: self.auto.k_ambient,
            ambient_ref_dbfs: self.auto.ambient_ref_dbfs,
            auto_min_db: self.auto.min_db,
            auto_max_db: self.auto.max_db,
            min_db: self.bounds.min_db,
            max_db: self.bounds.max_db,
        }
    }
}
