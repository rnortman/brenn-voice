//! The brain link carried over an attachment to brenn's bus, and the two
//! halves of that carrying for a caller that holds the link itself.
//!
//! A [`Carrier`] holds a [`Link`] and a shared [`Attachment`]. It reads the
//! attachment's events into the link, tells the link the time, and makes
//! every call the link asks for. Each call runs on a thread of its own, which
//! makes the one call on the attachment with its budget and sends the answer
//! back; the next [`Carrier::pump`] hands it to the link. A call the server
//! is slow to answer therefore parks nothing: events are read and other calls
//! go out meanwhile.
//!
//! A caller whose link is held elsewhere, inside a pipeline on a thread of
//! its own, takes the halves instead. [`Calls`] makes each call it is handed
//! on a thread of its own and hands the [`Answer`] to its caller's closure on
//! that thread. [`Reader`] is one thread that reads the attachment's events
//! and hands each, and then the end, to its caller's closure. Where the
//! answers and the events go, and when the link is told of them, is the
//! caller's.
//!
//! Calls are not ordered among themselves. Two publishes from two
//! [`Carrier::send`]s, or a send and a publish the link asked for, or two
//! [`Calls::start`]s, each go out on their own thread, and the server may
//! read them in either order, on one channel or on two: a wake sent just
//! before an utterance may reach the server after it.
//!
//! The carrier is owned by one thread, which pumps it; which thread that is,
//! is its caller's. An answer is said by the first pump after it arrives, so a
//! caller that wants outcomes promptly pumps with a short wait.
//!
//! Clocks: the carrier reads the host's monotonic clock, from one origin taken
//! by [`Carrier::new`], and that reading is the link's `now`. [`Budgets`], a
//! pump's `wait` and every wait inside [`Calls`] and [`Reader`] are durations
//! on the same clock. [`Calls`] and [`Reader`] read no clock for their
//! caller: an [`Answer`] and an [`Event`] are on no frame clock and carry no
//! reading, and a caller that hands either to a pipeline stamps it where it
//! hands it. Nothing here is handed a frame, a frame index or a stream key; a
//! caller that sets a [`Said`] beside frames stamps it where it takes it in.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use brain_link::{Action, Link, Outbound, Purpose, Said, UnknownRoute};
use bus::{CallFailure, End, Event, RecvFailure, Subscribed};
use bus_attachment::Attachment;

/// How long each call waits for the server's answer, on the host's monotonic
/// clock. A call thread lives at most its budget, and less when the carrier
/// or the [`Calls`] that started it is dropped.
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

/// A call's answer, handed over on the call's thread. Each is what the link
/// is to be told for the [`Action`] that started the call:
/// [`Link::subscribed`] with the channel, or [`Link::published`] with the
/// purpose. On no clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Subscribed {
        channel: String,
        answer: Result<Subscribed, CallFailure>,
    },
    Published {
        purpose: Purpose,
        outcome: Result<(), CallFailure>,
    },
}

/// The closure [`Calls`] hands each answer to, shared by every call thread.
type Answered = Arc<dyn Fn(Answer) + Send + Sync>;

/// Calls on an attachment, each on a thread of its own, each answer handed
/// to one closure on its call's thread.
///
/// Owned by one thread, which starts the calls; the closure runs on the call
/// threads, any number at once. Dropped, it raises the flag every call's wait
/// reads and joins them, each within one 100 ms slice of the attachment's
/// wait; their answers are not handed over, and a publish among them may have
/// landed. The attachment is not closed.
pub struct Calls {
    attachment: Arc<Attachment>,
    budgets: Budgets,
    answered: Answered,
    /// Raised on drop; every call thread's `interrupted` reads it.
    stop: Arc<AtomicBool>,
    calls: Vec<JoinHandle<()>>,
}

impl Calls {
    /// Calls on `attachment`, each waiting at most its budget in `budgets`
    /// for the server's answer, each answer handed to `answered`.
    pub fn new(
        attachment: Arc<Attachment>,
        budgets: Budgets,
        answered: impl Fn(Answer) + Send + Sync + 'static,
    ) -> Calls {
        Calls {
            attachment,
            budgets,
            answered: Arc::new(answered),
            stop: Arc::new(AtomicBool::new(false)),
            calls: Vec::new(),
        }
    }

