use std::rc::Rc;
use std::sync::Arc;

use scripted_chip::{Answer, Chip, FakeError, FakeTime, T0, Ticks, all_done, interrupted};
use xvf3800_ctrl::state::{STATE_REGISTER_COUNT, STATE_REGISTERS};
use xvf3800_ctrl::{STATUS_DONE, STATUS_RETRY, USB_RETRY};

use super::*;

const BUDGET_US: u64 = 2_000_000;

#[test]
fn refusals_are_recorded_and_the_read_goes_on() {
    let mut answers = all_done();
    answers[2] = Answer::Status(3);
    answers[11] = Answer::Stall;
    let ticks = Ticks::new();
    let got = read_bounded(
        Chip::answering(answers),
        || ticks.pair(),
        &AtomicBool::new(false),
        interrupted,
    );
    let DeviceState::Read { registers, .. } = got else {
        panic!("expected read, got {got:?}");
    };
    assert_eq!(
        registers["bld_repo_hash"].reading,
        RegisterReading::Refused {
            refused: RegisterRefusal::Status {
                status: 3,
                attempts: 1
            }
        }
    );
    assert_eq!(
        registers["aec_asroutgain"].reading,
        RegisterReading::Refused {
            refused: RegisterRefusal::Declined
        }
    );
    assert!(matches!(
        registers["i2s_dac_dsp_enable"].reading,
        RegisterReading::Read { .. }
    ));
}

#[test]
fn a_retry_status_after_the_budget_is_a_refusal_with_its_attempts() {
    let mut answers = all_done();
    answers[0] = Answer::Status(STATUS_RETRY);
    let chip = Chip::answering(answers);
    let transfers = Rc::clone(&chip.transfers);
    let ticks = Ticks::new();
    let got = read_bounded(chip, || ticks.pair(), &AtomicBool::new(false), interrupted);
    let DeviceState::Read { registers, .. } = got else {
        panic!("expected read, got {got:?}");
    };
    let RegisterReading::Refused {
        refused: RegisterRefusal::Status { status, attempts },
    } = registers["version"].reading
    else {
        panic!("expected a status refusal");
    };
    assert_eq!(status, STATUS_RETRY);
    let budget = USB_RETRY.max_retries + 1;
    assert_eq!(attempts, budget);
    assert_eq!(
        transfers.get(),
        budget + STATE_REGISTER_COUNT as u32 - 1,
        "every attempt at version, then one transfer per other register"
    );
}

#[test]
fn a_failed_transfer_ends_the_read_and_names_its_register() {
    let mut answers = all_done();
    answers[4] = Answer::Fail;
    let chip = Chip::answering(answers);
    let transfers = Rc::clone(&chip.transfers);
    let ticks = Ticks::new();
    let got = read_bounded(chip, || ticks.pair(), &AtomicBool::new(false), interrupted);
    assert_eq!(transfers.get(), 5);
    assert_eq!(
        got,
        DeviceState::Unavailable {
            why: UnavailableWhy::Transfer,
            detail: "reading audio_mgr_op_l (resid 35, cmd 15) failed: timed out".to_owned(),
            kind: Some("xvf3800".to_owned()),
            begun_mono_us: Some(100),
            wall_us: Some(1_794_000_000_000_100),
        }
    );
}

/// The fields of a `cut_short` state, or a panic naming what came instead.
struct CutShortState {
    why: CutShortWhy,
    at: String,
    detail: String,
    begun_mono_us: u64,
    ended_mono_us: u64,
    registers: BTreeMap<String, RegisterEntry>,
}

fn cut_short(state: DeviceState) -> CutShortState {
    let DeviceState::CutShort {
        why,
        at,
        detail,
        kind,
        begun_mono_us,
        ended_mono_us,
        wall_us,
        registers,
    } = state
    else {
        panic!("expected cut_short, got {state:?}");
    };
    assert_eq!(kind, "xvf3800");
    assert_eq!(wall_us, 1_794_000_000_000_000 + begun_mono_us);
    assert!(!registers.contains_key(&at), "{at} is in registers");
    CutShortState {
        why,
        at,
        detail,
        begun_mono_us,
        ended_mono_us,
        registers,
    }
}

/// The registers' names in table order; every key is a register of the
/// table.
fn names(registers: &BTreeMap<String, RegisterEntry>) -> Vec<&'static str> {
    let names: Vec<_> = STATE_REGISTERS
        .iter()
        .map(|r| r.name)
        .filter(|n| registers.contains_key(*n))
        .collect();
    assert_eq!(names.len(), registers.len(), "a key outside the table");
    names
}

fn first(n: usize) -> Vec<&'static str> {
    STATE_REGISTERS[..n].iter().map(|r| r.name).collect()
}

/// Read `chip` with `time` as the clock.
fn read_timed(chip: Chip, time: &FakeTime, stop: &AtomicBool) -> DeviceState {
    read_bounded(chip, || time.pair(), stop, interrupted)
}

