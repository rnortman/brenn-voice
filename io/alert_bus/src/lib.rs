//! A process's troubles raised as operator alerts on an attachment to
//! brenn's bus.
//!
//! [`start`] starts one thread, named `alert_bus`, and returns it as an
//! [`Alerter`] with the [`Sender`] troubles are sent on. The sender is
//! cloned to each place a trouble is seen; nothing a sender sends waits, and
//! a send after the thread has ended is dropped by its sender. The thread
//! takes each [`Trouble`] in the order sent and hands it to the [`Policy`].
//! For each [`Told`](alert_policy::Told) the policy answers, it makes the
//! one call on the [`Attachment`] within its budget where the policy raises
//! it, and tells the policy when the alert was not sent; it hands the
//! [`Outcome`] of every one, raised or not, to its caller's closure on its
//! own thread. One call at a time: alerts are raised in order, and a slow
//! one delays only those after it.
//!
//! [`Alerter::finish`] lets every trouble sent before it be taken, each
//! alert still queued tried within its budget, and joins the thread. An
//! [`Alerter`] dropped without it stops the thread within one 100 ms slice,
//! giving up the call under way; what was queued is not raised.
//!
//! [`line`] writes an outcome as `alert_handed_off`, `alert_not_handed_off`
//! or `alert_not_raised`, each carrying the whole alert: the line is the
//! only record of an alert the server drops, the attachment never took or
//! the policy did not raise. `alert_handed_off` says
//! `"delivery": "unconfirmed"`, because a hand-off is all the attachment
//! knows of an alert.
//!
//! Clocks: the thread reads the host's monotonic clock, from one origin taken
//! by [`start`], when it takes a trouble and not when the trouble was sent;
//! that reading is the policy's `now`. The budget, [`BUDGET`] and the 100 ms
//! slice are durations on the same clock. A trouble and an outcome carry no
//! reading, index or stream.

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use alert_policy::{Kind, NotRaised, Policy, Trouble};
use bus::{Alert, AlertFailure};
use bus_attachment::Attachment;
use event_lines::Lines;
use serde::Serialize;

#[cfg(test)]
mod tests;

/// How long one alert waits for the attachment's supervisor to take it.
pub const BUDGET: Duration = Duration::from_secs(10);

/// The longest the thread waits before it reads its flags again.
const SLICE: Duration = Duration::from_millis(100);

/// What became of one trouble the policy told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub kind: Kind,
    /// The alert as raised, or as it would have been.
    pub alert: Alert,
    /// Troubles of the kind not alerted since the last alert of it.
    pub earlier: u32,
    pub raised: Raised,
}

/// Whether an alert was raised and handed to the live attachment, and why
/// not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Raised {
    HandedOff,
    NotHandedOff(AlertFailure),
    /// The policy did not raise it.
    NotRaised(NotRaised),
}

/// The thread that raises alerts. Finish it with [`Alerter::finish`]; a drop
/// without it gives up what is queued.
pub struct Alerter {
    finishing: Arc<AtomicBool>,
    abandoned: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// Starts the thread, raising on `attachment` what `policy` says, each alert
/// within `budget`, and handing each [`Outcome`] to `told` on the thread.
/// Returns it and where troubles are sent.
pub fn start(
    attachment: Arc<Attachment>,
    policy: Policy,
    budget: Duration,
    told: impl FnMut(Outcome) + Send + 'static,
) -> (Alerter, Sender<Trouble>) {
    let (troubles, taken) = mpsc::channel();
    let finishing = Arc::new(AtomicBool::new(false));
    let abandoned = Arc::new(AtomicBool::new(false));
    let raising = Raising {
        attachment,
        policy,
        budget,
        origin: Instant::now(),
        finishing: Arc::clone(&finishing),
        abandoned: Arc::clone(&abandoned),
    };
    let thread = thread::Builder::new()
        .name("alert_bus".to_owned())
        .spawn(move || raising.run(&taken, told))
        .expect("the alert_bus thread starts");
    (
        Alerter {
            finishing,
            abandoned,
            thread: Some(thread),
        },
        troubles,
    )
}

impl Alerter {
    /// Every trouble sent before this call is taken, each alert it comes to
    /// tried within the budget, then the thread joined. It does not wait for
    /// the senders to be dropped, and interrupts nothing.
    pub fn finish(mut self) {
        self.finishing.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            join(thread);
        }
    }
}