    /// Starts `action`'s call on a thread of its own and returns without
    /// waiting for it. Every call thread that has finished is joined first,
    /// and a panic of one is raised again here.
    ///
    /// The call is not ordered after any earlier one: the server may read a
    /// call started later first.
    pub fn start(&mut self, action: Action) {
        self.reap();
        let attachment = Arc::clone(&self.attachment);
        let stop = Arc::clone(&self.stop);
        let answered = Arc::clone(&self.answered);
        let call = match action {
            Action::Subscribe(hold) => {
                let budget = self.budgets.subscribe;
                thread::Builder::new()
                    .name("brain_bus subscribe".to_owned())
                    .spawn(move || {
                        let answer = attachment
                            .subscribe(&hold, budget, &mut || stop.load(Ordering::Acquire));
                        if !stop.load(Ordering::Acquire) {
                            answered(Answer::Subscribed {
                                channel: hold.channel,
                                answer,
                            });
                        }
                    })
            }
            Action::Publish { publish, purpose } => {
                let budget = self.budgets.publish;
                thread::Builder::new()
                    .name("brain_bus publish".to_owned())
                    .spawn(move || {
                        let outcome = attachment
                            .publish(&publish, budget, &mut || stop.load(Ordering::Acquire));
                        if !stop.load(Ordering::Acquire) {
                            answered(Answer::Published { purpose, outcome });
                        }
                    })
            }
        };
        self.calls.push(call.expect("a call thread starts"));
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

impl Drop for Calls {
    /// Raises the flag every call thread's `interrupted` reads and joins them;
    /// each returns within one 100 ms slice of the attachment's wait. Their
    /// answers are not handed over; a publish among them may have landed.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        for call in self.calls.drain(..) {
            // A call thread's panic is not raised again from a drop.
            let _ = call.join();
        }
    }
}

/// What [`Reader`] hands its closure: an event, or the attachment's end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Received {
    Event(Event),
    /// The attachment is over for good; nothing is handed after it.
    Ended(End),
}

/// One thread that reads an attachment's events and hands each, and then
/// the end, to its caller's closure, in the order read.
///
/// It is the attachment's one reader, as a [`Carrier`] is: built over an
/// attachment from which no event has been read, its first handed event is
/// the first attachment's [`Event::Attached`]. A reader beside a carrier on
/// one attachment splits the events between them; that is not detected.
///
/// The end is handed once, when the attachment is over for good (closed, or
/// ended by the client), and the thread returns after it. Dropped first, it
/// raises the flag its read's wait asks at least every 100 ms and joins the
/// thread; no end is handed then, since the attachment has not ended. The
/// attachment is not closed.
pub struct Reader {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Reader {
    /// The reader started on `attachment`, handing what it reads to
    /// `handed` on its own thread.
    pub fn start(
        attachment: Arc<Attachment>,
        mut handed: impl FnMut(Received) + Send + 'static,
    ) -> Reader {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("brain_bus reader".to_owned())
            .spawn(move || {
                let interrupted = &mut || stopped.load(Ordering::Acquire);
                loop {
                    match attachment.recv(None, interrupted) {
                        Ok(Some(event)) => handed(Received::Event(event)),
                        // No wait is set, so none passes; read again.
                        Ok(None) => {}
                        Err(RecvFailure::Interrupted) => return,
                        Err(RecvFailure::Ended(end)) => {
                            handed(Received::Ended(end));
                            return;
                        }
                    }
                }
            })
            .expect("the reader's thread starts");
        Reader {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Reader {
    /// Raises the flag the read's wait asks and joins the thread, within one
    /// 100 ms slice of the wait. A panic of the thread or of the closure is
    /// not raised again from a drop.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A link carried over an attachment. See the crate documentation.
pub struct Carrier {
    link: Link,
    attachment: Arc<Attachment>,
    origin: Instant,
    answers: Receiver<Answer>,
    calls: Calls,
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
        let calls = Calls::new(Arc::clone(&attachment), budgets, move |a| {
            // A carrier that was dropped wants no answer.
            let _ = answer.send(a);
        });
        Carrier {
            link,
            attachment,
            origin: Instant::now(),
            answers,
            calls,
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
        self.calls.reap();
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

    /// Stops every call in flight and discards its answer, as dropping a
    /// [`Calls`] does. The attachment is not closed: its other holders may
    /// still use it.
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
                    unreachable!("the carrier's calls hold a sender")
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
            self.calls.start(action);
        }
    }
}
