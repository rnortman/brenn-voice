use brain_codec::{Ambient, RoomSurvey};

use super::*;

/// A configuration over `min`..`max` starting at `held`, with the automatic
/// adjustment off, admitting raw microphones, at 1 dB per dB, a swing of −12 to
/// +6, and the reference at −55 so the arithmetic reads against round numbers.
fn config(min: f32, max: f32, held: f32) -> Config {
    Config {
        bounds: Bounds {
            min_db: min,
            max_db: max,
        },
        held_db: held,
        auto: AutoPolicy {
            enabled: false,
            level_source: LevelAdmission::RawMic,
            k_ambient: 1.0,
            ambient_ref_dbfs: -55.0,
            min_db: -12.0,
            max_db: 6.0,
        },
    }
}

fn volume(min: f32, max: f32, held: f32) -> Volume {
    Volume::new(config(min, max, held)).unwrap()
}

/// The −30 to +6 bounds at 0 dB the tests of marks start from.
fn plain() -> Volume {
    volume(-30.0, 6.0, 0.0)
}

/// A fresh ambient reading at `dbfs`, with no speech reading.
fn room(dbfs: f32, source: LevelSource) -> Level {
    aged(dbfs, 500, source)
}

fn aged(dbfs: f32, age_ms: u32, source: LevelSource) -> Level {
    Level {
        speech_dbfs: None,
        ambient: Some(Ambient {
            dbfs,
            blocks: 100,
            age_ms,
            carried: false,
        }),
        source,
        room: RoomSurvey::default(),
    }
}

fn auto_on() -> VolumeMark {
    VolumeMark {
        auto: Some(true),
        ..VolumeMark::default()
    }
}

/// The stamp the tests that are not about stamps hand every mark: equal
/// stamps never leave an attribute out.
const STAMP: i64 = 1_765_000_000_000;

/// Everything `mark` said, in order, stamped [`STAMP`].
fn said_by(v: &mut Volume, mark: &VolumeMark) -> Vec<Said> {
    said_at(v, mark, STAMP)
}

/// Everything `mark` said, in order, stamped `stamp`.
fn said_at(v: &mut Volume, mark: &VolumeMark, stamp: i64) -> Vec<Said> {
    let mut said = Vec::new();
    v.mark(mark, stamp, &mut |s| said.push(s));
    said
}

/// The one thing `mark` said: the state after it, or why it was refused. The
/// asked mark said back is the one given.
fn apply(v: &mut Volume, mark: &VolumeMark) -> Result<VolumeState, Refusal> {
    match said_by(v, mark).as_slice() {
        [Said::Set { asked, state }] => {
            assert_eq!(asked, mark);
            Ok(*state)
        }
        [Said::Refused { asked, why }] => {
            assert_eq!(asked, mark);
            Err(*why)
        }
        other => panic!("one thing said, not {other:?}"),
    }
}

#[test]
fn bounds_reject_disorder_and_non_finite() {
    assert_eq!(
        Volume::new(config(1.0, 0.0, 0.5)),
        Err(InvalidConfig::Bounds)
    );
    assert_eq!(
        Volume::new(config(f32::NAN, 0.0, 0.0)),
        Err(InvalidConfig::NonFinite {
            field: "bounds.min_db"
        })
    );
    assert_eq!(
        Volume::new(config(-1.0, f32::INFINITY, 0.0)),
        Err(InvalidConfig::NonFinite {
            field: "bounds.max_db"
        })
    );
    assert!(Volume::new(config(0.0, 0.0, 0.0)).is_ok());
}

/// A start outside the bounds is refused, not clamped into them.
#[test]
fn a_start_outside_the_bounds_is_refused() {
    assert_eq!(
        Volume::new(config(-10.0, 0.0, 5.0)),
        Err(InvalidConfig::HeldOutside)
    );
    assert_eq!(
        Volume::new(config(-10.0, 0.0, -50.0)),
        Err(InvalidConfig::HeldOutside)
    );
    assert_eq!(volume(-10.0, 0.0, 0.0).state().held_db, 0.0);
    assert_eq!(volume(-10.0, 0.0, -10.0).state().held_db, -10.0);
}

