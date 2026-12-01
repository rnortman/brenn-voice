//! A stand-in XVF3800 for tests of the state read: a read-only chip answering
//! each register of the state table as scripted, and two clocks a test steps.
//! Their time is fake: a reading of either is no host's clock.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use audio_input::ClockPair;
use xvf3800_ctrl::state::{STATE_REGISTER_COUNT, STATE_REGISTERS};
use xvf3800_ctrl::{ControlRead, STATUS_DONE};

/// A clock that advances by one microsecond on each reading, from 100.
#[derive(Clone)]
pub struct Ticks(Arc<AtomicU64>);

impl Ticks {
    pub fn new() -> Self {
        Ticks(Arc::new(AtomicU64::new(100)))
    }

    pub fn pair(&self) -> ClockPair {
        let t = self.0.fetch_add(1, Ordering::SeqCst);
        ClockPair {
            mono_us: t,
            wall_us: 1_794_000_000_000_000 + t,
        }
    }
}

impl Default for Ticks {
    fn default() -> Self {
        Self::new()
    }
}

/// A clock read without advancing it, moved only by whoever holds it: the
/// stand-in chip, by each transfer's cost and each retry delay.
#[derive(Clone)]
pub struct FakeTime(Arc<AtomicU64>);

/// Where fake time starts, in microseconds.
pub const T0: u64 = 1_000;

impl FakeTime {
    pub fn new() -> Self {
        FakeTime(Arc::new(AtomicU64::new(T0)))
    }

    pub fn now(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }

    pub fn advance(&self, us: u64) {
        self.0.fetch_add(us, Ordering::SeqCst);
    }

    pub fn pair(&self) -> ClockPair {
        let t = self.now();
        ClockPair {
            mono_us: t,
            wall_us: 1_794_000_000_000_000 + t,
        }
    }
}

impl Default for FakeTime {
    fn default() -> Self {
        Self::new()
    }
}

/// One answer of the stand-in chip.
#[derive(Clone, Copy)]
pub enum Answer {
    /// Status done, the payload filled with the register's index.
    Done,
    Status(u8),
    Stall,
    Fail,
    /// A transfer the system reports as interrupted by a signal.
    Interrupted,
}

#[derive(Debug)]
pub enum FakeError {
    Stall,
    TimedOut,
    Interrupted,
}

impl std::fmt::Display for FakeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FakeError::Stall => write!(f, "stalled"),
            FakeError::TimedOut => write!(f, "timed out"),
            FakeError::Interrupted => write!(f, "Interrupted system call"),
        }
    }
}

/// Whether `e` is a transfer the system reports as interrupted by a signal.
pub fn interrupted(e: &FakeError) -> bool {
    matches!(e, FakeError::Interrupted)
}

/// A read-only chip answering each register by its row, running `on_read`
/// before every transfer. With `time`, each transfer advances it by `cost_us`
/// and each retry delay by the delay.
pub struct Chip {
    pub answers: [Answer; STATE_REGISTER_COUNT],
    pub on_read: Box<dyn FnMut()>,
    pub transfers: Rc<Cell<u32>>,
    pub time: Option<(FakeTime, u64)>,
    /// The fake time at which each transfer began.
    pub began: Rc<RefCell<Vec<u64>>>,
}

impl Chip {
    pub fn answering(answers: [Answer; STATE_REGISTER_COUNT]) -> Self {
        Chip {
            answers,
            on_read: Box::new(|| {}),
            transfers: Rc::new(Cell::new(0)),
            time: None,
            began: Rc::new(RefCell::new(Vec::new())),
        }
    }

    pub fn timed(answers: [Answer; STATE_REGISTER_COUNT], time: &FakeTime, cost_us: u64) -> Self {
        Chip {
            time: Some((time.clone(), cost_us)),
            ..Chip::answering(answers)
        }
    }
}

impl ControlRead for Chip {
    type Error = FakeError;

    fn control_read_once(
        &mut self,
        resid: u8,
        cmd: u8,
        payload: &mut [u8],
        _attempt: u32,
    ) -> Result<u8, FakeError> {
        (self.on_read)();
        self.transfers.set(self.transfers.get() + 1);
        if let Some((time, cost_us)) = &self.time {
            self.began.borrow_mut().push(time.now());
            time.advance(*cost_us);
        }
        let row = STATE_REGISTERS
            .iter()
            .position(|r| r.resid == resid && r.cmd == cmd)
            .expect("a register of the table");
        match self.answers[row] {
            Answer::Done => {
                payload.fill(row as u8);
                Ok(STATUS_DONE)
            }
            Answer::Status(s) => Ok(s),
            Answer::Stall => Err(FakeError::Stall),
            Answer::Fail => Err(FakeError::TimedOut),
            Answer::Interrupted => Err(FakeError::Interrupted),
        }
    }

    fn delay_ms(&mut self, ms: u32) {
        if let Some((time, _)) = &self.time {
            time.advance(u64::from(ms) * 1_000);
        }
    }

    fn refused(err: &FakeError) -> bool {
        matches!(err, FakeError::Stall)
    }
}

pub fn all_done() -> [Answer; STATE_REGISTER_COUNT] {
    [Answer::Done; STATE_REGISTER_COUNT]
}