impl Drop for Alerter {
    /// Gives up the call under way and what is queued, and joins the thread.
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.abandoned.store(true, Ordering::SeqCst);
            join(thread);
        }
    }
}

/// Joins the thread, passing on a panic of its own.
fn join(thread: JoinHandle<()>) {
    if let Err(panic) = thread.join() {
        std::panic::resume_unwind(panic);
    }
}

/// What the thread holds.
struct Raising {
    attachment: Arc<Attachment>,
    policy: Policy,
    budget: Duration,
    origin: Instant,
    finishing: Arc<AtomicBool>,
    abandoned: Arc<AtomicBool>,
}

impl Raising {
    fn run(mut self, taken: &Receiver<Trouble>, mut told: impl FnMut(Outcome)) {
        while !self.abandoned.load(Ordering::SeqCst) {
            let trouble = if self.finishing.load(Ordering::SeqCst) {
                match taken.try_recv() {
                    Ok(trouble) => trouble,
                    Err(_) => return,
                }
            } else {
                match taken.recv_timeout(SLICE) {
                    Ok(trouble) => trouble,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            };
            if let Some(outcome) = self.raise(&trouble) {
                told(outcome);
            }
        }
    }

    /// Asks the policy of `trouble` and raises what it says to raise.
    fn raise(&mut self, trouble: &Trouble) -> Option<Outcome> {
        let said = self.policy.take(trouble, self.origin.elapsed())?;
        let raised = match said.not_raised {
            Some(not) => Raised::NotRaised(not),
            None => {
                let abandoned = &self.abandoned;
                let handed = self.attachment.alert(&said.alert, self.budget, &mut || {
                    abandoned.load(Ordering::SeqCst)
                });
                settle(&mut self.policy, said.kind, &handed);
                match handed {
                    Ok(()) => Raised::HandedOff,
                    Err(failure) => Raised::NotHandedOff(failure),
                }
            }
        };
        Some(Outcome {
            kind: said.kind,
            alert: said.alert,
            earlier: said.earlier,
            raised,
        })
    }
}

/// Tells `policy` that the alert of `kind` it last said was not sent, when
/// `handed` failed with nothing that may still page.
fn settle(policy: &mut Policy, kind: Kind, handed: &Result<(), AlertFailure>) {
    if let Err(failure) = handed
        && !failure.may_still_page()
    {
        policy.unsent(kind);
    }
}

/// The fields every line carries: the whole alert and its count.
#[derive(Serialize)]
struct Said<'a> {
    kind: &'static str,
    severity: &'static str,
    title: &'a str,
    body: &'a str,
    earlier: u32,
}

#[derive(Serialize)]
struct HandedOff<'a> {
    #[serde(flatten)]
    said: Said<'a>,
    delivery: &'static str,
}

#[derive(Serialize)]
struct NotHandedOff<'a> {
    #[serde(flatten)]
    said: Said<'a>,
    reason: &'static str,
    detail: String,
    may_still_page: bool,
}

#[derive(Serialize)]
struct NotRaisedLine<'a> {
    #[serde(flatten)]
    said: Said<'a>,
    reason: &'static str,
}

/// Writes `outcome` as `alert_handed_off`, with `kind`, `severity`, `title`,
/// `body`, `earlier` and `"delivery": "unconfirmed"`; as
/// `alert_not_handed_off`, with the same five, `reason` (`not_attached`,
/// `not_granted`, `timed_out`, `interrupted`, `ended` or `fault`), `detail`,
/// the failure's text, and `may_still_page`; or as `alert_not_raised`, with
/// the same five and `reason` (`held_down`, `once_per_run` or
/// `at_next_attach`).
pub fn line<W: Write>(lines: &mut Lines<W>, outcome: &Outcome) {
    let said = Said {
        kind: outcome.kind.name(),
        severity: outcome.alert.severity.name(),
        title: &outcome.alert.title,
        body: &outcome.alert.body,
        earlier: outcome.earlier,
    };
    match &outcome.raised {
        Raised::HandedOff => lines.emit(
            "alert_handed_off",
            &HandedOff {
                said,
                delivery: "unconfirmed",
            },
        ),
        Raised::NotHandedOff(failure) => lines.emit(
            "alert_not_handed_off",
            &NotHandedOff {
                said,
                reason: failure.name(),
                detail: failure.to_string(),
                may_still_page: failure.may_still_page(),
            },
        ),
        Raised::NotRaised(not) => lines.emit(
            "alert_not_raised",
            &NotRaisedLine {
                said,
                reason: not.name(),
            },
        ),
    }
}