#[test]
fn new_refuses_in_its_order() {
    let mut c = config(-30.0, 6.0, 0.0);
    c.held_db = f32::NAN;
    c.bounds.min_db = 10.0;
    assert_eq!(
        Volume::new(c),
        Err(InvalidConfig::NonFinite { field: "held_db" }),
        "a number that is not finite first"
    );
    let mut c = config(10.0, 6.0, 20.0);
    c.auto.min_db = 1.0;
    c.auto.max_db = 0.0;
    assert_eq!(
        Volume::new(c),
        Err(InvalidConfig::Bounds),
        "then the bounds"
    );
    let mut c = config(-30.0, 6.0, 20.0);
    c.auto.min_db = 1.0;
    c.auto.max_db = 0.0;
    assert_eq!(
        Volume::new(c),
        Err(InvalidConfig::HeldOutside),
        "then the standing volume"
    );
    let mut c = config(-30.0, 6.0, 0.0);
    c.auto.min_db = 1.0;
    c.auto.max_db = 0.0;
    c.auto.ambient_ref_dbfs = -101.0;
    assert_eq!(
        Volume::new(c),
        Err(InvalidConfig::AutoSwing),
        "then the swing"
    );
    for (reference, accepted) in [
        (-101.0, false),
        (-100.0, true),
        (-50.0, true),
        (0.0, true),
        (0.5, false),
    ] {
        let mut c = config(-30.0, 6.0, 0.0);
        c.auto.ambient_ref_dbfs = reference;
        assert_eq!(
            Volume::new(c).is_ok(),
            accepted,
            "ambient reference {reference}"
        );
        if !accepted {
            assert_eq!(Volume::new(c), Err(InvalidConfig::AmbientRef));
        }
    }
    for (field, poke) in [
        (
            "auto.k_ambient",
            (|c: &mut Config| c.auto.k_ambient = f32::NAN) as fn(&mut Config),
        ),
        ("auto.ambient_ref_dbfs", |c| {
            c.auto.ambient_ref_dbfs = f32::NEG_INFINITY
        }),
        ("auto.min_db", |c| c.auto.min_db = f32::NEG_INFINITY),
        ("auto.max_db", |c| c.auto.max_db = f32::INFINITY),
    ] {
        let mut c = config(-30.0, 6.0, 0.0);
        poke(&mut c);
        assert_eq!(Volume::new(c), Err(InvalidConfig::NonFinite { field }));
    }
}

#[test]
fn resolve_uses_held_without_override() {
    let v = volume(-30.0, 6.0, -4.0);
    let r = v.resolve(None, None);
    assert_eq!(
        r,
        Resolution {
            held_db: -4.0,
            auto_db: 0.0,
            auto: AutoStatus::Off,
            ambient_weight: None,
            override_db: None,
            applied_db: -4.0,
        }
    );
}

#[test]
fn resolve_override_wins_and_is_clamped_both_ways() {
    let v = volume(-30.0, 6.0, -4.0);
    let r = v.resolve(Some(-12.0), None);
    assert_eq!(r.applied_db(), -12.0);
    assert_eq!(r.held_db, -4.0);
    assert_eq!(r.auto, AutoStatus::Overridden);
    assert_eq!(r.ambient_weight, None);
    assert_eq!(v.resolve(Some(60.0), None).applied_db(), 6.0);
    assert_eq!(
        v.resolve(Some(f32::NAN), None).applied_db(),
        -30.0,
        "a NaN override plays at the floor, not the ceiling or the standing volume"
    );
    let low = v.resolve(Some(-90.0), None);
    assert_eq!(low.applied_db(), -30.0);
    assert_eq!(
        low.override_db,
        Some(-90.0),
        "the line shows what was asked"
    );
}

#[test]
fn resolve_never_panics_at_degenerate_bounds() {
    let mut v = volume(0.0, 0.0, 0.0);
    apply(&mut v, &auto_on()).unwrap();
    let loud = room(0.0, LevelSource::RawMic);
    for o in [None, Some(f32::NAN), Some(-1e30), Some(1e30), Some(0.0)] {
        for l in [None, Some(&loud)] {
            assert_eq!(v.resolve(o, l).applied_db(), 0.0);
        }
    }
}