#[test]
fn a_chip_answering_retry_throughout_is_cut_by_the_deadline() {
    let time = FakeTime::new();
    let chip = Chip::timed(
        [Answer::Status(STATUS_RETRY); STATE_REGISTER_COUNT],
        &time,
        0,
    );
    let began = Rc::clone(&chip.began);
    let got = cut_short(read_timed(chip, &time, &AtomicBool::new(false)));
    assert_eq!(got.why, CutShortWhy::Deadline);
    assert_eq!(got.at, "bld_msg");
    assert_eq!(names(&got.registers), ["version"]);
    assert_eq!(
        got.registers["version"].reading,
        RegisterReading::Refused {
            refused: RegisterRefusal::Status {
                status: STATUS_RETRY,
                attempts: USB_RETRY.max_retries + 1
            }
        }
    );
    let began = began.borrow();
    assert!(
        began.iter().all(|&t| t - T0 < BUDGET_US),
        "a transfer began at or after the budget"
    );
    assert_eq!(began.len(), 101 + 100, "version's 101, then bld_msg's 100");
    assert_eq!(
        got.detail,
        format!(
            "the state read's 2 s had passed; cut at bld_msg (resid 48, cmd 1) after 100 \
             transfers answering status {STATUS_RETRY}"
        )
    );
}

#[test]
fn slow_answers_are_cut_within_one_transfer_of_the_budget() {
    let time = FakeTime::new();
    let cost = 400_000;
    let chip = Chip::timed(all_done(), &time, cost);
    let transfers = Rc::clone(&chip.transfers);
    let got = cut_short(read_timed(chip, &time, &AtomicBool::new(false)));
    assert_eq!(got.why, CutShortWhy::Deadline);
    assert_eq!(names(&got.registers), first(5));
    assert_eq!(got.at, STATE_REGISTERS[5].name);
    assert_eq!(transfers.get(), 5);
    assert_eq!(got.begun_mono_us, T0);
    assert!(got.ended_mono_us - got.begun_mono_us <= BUDGET_US + cost);
    assert!(
        got.detail
            .ends_with("cut at audio_mgr_op_r (resid 35, cmd 19) with no transfer answered for it"),
        "{}",
        got.detail
    );
}

#[test]
fn retry_answers_each_taking_the_timeout_end_within_the_stated_bound() {
    let time = FakeTime::new();
    let chip = Chip::timed(
        [Answer::Status(STATUS_RETRY); STATE_REGISTER_COUNT],
        &time,
        1_000_000,
    );
    let transfers = Rc::clone(&chip.transfers);
    let got = cut_short(read_timed(chip, &time, &AtomicBool::new(false)));
    assert_eq!(got.why, CutShortWhy::Deadline);
    assert_eq!(got.at, "version");
    assert!(got.registers.is_empty());
    assert_eq!(transfers.get(), 2);
    assert!(got.ended_mono_us - got.begun_mono_us <= 3_010_000);
    assert!(time.now() - T0 <= 3_010_000);
}

#[test]
fn a_stop_after_some_transfers_keeps_what_was_read_and_asks_no_more() {
    for k in [1u32, 4, 16] {
        let stop = Arc::new(AtomicBool::new(false));
        let time = FakeTime::new();
        let mut chip = Chip::timed(all_done(), &time, 9_000);
        let transfers = Rc::clone(&chip.transfers);
        let seen = Rc::clone(&chip.transfers);
        let flag = Arc::clone(&stop);
        chip.on_read = Box::new(move || {
            if seen.get() + 1 == k {
                flag.store(true, Ordering::SeqCst);
            }
        });
        let got = cut_short(read_timed(chip, &time, &stop));
        assert_eq!(got.why, CutShortWhy::Stopped, "k={k}");
        assert_eq!(names(&got.registers), first(k as usize), "k={k}");
        assert_eq!(got.at, STATE_REGISTERS[k as usize].name, "k={k}");
        assert_eq!(transfers.get(), k, "k={k}");
        assert!(
            got.detail
                .starts_with("the recorder was told to stop; cut at"),
            "{}",
            got.detail
        );
    }
}

#[test]
fn a_stop_before_the_read_makes_no_transfer() {
    let time = FakeTime::new();
    let chip = Chip::timed(all_done(), &time, 9_000);
    let transfers = Rc::clone(&chip.transfers);
    let got = cut_short(read_timed(chip, &time, &AtomicBool::new(true)));
    assert_eq!(got.why, CutShortWhy::Stopped);
    assert_eq!(got.at, "version");
    assert!(got.registers.is_empty());
    assert_eq!(transfers.get(), 0);
    assert_eq!(got.begun_mono_us, got.ended_mono_us);
}

#[test]
fn the_stop_is_reported_when_the_deadline_has_also_passed() {
    let stop = Arc::new(AtomicBool::new(false));
    let time = FakeTime::new();
    let mut chip = Chip::timed(all_done(), &time, BUDGET_US);
    let flag = Arc::clone(&stop);
    chip.on_read = Box::new(move || flag.store(true, Ordering::SeqCst));
    let got = cut_short(read_timed(chip, &time, &stop));
    assert_eq!(got.why, CutShortWhy::Stopped);
    assert_eq!(names(&got.registers), ["version"]);
}

