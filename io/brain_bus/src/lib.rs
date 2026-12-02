//! The brain link carried over an attachment to brenn's bus.
//!
//! A [`Carrier`] holds a [`Link`] and a shared [`Attachment`]. It reads the
//! attachment's events into the link, tells the link the time, and makes
//! every call the link asks for. Each call runs on a thread of its own, which
//! makes the one call on the attachment with its budget and sends the answer
//! back; the next [`Carrier::pump`] hands it to the link. A call the server
//! is slow to answer therefore parks nothing: events are read and other calls
//! go out meanwhile.
//!
//! Calls are not ordered among themselves. Two publishes from two
//! [`Carrier::send`]s, or a send and a publish the link asked for, each go out
//! on their own thread, and the server may read them in either order, on one
//! channel or on two: a wake sent just before an utterance may reach the
//! server after it.
//!
//! The carrier is owned by one thread, which pumps it; which thread that is,
//! is its caller's. An answer is said by the first pump after it arrives, so a
//! caller that wants outcomes promptly pumps with a short wait.
//!
//! Clocks: the carrier reads the host's monotonic clock, from one origin taken
//! by [`Carrier::new`], and that reading is the link's `now`. [`Budgets`] and
//! a pump's `wait` are durations on the same clock. Nothing here is handed a
//! frame, a frame index or a stream key; a caller that sets a [`Said`] beside
//! frames stamps it where it takes it in.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use brain_link::{Action, Link, Outbound, Purpose, Said, UnknownRoute};
use bus::{CallFailure, RecvFailure, Subscribed};
use bus_attachment::Attachment;

/// How long each call waits for the server's answer, on the host's monotonic
/// clock. A call thread lives at most its budget, and less when the carrier
/// is dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budgets {
    pub publish: Duration,
    pub subscribe: Duration,
}

impl Default for Budgets {
    /// Ten seconds each.
    fn default() -> Budgets {
        Budgets {
            publish: Duration::from_secs(10),
            subscribe: Duration::from_secs(10),
        }
    }
}

/// A call's answer, sent back from its thread.
enum Answer {
    Subscribed {
        channel: String,
        answer: Result<Subscribed, CallFailure>,
    },
    Published {
        purpose: Purpose,
        outcome: Result<(), CallFailure>,
    },
}

/// A link carried over an attachment. See the crate documentation.
pub struct Carrier {
    link: Link,
    attachment: Arc<Attachment>,
    budgets: Budgets,
    origin: Instant,
    answers: Receiver<Answer>,
    answer: Sender<Answer>,
    /// Raised on drop; every call thread's `interrupted` reads it.
    stop: Arc<AtomicBool>,
    calls: Vec<JoinHandle<()>>,
}

impl Carrier {
    /// A carrier for `link` over `attachment`, with the origin of the link's
    /// clock taken now. Nothing is fed to the link: it learns of the first
    /// attachment from the first event [`Carrier::pump`] reads.
    ///
    /// The carrier is the attachment's one reader, and the attachment has had
    /// no event read from it. A caller that read the first
    /// [`bus::Event::Attached`] itself and then built a carrier has a link
    /// that is never told it is attached and asks for nothing; that is not
    /// detected.
    pub fn new(link: Link, attachment: Arc<Attachment>, budgets: Budgets) -> Carrier {
        let (answer, answers) = mpsc::channel();
        Carrier {
            link,
            attachment,
            budgets,
            origin: Instant::now(),
            answers,
            answer,
            stop: Arc::new(AtomicBool::new(false)),
            calls: Vec::new(),
        }
    }