/// The term is symmetric about the reference: a quieter room attenuates and a
/// louder one boosts, each inside the swing.
#[test]
fn the_room_drives_the_term_both_ways_inside_the_swing() {
    let mut v = plain();
    apply(&mut v, &auto_on()).unwrap();
    let resolve = |v: &Volume, dbfs: f32| v.resolve(None, Some(&room(dbfs, LevelSource::RawMic)));
    let r = resolve(&v, -63.0);
    assert_eq!(
        (r.auto_db, r.auto, r.applied_db(), r.ambient_weight),
        (-8.0, AutoStatus::Applied, -8.0, Some(1.0)),
        "8 dB below the reference gives -8"
    );
    assert_eq!(
        resolve(&v, -47.0).auto_db,
        6.0,
        "8 dB above hits the +6 ceiling"
    );
    assert_eq!(
        resolve(&v, -85.0).auto_db,
        -12.0,
        "the -12 floor is reachable"
    );
    assert_eq!(resolve(&v, -55.0).auto_db, 0.0);
    apply(
        &mut v,
        &VolumeMark {
            k_ambient: Some(0.5),
            ..VolumeMark::default()
        },
    )
    .unwrap();
    assert_eq!(resolve(&v, -45.0).auto_db, 5.0);
    assert_eq!(resolve(&v, -65.0).auto_db, -5.0);
}

/// A reading counts fully up to 30 s, half at 165 s, and not at all at 300 s,
/// where the status says so.
#[test]
fn an_old_reading_eases_toward_no_adjustment() {
    assert_eq!(ambient_weight(0), 1.0);
    assert_eq!(ambient_weight(30_000), 1.0);
    assert!((ambient_weight(165_000) - 0.5).abs() < 1e-6);
    assert_eq!(ambient_weight(300_000), 0.0);
    assert_eq!(ambient_weight(u32::MAX), 0.0);

    let mut v = volume(-30.0, 6.0, -2.0);
    apply(&mut v, &auto_on()).unwrap();
    let at = |age_ms: u32| v.resolve(None, Some(&aged(-63.0, age_ms, LevelSource::RawMic)));
    let fresh = at(30_000);
    assert_eq!((fresh.auto_db, fresh.auto), (-8.0, AutoStatus::Applied));
    let half = at(165_000);
    assert!((half.auto_db - -4.0).abs() < 1e-4, "{half:?}");
    assert_eq!(half.auto, AutoStatus::Applied);
    let stale = at(300_000);
    assert_eq!(
        (
            stale.auto_db,
            stale.auto,
            stale.ambient_weight,
            stale.applied_db()
        ),
        (0.0, AutoStatus::Stale, Some(0.0), -2.0)
    );
}

#[test]
fn an_extreme_policy_saturates_at_the_swing_bounds() {
    let mut v = plain();
    apply(
        &mut v,
        &VolumeMark {
            auto: Some(true),
            k_ambient: Some(f32::MAX),
            ..VolumeMark::default()
        },
    )
    .unwrap();
    // In `f32` both products overflow to ±inf.
    let loud = room(-10.0, LevelSource::RawMic);
    let r = v.resolve(None, Some(&loud));
    assert_eq!((r.auto_db, r.auto), (6.0, AutoStatus::Applied));
    let quiet = room(-90.0, LevelSource::RawMic);
    let r = v.resolve(None, Some(&quiet));
    assert_eq!((r.auto_db, r.auto), (-12.0, AutoStatus::Applied));
}