/// A chip whose register `row` answers `answer`, and whose hook sets the
/// stop flag at that register's transfer when `set_stop`.
fn failing_at(row: usize, answer: Answer, set_stop: bool) -> (DeviceState, u32) {
    let stop = Arc::new(AtomicBool::new(false));
    let time = FakeTime::new();
    let mut answers = all_done();
    answers[row] = answer;
    let mut chip = Chip::timed(answers, &time, 9_000);
    let transfers = Rc::clone(&chip.transfers);
    let seen = Rc::clone(&chip.transfers);
    let flag = Arc::clone(&stop);
    chip.on_read = Box::new(move || {
        if set_stop && seen.get() == row as u32 {
            flag.store(true, Ordering::SeqCst);
        }
    });
    let state = read_timed(chip, &time, &stop);
    (state, transfers.get())
}

#[test]
fn a_transfer_interrupted_by_the_stop_is_a_stop() {
    let (state, transfers) = failing_at(3, Answer::Interrupted, true);
    assert_eq!(transfers, 4);
    let got = cut_short(state);
    assert_eq!(got.why, CutShortWhy::Stopped);
    assert_eq!(got.at, "bld_modified");
    assert_eq!(names(&got.registers), first(3));
    assert_eq!(
        got.detail,
        "the recorder was told to stop, and the signal interrupted a transfer: Interrupted \
         system call; cut at bld_modified (resid 48, cmd 4) with no transfer answered for it"
    );
}

#[test]
fn an_interrupted_transfer_without_a_stop_or_a_failure_during_one_is_a_transfer_failure() {
    for (answer, set_stop, words) in [
        (Answer::Interrupted, false, "Interrupted system call"),
        (Answer::Fail, true, "timed out"),
    ] {
        let (state, _) = failing_at(3, answer, set_stop);
        let DeviceState::Unavailable { why, detail, .. } = state else {
            panic!("expected unavailable, got {state:?}");
        };
        assert_eq!(why, UnavailableWhy::Transfer);
        assert_eq!(
            detail,
            format!("reading bld_modified (resid 48, cmd 4) failed: {words}")
        );
    }
}

#[test]
fn a_read_whose_last_transfer_ends_after_the_budget_is_read() {
    let time = FakeTime::new();
    // Seventeen transfers of 120 ms: the last begins at 1.92 s and ends at
    // 2.04 s.
    let cost = 120_000;
    let chip = Chip::timed(all_done(), &time, cost);
    let got = read_timed(chip, &time, &AtomicBool::new(false));
    let DeviceState::Read { registers, .. } = got else {
        panic!("expected read, got {got:?}");
    };
    assert_eq!(registers.len(), STATE_REGISTER_COUNT);
    let elapsed = time.now() - T0;
    assert!(elapsed > BUDGET_US, "{elapsed}");
    assert!(
        elapsed - cost < BUDGET_US,
        "the last transfer began at {}",
        elapsed - cost
    );
}

#[test]
fn every_kind_decodes_and_a_non_finite_float_is_null() {
    assert_eq!(decode(Kind::U8s, &[8, 0]), serde_json::json!([8, 0]));
    assert_eq!(
        decode(Kind::Ascii, b"ua-io16-6ch-lin\0\0\0"),
        serde_json::json!("ua-io16-6ch-lin")
    );
    assert_eq!(decode(Kind::Ascii, b"FALSE"), serde_json::json!("FALSE"));
    assert_eq!(
        decode(Kind::I32, &(-32i32).to_le_bytes()),
        serde_json::json!(-32)
    );
    assert_eq!(
        decode(Kind::F32, &[0x33, 0x33, 0xf3, 0x3f]),
        serde_json::json!(1.9)
    );
    assert_eq!(
        decode(Kind::F32, &10.0f32.to_le_bytes()),
        serde_json::json!(10.0)
    );
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert!(decode(Kind::F32, &bad.to_le_bytes()).is_null(), "{bad}");
    }
}

#[test]
fn a_non_finite_reading_keeps_its_bytes() {
    struct Nan;
    impl ControlRead for Nan {
        type Error = FakeError;
        fn control_read_once(
            &mut self,
            _: u8,
            _: u8,
            payload: &mut [u8],
            _: u32,
        ) -> Result<u8, FakeError> {
            for chunk in payload.chunks_mut(4) {
                let n = chunk.len();
                chunk.copy_from_slice(&f32::NAN.to_le_bytes()[..n]);
            }
            Ok(STATUS_DONE)
        }
        fn delay_ms(&mut self, _: u32) {}
        fn refused(_: &FakeError) -> bool {
            false
        }
    }
    let ticks = Ticks::new();
    let got = read_bounded(Nan, || ticks.pair(), &AtomicBool::new(false), interrupted);
    let DeviceState::Read { registers, .. } = got else {
        panic!("expected read, got {got:?}");
    };
    assert_eq!(
        registers["audio_mgr_ref_gain"].reading,
        RegisterReading::Read {
            bytes: "0000c07f".to_owned(),
            value: serde_json::Value::Null,
        }
    );
}