    /// One turn: hands the link every call answer that has come in, reads at
    /// most one event within `wait` on the host's monotonic clock and feeds it
    /// to the link, tells the link the time, and starts every call the link
    /// asked for. What the link says goes to `said`.
    ///
    /// `Ok(())` is a pump that ran, with or without an event.
    /// [`RecvFailure::Interrupted`] is `interrupted` having answered true,
    /// which it is asked at least every 100 ms while the read waits; nothing
    /// has ended and the carrier may be pumped again. [`RecvFailure::Ended`]
    /// is the attachment over for good, after the link has been told and has
    /// said it; the carrier is not pumped again.
    pub fn pump(
        &mut self,
        wait: Duration,
        interrupted: &mut dyn FnMut() -> bool,
        said: &mut impl FnMut(Said),
    ) -> Result<(), RecvFailure> {
        self.reap();
        let mut actions = Vec::new();
        self.answered(&mut actions, said);
        self.start(actions);

        let mut actions = Vec::new();
        let result = match self.attachment.recv(Some(wait), interrupted) {
            Ok(Some(event)) => {
                let now = self.now();
                self.link
                    .event(&event, now, &mut |action| actions.push(action), said);
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(RecvFailure::Interrupted) => Err(RecvFailure::Interrupted),
            Err(RecvFailure::Ended(end)) => {
                self.link.ended(&end, said);
                Err(RecvFailure::Ended(end))
            }
        };
        if result.is_ok() {
            let now = self.now();
            self.link.time(now, &mut |action| actions.push(action));
        }
        self.start(actions);
        result
    }

    /// Hands one outbound body to the link and starts the publish it asks
    /// for. It does not wait: the outcome is said by a later
    /// [`Carrier::pump`]. A wake on a route with no wake channel starts
    /// nothing.
    ///
    /// The publish is not ordered after any earlier one: the server may read
    /// a body sent later first.
    // TODO(correctness-probe-wake-and-utterance-race-to-the-server): a turn's
    // publishes reach the server in no set order.
    pub fn send(&mut self, route: &str, body: Outbound<'_>) -> Result<(), UnknownRoute> {
        let mut actions = Vec::new();
        self.link
            .send(route, body, &mut |action| actions.push(action))?;
        self.start(actions);
        Ok(())
    }

    /// Stops every call in flight and discards its answer; see `Drop`. The
    /// attachment is not closed: its other holders may still use it.
    pub fn close(self) {
        drop(self);
    }

    fn now(&self) -> Duration {
        self.origin.elapsed()
    }

    /// Hands the link every answer that has come in.
    fn answered(&mut self, actions: &mut Vec<Action>, said: &mut impl FnMut(Said)) {
        loop {
            let answer = match self.answers.try_recv() {
                Ok(answer) => answer,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    unreachable!("the carrier holds a sender")
                }
            };
            let act = &mut |action| actions.push(action);
            match answer {
                Answer::Subscribed { channel, answer } => {
                    let now = self.now();
                    self.link.subscribed(&channel, answer, now, act, said);
                }
                Answer::Published { purpose, outcome } => {
                    // Every purpose handed back here came from an action this
                    // link asked for, so a refusal is the carrier's own broken
                    // invariant and not an input to report.
                    if let Err(refusal) = self.link.published(purpose, outcome, act, said) {
                        panic!("brain_bus: the link refused a purpose it asked with: {refusal}");
                    }
                }
            }
        }
    }

    /// Starts each action's call on a thread of its own.
    fn start(&mut self, actions: Vec<Action>) {
        for action in actions {
            let attachment = Arc::clone(&self.attachment);
            let stop = Arc::clone(&self.stop);
            let answer = self.answer.clone();
            let call = match action {
                Action::Subscribe(hold) => {
                    let budget = self.budgets.subscribe;
                    thread::Builder::new()
                        .name("brain_bus subscribe".to_owned())
                        .spawn(move || {
                            let result = attachment
                                .subscribe(&hold, budget, &mut || stop.load(Ordering::Acquire));
                            // A carrier that was dropped wants no answer.
                            let _ = answer.send(Answer::Subscribed {
                                channel: hold.channel,
                                answer: result,
                            });
                        })
                }
                Action::Publish { publish, purpose } => {
                    let budget = self.budgets.publish;
                    thread::Builder::new()
                        .name("brain_bus publish".to_owned())
                        .spawn(move || {
                            let outcome = attachment
                                .publish(&publish, budget, &mut || stop.load(Ordering::Acquire));
                            // A carrier that was dropped wants no answer.
                            let _ = answer.send(Answer::Published { purpose, outcome });
                        })
                }
            };
            self.calls.push(call.expect("a call thread starts"));
        }
    }

    /// Joins every call thread that has finished, passing on a panic of one.
    fn reap(&mut self) {
        let (finished, running): (Vec<_>, Vec<_>) = std::mem::take(&mut self.calls)
            .into_iter()
            .partition(JoinHandle::is_finished);
        self.calls = running;
        for call in finished {
            if let Err(panic) = call.join() {
                std::panic::resume_unwind(panic);
            }
        }
    }
}

impl Drop for Carrier {
    /// Raises the flag every call thread's `interrupted` reads and joins them;
    /// each returns within one 100 ms slice of the attachment's wait. Their
    /// answers are discarded and nothing is said of them; a publish among
    /// them may have landed. The attachment is not closed.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for call in self.calls.drain(..) {
            // A call thread's panic is not raised again from a drop.
            let _ = call.join();
        }
    }
}