#[test]
fn auto_contributes_nothing_off_without_ambient_or_from_a_rejected_source() {
    let mut v = volume(-30.0, 6.0, -2.0);
    let beam = room(-10.0, LevelSource::Beam);
    let r = v.resolve(None, Some(&beam));
    assert_eq!((r.auto_db, r.auto), (0.0, AutoStatus::Off));
    apply(&mut v, &auto_on()).unwrap();
    let r = v.resolve(None, None);
    assert_eq!(
        (r.auto_db, r.auto, r.applied_db()),
        (0.0, AutoStatus::NoLevel, -2.0)
    );
    // A speech reading alone does not drive the volume.
    let speech_only = Level {
        speech_dbfs: Some(-20.0),
        ambient: None,
        source: LevelSource::RawMic,
        room: RoomSurvey::default(),
    };
    let r = v.resolve(None, Some(&speech_only));
    assert_eq!((r.auto_db, r.auto), (0.0, AutoStatus::NoLevel));
    let r = v.resolve(None, Some(&beam));
    assert_eq!((r.auto_db, r.auto), (0.0, AutoStatus::SourceRejected));
    // `any` admits the beam.
    let mut c = config(-30.0, 6.0, 0.0);
    c.auto.enabled = true;
    c.auto.level_source = LevelAdmission::Any;
    let any = Volume::new(c).unwrap();
    assert_eq!(any.resolve(None, Some(&beam)).auto, AutoStatus::Applied);
}

/// The speech level is information only: two readings that differ only in it
/// resolve alike.
#[test]
fn the_speech_level_does_not_move_the_term() {
    let mut v = plain();
    apply(&mut v, &auto_on()).unwrap();
    let mut whisper = room(-60.0, LevelSource::RawMic);
    whisper.speech_dbfs = Some(-70.0);
    let mut shout = whisper;
    shout.speech_dbfs = Some(-5.0);
    assert_eq!(
        v.resolve(None, Some(&whisper)),
        v.resolve(None, Some(&shout))
    );
}

#[test]
fn a_swing_ceiling_above_the_operator_ceiling_still_applies_the_operator_ceiling() {
    let mut v = plain();
    apply(
        &mut v,
        &VolumeMark {
            auto: Some(true),
            auto_max_db: Some(60.0),
            ..VolumeMark::default()
        },
    )
    .unwrap();
    let r = v.resolve(None, Some(&room(-25.0, LevelSource::RawMic)));
    assert_eq!(r.auto_db, 30.0);
    assert_eq!(r.applied_db(), 6.0);
}

#[test]
fn a_hold_beyond_the_operator_bounds_is_clamped() {
    let mut v = plain();
    let s = apply(
        &mut v,
        &VolumeMark {
            hold_db: Some(60.0),
            auto_max_db: Some(60.0),
            ..VolumeMark::default()
        },
    )
    .unwrap();
    assert_eq!(s.held_db, 6.0);
    assert_eq!(s.auto_max_db, 60.0, "swing bounds are taken as given");
    assert_eq!(v.state().held_db, 6.0);
}

#[test]
fn a_swing_floor_above_the_ceiling_is_refused_whole() {
    let mut v = plain();
    let before = v.state();
    let mark = VolumeMark {
        hold_db: Some(-10.0),
        auto: Some(true),
        auto_min_db: Some(10.0),
        ..VolumeMark::default()
    };
    assert_eq!(apply(&mut v, &mark), Err(Refusal::MinAboveMax));
    assert_eq!(v.state(), before, "nothing applied, not even the hold");
    let both = VolumeMark {
        auto_min_db: Some(-20.0),
        auto_max_db: Some(-25.0),
        ..VolumeMark::default()
    };
    assert_eq!(apply(&mut v, &both), Err(Refusal::MinAboveMax));
    assert_eq!(v.state(), before);
}

#[test]
fn swing_bounds_moved_together_apply() {
    let mut v = plain();
    let s = apply(
        &mut v,
        &VolumeMark {
            auto_min_db: Some(-5.0),
            auto_max_db: Some(5.0),
            ..VolumeMark::default()
        },
    )
    .unwrap();
    assert_eq!((s.auto_min_db, s.auto_max_db), (-5.0, 5.0));
}

#[test]
fn a_non_finite_value_is_refused() {
    let mut v = plain();
    let before = v.state();
    let mark = VolumeMark {
        k_ambient: Some(f32::INFINITY),
        ..VolumeMark::default()
    };
    assert_eq!(apply(&mut v, &mark), Err(Refusal::NonFinite));
    assert_eq!(v.state(), before);
}

#[test]
fn a_mark_with_only_db_says_nothing_and_changes_nothing() {
    let mut v = plain();
    let before = v;
    for db in [-12.0, f32::NAN] {
        let mark = VolumeMark {
            db: Some(db),
            ..VolumeMark::default()
        };
        assert!(said_by(&mut v, &mark).is_empty());
        assert_eq!(v, before);
    }
}

#[test]
fn the_state_reports_each_kind_of_mark() {
    let mut v = plain();
    assert_eq!(
        v.state(),
        VolumeState {
            held_db: 0.0,
            auto: false,
            level_source: LevelAdmission::RawMic,
            k_ambient: 1.0,
            ambient_ref_dbfs: -55.0,
            auto_min_db: -12.0,
            auto_max_db: 6.0,
            min_db: -30.0,
            max_db: 6.0,
        }
    );
    /// A mark and the change it makes to the state.
    type Step = (VolumeMark, fn(&mut VolumeState));
    let steps: [Step; 6] = [
        (
            VolumeMark {
                hold_db: Some(-6.0),
                ..VolumeMark::default()
            },
            |s| s.held_db = -6.0,
        ),
        (auto_on(), |s| s.auto = true),
        (
            VolumeMark {
                k_ambient: Some(0.25),
                ..VolumeMark::default()
            },
            |s| s.k_ambient = 0.25,
        ),
        (
            VolumeMark {
                ambient_ref_dbfs: Some(-70.0),
                ..VolumeMark::default()
            },
            |s| s.ambient_ref_dbfs = -70.0,
        ),
        (
            VolumeMark {
                auto_min_db: Some(-3.0),
                ..VolumeMark::default()
            },
            |s| s.auto_min_db = -3.0,
        ),
        (
            VolumeMark {
                auto_max_db: Some(2.0),
                ..VolumeMark::default()
            },
            |s| s.auto_max_db = 2.0,
        ),
    ];
    let mut expected = v.state();
    for (mark, change) in steps {
        change(&mut expected);
        assert_eq!(apply(&mut v, &mark), Ok(expected), "{mark:?}");
        assert_eq!(v.state(), expected, "{mark:?}");
    }
    let off = VolumeMark {
        auto: Some(false),
        ..VolumeMark::default()
    };
    expected.auto = false;
    assert_eq!(apply(&mut v, &off), Ok(expected));
}

#[test]
fn the_contract_states_the_configured_figures_and_the_callers_levels() {
    let mut c = config(-24.0, 3.0, -6.0);
    c.auto.enabled = true;
    c.auto.k_ambient = 0.5;
    c.auto.ambient_ref_dbfs = -40.0;
    c.auto.min_db = -9.0;
    c.auto.max_db = 6.0;
    for levels in [ContractLevels::Carried, ContractLevels::Absent] {
        assert_eq!(
            c.contract(levels),
            Ok(ContractVolume::new(-24.0, 3.0, true, 0.5, -40.0, -9.0, 6.0, levels).unwrap()),
            "{levels:?}"
        );
    }
}

#[test]
fn the_contract_of_a_refused_configuration_is_the_same_refusal() {
    let mut swing = config(-30.0, 6.0, 0.0);
    swing.auto.min_db = 1.0;
    swing.auto.max_db = 0.0;
    let mut reference = config(-30.0, 6.0, 0.0);
    reference.auto.ambient_ref_dbfs = 3.0;
    let mut slope = config(-30.0, 6.0, 0.0);
    slope.auto.k_ambient = f32::NAN;
    for c in [
        config(1.0, 0.0, 0.5),
        config(-30.0, 6.0, 7.0),
        config(f32::NAN, 6.0, 0.0),
        swing,
        reference,
        slope,
    ] {
        let refused = Volume::new(c).unwrap_err();
        for levels in [ContractLevels::Carried, ContractLevels::Absent] {
            assert_eq!(c.contract(levels), Err(refused), "{c:?}");
        }
    }
}

/// Random marks against random operator bounds never break the state's
/// invariants, and resolving at the resulting state never panics.
#[test]
fn random_markers_never_break_the_invariants() {
    // xorshift32: deterministic, dependency-free.
    let mut seed: u32 = 0x9e37_79b9;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };
    let value = |next: &mut dyn FnMut() -> u32| -> Option<f32> {
        match next() % 8 {
            0..=3 => None,
            4 => Some(f32::NAN),
            _ => Some((next() % 2001) as f32 / 10.0 - 100.0),
        }
    };
    for _ in 0..200 {
        let a = (next() % 61) as f32 - 40.0;
        let c = (next() % 61) as f32 - 40.0;
        let (lo, hi) = if a <= c { (a, c) } else { (c, a) };
        // A start is refused outside the bounds, so it is drawn inside them.
        let held = lo + (next() % 101) as f32 / 100.0 * (hi - lo);
        let mut v = volume(lo, hi, held.clamp(lo, hi));
        for _ in 0..50 {
            let mark = VolumeMark {
                db: value(&mut next),
                hold_db: value(&mut next),
                auto: (next() % 3 == 0).then_some(next() % 2 == 0),
                k_ambient: value(&mut next),
                ambient_ref_dbfs: value(&mut next),
                auto_min_db: value(&mut next),
                auto_max_db: value(&mut next),
            };
            let stamp = i64::from(next() % 5);
            v.mark(&mark, stamp, &mut |_| {});
            let s = v.state();
            assert!(s.held_db >= lo && s.held_db <= hi, "{s:?}");
            assert!(s.auto_min_db <= s.auto_max_db, "{s:?}");
            // A level put into an utterance is finite; marks are where
            // numbers that are not finite can arrive.
            let measured = |next: &mut dyn FnMut() -> u32| value(next).filter(|v| v.is_finite());
            let l = aged(
                measured(&mut next).unwrap_or(-60.0),
                next() % 400_000,
                LevelSource::RawMic,
            );
            let r = v.resolve(value(&mut next), Some(&l));
            assert!(r.applied_db() >= lo && r.applied_db() <= hi, "{r:?}");
        }
    }
}

fn saved_bytes(v: &Volume) -> Vec<u8> {
    let mut bytes = Vec::new();
    v.save(&mut saved::Put::new(&mut bytes));
    bytes
}

/// A state a mark moved: held at −9, automatic on at 0.5 dB per dB, the
/// reference at −40 and a swing of −3 to +3.
fn moved() -> Volume {
    let mut v = plain();
    apply(
        &mut v,
        &VolumeMark {
            hold_db: Some(-9.0),
            auto: Some(true),
            k_ambient: Some(0.5),
            ambient_ref_dbfs: Some(-40.0),
            auto_min_db: Some(-3.0),
            auto_max_db: Some(3.0),
            ..VolumeMark::default()
        },
    )
    .unwrap();
    v
}

fn restored_into(mut into: Volume, bytes: &[u8]) -> Volume {
    let mut take = saved::Take::new(bytes);
    into.restore(&mut take).unwrap();
    take.finish().unwrap();
    into
}

#[test]
fn a_restored_volume_continues_as_the_saved_one() {
    let original = moved();
    let bytes = saved_bytes(&original);
    let restored = restored_into(plain(), &bytes);
    assert_eq!(restored, original);
    assert_eq!(saved_bytes(&restored), bytes);

    let (mut original, mut restored) = (original, restored);
    let lower = VolumeMark {
        hold_db: Some(-12.0),
        auto_max_db: Some(2.0),
        ..VolumeMark::default()
    };
    assert_eq!(
        said_by(&mut restored, &lower),
        said_by(&mut original, &lower)
    );
    for level in [None, Some(room(-30.0, LevelSource::RawMic))] {
        for db in [None, Some(4.0)] {
            assert_eq!(
                restored.resolve(db, level.as_ref()),
                original.resolve(db, level.as_ref())
            );
        }
    }
}

/// The movable figures are the saved ones whatever the restoring state was
/// built with; its bounds and level source stay its own.
#[test]
fn a_restore_puts_the_saved_figures_in_place_of_the_configurations() {
    let original = moved();
    let mut other = config(-20.0, 10.0, 8.0);
    other.auto = AutoPolicy {
        enabled: false,
        level_source: LevelAdmission::Any,
        k_ambient: 2.0,
        ambient_ref_dbfs: -70.0,
        min_db: -1.0,
        max_db: 1.0,
    };
    let restored = restored_into(Volume::new(other).unwrap(), &saved_bytes(&original));
    let state = restored.state();
    let saved = original.state();
    assert_eq!(state.held_db, saved.held_db);
    assert_eq!(state.auto, saved.auto);
    assert_eq!(state.k_ambient, saved.k_ambient);
    assert_eq!(state.ambient_ref_dbfs, saved.ambient_ref_dbfs);
    assert_eq!(state.auto_min_db, saved.auto_min_db);
    assert_eq!(state.auto_max_db, saved.auto_max_db);
    assert_eq!((state.min_db, state.max_db), (-20.0, 10.0));
    assert_eq!(state.level_source, LevelAdmission::Any);
    let level = room(-30.0, LevelSource::Beam);
    assert_eq!(
        restored.resolve(None, Some(&level)).auto,
        AutoStatus::Applied
    );
    assert_eq!(
        original.resolve(None, Some(&level)).auto,
        AutoStatus::SourceRejected
    );
}

/// A reference a mark set outside the range a configuration may start with
/// is a state, and is restored.
#[test]
fn a_reference_a_mark_moved_out_of_the_starting_range_is_restored() {
    let mut original = plain();
    apply(
        &mut original,
        &VolumeMark {
            ambient_ref_dbfs: Some(12.0),
            ..VolumeMark::default()
        },
    )
    .unwrap();
    let restored = restored_into(plain(), &saved_bytes(&original));
    assert_eq!(restored, original);
}

#[test]
fn a_volume_refused_changes_nothing() {
    let bytes = saved_bytes(&moved());
    let refused = |into: Volume, bytes: &[u8]| {
        let mut after = into;
        let mut take = saved::Take::new(bytes);
        let refusal = after.restore(&mut take).unwrap_err();
        assert_eq!(take.left(), bytes.len());
        assert_eq!(after, into);
        refusal
    };

    // Held at −9, outside bounds of −6 to +6.
    assert_eq!(
        refused(volume(-6.0, 6.0, 0.0), &bytes),
        saved::Refused::Value {
            what: "standing volume"
        }
    );
    let mut wrong = bytes.clone();
    wrong[0] ^= 1;
    assert!(matches!(
        refused(plain(), &wrong),
        saved::Refused::Mark { .. }
    ));
    assert!(matches!(
        refused(plain(), &bytes[..bytes.len() - 1]),
        saved::Refused::Short { .. }
    ));

    let figures = |held: f32, k: f32, min: f32, max: f32| {
        let mut bytes = Vec::new();
        let mut put = saved::Put::new(&mut bytes);
        put.mark(VOLUME_MARK);
        put.f32(held);
        put.bool(true);
        put.f32(k);
        put.f32(-50.0);
        put.f32(min);
        put.f32(max);
        for _ in 0..6 {
            put.option(None, saved::Put::i64);
        }
        bytes
    };
    assert_eq!(
        refused(plain(), &figures(0.0, f32::NAN, -3.0, 3.0)),
        saved::Refused::Value {
            what: "volume figure"
        }
    );
    assert_eq!(
        refused(plain(), &figures(0.0, 1.0, 3.0, -3.0)),
        saved::Refused::Value {
            what: "automatic swing"
        }
    );
}

fn hold(db: f32) -> VolumeMark {
    VolumeMark {
        hold_db: Some(db),
        ..VolumeMark::default()
    }
}

#[test]
fn a_mark_of_a_later_stamp_replaces_and_of_an_equal_one_applies() {
    let mut v = plain();
    assert!(matches!(
        said_at(&mut v, &hold(-3.0), 100).as_slice(),
        [Said::Set { .. }]
    ));
    assert!(matches!(
        said_at(&mut v, &hold(-5.0), 200).as_slice(),
        [Said::Set { .. }]
    ));
    assert_eq!(v.state().held_db, -5.0);
    assert!(matches!(
        said_at(&mut v, &hold(-7.0), 200).as_slice(),
        [Said::Set { .. }]
    ));
    assert_eq!(v.state().held_db, -7.0);
}

#[test]
fn a_mark_of_an_earlier_stamp_is_left_out_and_said_stale() {
    let mut v = plain();
    said_at(&mut v, &hold(-5.0), 200);
    let older = hold(-3.0);
    assert_eq!(
        said_at(&mut v, &older, 100),
        [Said::Stale {
            asked: older,
            stamp_unix_ms: 100
        }]
    );
    assert_eq!(v.state().held_db, -5.0);
}

/// Each figure keeps its own stamp: an older mark's attribute that no newer
/// mark set still applies, and takes the older stamp.
#[test]
fn a_mark_with_one_stale_and_one_fresh_attribute_applies_the_fresh() {
    let mut v = plain();
    said_at(&mut v, &hold(-5.0), 200);
    let older = VolumeMark {
        hold_db: Some(-3.0),
        k_ambient: Some(0.25),
        ..VolumeMark::default()
    };
    match said_at(&mut v, &older, 100).as_slice() {
        [
            Said::Stale {
                asked,
                stamp_unix_ms: 100,
            },
            Said::Set { asked: set, state },
        ] => {
            assert_eq!((asked, set), (&older, &older));
            assert_eq!((state.held_db, state.k_ambient), (-5.0, 0.25));
        }
        other => panic!("stale then set, not {other:?}"),
    }
    // `k_ambient` now carries stamp 100: one of 150 replaces it, and the
    // standing volume's 200 still leaves 150's hold out.
    let between = VolumeMark {
        hold_db: Some(-1.0),
        k_ambient: Some(0.75),
        ..VolumeMark::default()
    };
    let said = said_at(&mut v, &between, 150);
    assert!(matches!(
        said.as_slice(),
        [Said::Stale { .. }, Said::Set { .. }]
    ));
    assert_eq!((v.state().held_db, v.state().k_ambient), (-5.0, 0.75));
}

#[test]
fn a_refused_mark_moves_no_stamp() {
    let mut v = plain();
    let bad = VolumeMark {
        hold_db: Some(-4.0),
        auto_min_db: Some(3.0),
        auto_max_db: Some(-3.0),
        ..VolumeMark::default()
    };
    assert!(matches!(
        said_at(&mut v, &bad, 500).as_slice(),
        [Said::Refused {
            why: Refusal::MinAboveMax,
            ..
        }]
    ));
    assert_eq!(v, plain());
    assert!(matches!(
        said_at(&mut v, &hold(-2.0), 100).as_slice(),
        [Said::Set { .. }]
    ));
    assert_eq!(v.state().held_db, -2.0);
}

/// A mark whose every attribute is stale says only that, even where the rest
/// would have been refused.
#[test]
fn a_wholly_stale_mark_says_only_stale() {
    let mut v = plain();
    said_at(&mut v, &hold(-5.0), 200);
    let older = hold(f32::NAN);
    assert!(matches!(
        said_at(&mut v, &older, 100).as_slice(),
        [Said::Stale { .. }]
    ));
}

#[test]
fn the_stamps_are_saved_and_restored() {
    let mut original = plain();
    said_at(&mut original, &hold(-5.0), 200);
    let restored = restored_into(plain(), &saved_bytes(&original));
    assert_eq!(restored, original);
    let (mut original, mut restored) = (original, restored);
    for stamp in [100, 200, 300] {
        assert_eq!(
            said_at(&mut restored, &hold(-1.0), stamp),
            said_at(&mut original, &hold(-1.0), stamp)
        );
    }
}

#[test]
fn bytes_of_the_earlier_layout_are_refused() {
    let mut bytes = Vec::new();
    let mut put = saved::Put::new(&mut bytes);
    put.mark(u32::from_le_bytes(*b"vol1"));
    put.f32(0.0);
    put.bool(false);
    put.f32(1.0);
    put.f32(-50.0);
    put.f32(-3.0);
    put.f32(3.0);
    let mut into = plain();
    let mut take = saved::Take::new(&bytes);
    assert!(matches!(
        into.restore(&mut take),
        Err(saved::Refused::Mark { .. })
    ));
    assert_eq!(into, plain());
}
