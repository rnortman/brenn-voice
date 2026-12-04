//! The workers that answer a live turn pipeline's requests, each on a thread
//! of its own, so the pipeline's thread waits for none of them.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use brain_bus::{Answer, Budgets, Calls, Reader, Received};
use brain_codec::TurnRef;
use brain_link::Action;
use brenn_stage::Address;
use bus_attachment::Attachment;
use playback_lines::Unsynthesised;
use reply_playback::{Clip, Gain, Shape};
use synthesis::{Synthesiser, Text};
use transcript::{Audio, Transcriber};
use turn_ledger::{Notice, Voice, What};
use turn_lines::Input;

use crate::Notices;

/// What the workers are built over: the two services' clients, the bus
/// attachment and its calls' budgets, the notices' texts, and the playback
/// stream every reply is made into clips for, each at the gain asked with it.
///
/// **Clocks.** The budgets are durations on the host's monotonic clock;
/// `stream`'s rate is the playback device's nominal rate, on no clock this
/// side numbers.
pub struct Services {
    pub transcriber: Box<dyn Transcriber + Send>,
    pub synthesiser: Box<dyn Synthesiser + Send>,
    pub attachment: Arc<Attachment>,
    pub budgets: Budgets,
    pub notices: Notices,
    pub stream: Shape,
}

/// What [`serve`] gives its caller.
pub struct Served {
    /// The pipeline's side of the workers, for [`crate::Live`].
    pub asks: Asks,
    /// Every answer and bus event, owned, for [`crate::Live`] to hand.
    pub inbox: Receiver<Input>,
    /// Clips ready to play, syntheses that failed and the markers of cuts,
    /// in the order asked, for the reply player.
    pub spoken: Receiver<Spoken>,
    /// The turns whose speech is cut, in the order cut, for the reply
    /// player.
    pub cuts: Receiver<TurnRef>,
    /// A sender into the inbox, for the reply player's plays' fates.
    pub voices: Sender<Input>,
    /// The bus's reader, and whether the attachment is over.
    pub workers: Workers,
}

/// Where a live pipeline's requests go: the transcriber's queue, the
/// synthesiser's queue, the reply player's cuts, and the bus's calls. Owned
/// by the pipeline's thread.
///
/// Dropped, the two queues close, and their threads end once the request in
/// flight returns; they are not joined. The calls are stopped and joined as
/// [`Calls`] is dropped; a publish among them may have landed.
pub struct Asks {
    transcribe: Sender<Transcription>,
    say: Sender<Asked>,
    cut: Sender<TurnRef>,
    calls: Calls,
}

impl Asks {
    /// Transcribe `samples`, at `rate_hz`, of the utterance at `utterance`;
    /// its transcript reaches the inbox after every one asked before it.
    /// `Err` where the transcriber's thread has ended. Does not wait.
    ///
    /// **Clocks.** `utterance` is handed back as it is given; `rate_hz` is
    /// the samples' nominal rate.
    pub fn transcribe(
        &self,
        utterance: Address,
        samples: Vec<i16>,
        rate_hz: u32,
    ) -> Result<(), String> {
        self.transcribe
            .send(Transcription {
                utterance,
                samples,
                rate_hz,
            })
            .map_err(|_| "the transcriber's thread has ended".to_owned())
    }

    /// Say `what`, the thing `turn` asked `said`th, at `gain`: its clip,
    /// made at `gain`, or its failure goes down the spoken channel, or its
    /// `Lost` into the inbox, after every one asked before it. `Err` where
    /// the synthesiser's thread has ended. Does not wait.
    pub fn say(
        &self,
        turn: TurnRef,
        said: u32,
        what: What,
        interruptible: bool,
        gain: Gain,
    ) -> Result<(), String> {
        self.say
            .send(Asked::Say(Say {
                turn,
                said,
                what,
                interruptible,
                gain,
            }))
            .map_err(|_| "the synthesiser's thread has ended".to_owned())
    }

    /// Cut everything `turn` asked to be said: `turn` goes down the cuts
    /// channel to the reply player at once, then a marker down the
    /// synthesiser's queue, behind every `Say` asked before it, which the
    /// synthesiser's thread passes on as [`Spoken::CutPassed`]. A `Say` of
    /// `turn` still waiting in that queue is told `Lost` into the inbox and
    /// not synthesised; one already being synthesised is finished. `Err` where
    /// the synthesiser's thread has ended; a cut whose reply player is gone
    /// is dropped. Does not wait.
    pub fn cut(&self, turn: TurnRef) -> Result<(), String> {
        let _ = self.cut.send(turn.clone());
        self.say
            .send(Asked::CutPassed(turn))
            .map_err(|_| "the synthesiser's thread has ended".to_owned())
    }

    /// Start `action`'s call; its answer reaches the inbox. Does not wait.
    pub fn call(&mut self, action: Action) {
        self.calls.start(action);
    }
}

/// One utterance to transcribe.
struct Transcription {
    utterance: Address,
    samples: Vec<i16>,
    rate_hz: u32,
}

/// What the synthesiser's thread is handed, in the order asked.
enum Asked {
    Say(Say),
    /// Every `Say` of the turn's sent before its cut is ahead of this.
    CutPassed(TurnRef),
}

/// One thing a turn asked to be said.
struct Say {
    turn: TurnRef,
    said: u32,
    what: What,
    interruptible: bool,
    gain: Gain,
}

/// What became of one thing a turn asked to be said that reached the
/// synthesiser: a clip, or why there is none; or the marker of a cut, behind
/// every one the cut turn asked. In the order asked.
///
/// **Clocks.** A clip's frames are on no clock until a device plays them.
/// `took` is the difference of two readings of the clock the synthesiser's
/// thread was given, taken around the request.
#[derive(Debug)]
pub enum Spoken {
    Ready {
        turn: TurnRef,
        /// Which thing `turn` asked, counted from 1.
        said: u32,
        text: String,
        interruptible: bool,
        /// The frames for the stream, at the gain asked with it.
        clip: Clip,
        /// What the service gave: its shape and its number of frames.
        made: Shape,
        frames: u64,
        took: Duration,
    },
    Failed {
        turn: TurnRef,
        text: String,
        why: Unsynthesised,
        took: Duration,
    },
    /// Nothing more of `turn`'s comes down this channel: every clip or
    /// failure of a thing it asked before it was cut is ahead of this.
    CutPassed { turn: TurnRef },
}

/// The bus's reader, kept running until stopped, and whether the attachment
/// is over for good.
pub struct Workers {
    reader: Reader,
    ended: Arc<AtomicBool>,
}

impl Workers {
    /// Whether the bus's reader has handed the attachment's end into the
    /// inbox.
    pub fn bus_ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }

    /// Stops the reader and joins it, within one 100 ms slice of its wait.
    /// The attachment is not closed.
    pub fn stop(self) {
        drop(self.reader);
    }
}

/// Starts the workers over `services`: one thread that transcribes, one that
/// synthesises, the bus's reader, and the bus's calls, which [`Asks`] starts
/// one thread each.
///
/// - The transcriber's thread takes each request in the order sent and sends
///   its `Input::Transcript` into the inbox, so answers come in the order
///   asked.
/// - The synthesiser's thread takes each `Say` in the order sent. A notice
///   is its configured text; with none, or a text that trims to nothing, it
///   sends `Input::Voice` with [`Voice::Lost`] into the inbox and asks the
///   service nothing. Otherwise it asks the service and sends a clip at the
///   gain asked with the `Say`, or the failure, down the spoken channel. A
///   `Say` with its turn's cut marker already queued behind it is told
///   [`Voice::Lost`] into the inbox and the service is asked nothing. A
///   cut's marker goes down the spoken channel as [`Spoken::CutPassed`].
/// - The reader sends `Input::BusEvent` for each event and then
///   `Input::BusEnded`, raising [`Workers::bus_ended`] after it.
/// - Each call sends `Input::Subscribed` or `Input::Published`.
///
/// Nothing a worker sends waits: every channel is unbounded. A send into a
/// channel whose receiver is gone is dropped.
///
/// **Clocks.** A request, a transcript, an event and a clip are on no frame
/// clock; stamping what reaches the inbox is its reader's. `clock` is read
/// on the synthesiser's thread either side of each request, and assumed
/// monotonic; the difference is the request's `took`.
pub fn serve(services: Services, clock: impl FnMut() -> Duration + Send + 'static) -> Served {
    let Services {
        transcriber,
        synthesiser,
        attachment,
        budgets,
        notices,
        stream,
    } = services;
    let (inbox_tx, inbox) = mpsc::channel();
    let (spoken_tx, spoken) = mpsc::channel();
    let (cut, cuts) = mpsc::channel();

    let (transcribe, requests) = mpsc::channel();
    let answers = inbox_tx.clone();
    thread::Builder::new()
        .name("transcriber".to_owned())
        .spawn(move || transcribing(transcriber, requests, answers))
        .expect("the transcriber's thread starts");

    let (say, says) = mpsc::channel();
    let voices = inbox_tx.clone();
    let synth = Synthesising {
        synthesiser,
        notices,
        stream,
        clock,
        spoken: spoken_tx,
        inbox: inbox_tx.clone(),
    };
    thread::Builder::new()
        .name("synthesiser".to_owned())
        .spawn(move || synth.run(says))
        .expect("the synthesiser's thread starts");

    let answered = inbox_tx.clone();
    let calls = Calls::new(Arc::clone(&attachment), budgets, move |answer| {
        let input = match answer {
            Answer::Subscribed { channel, answer } => Input::Subscribed { channel, answer },
            Answer::Published { purpose, outcome } => Input::Published { purpose, outcome },
        };
        let _ = answered.send(input);
    });

    let ended = Arc::new(AtomicBool::new(false));
    let raised = Arc::clone(&ended);
    let read = inbox_tx;
    let reader = Reader::start(attachment, move |received| match received {
        Received::Event(event) => {
            let _ = read.send(Input::BusEvent(event));
        }
        Received::Ended(end) => {
            let _ = read.send(Input::BusEnded(end));
            raised.store(true, Ordering::Release);
        }
    });

    Served {
        asks: Asks {
            transcribe,
            say,
            cut,
            calls,
        },
        inbox,
        spoken,
        cuts,
        voices,
        workers: Workers { reader, ended },
    }
}

/// The transcriber's thread: each request in the order sent, its answer
/// into the inbox, until the requests' sender is dropped.
fn transcribing(
    mut transcriber: Box<dyn Transcriber + Send>,
    requests: Receiver<Transcription>,
    answers: Sender<Input>,
) {
    for Transcription {
        utterance,
        samples,
        rate_hz,
    } in requests
    {
        let audio = Audio::new(&samples, rate_hz)
            .expect("an utterance's span is not empty and its rate is not zero");
        let heard = transcriber.transcribe(audio);
        let _ = answers.send(Input::Transcript { utterance, heard });
    }
}

/// The synthesiser's thread and what it holds.
struct Synthesising<C> {
    synthesiser: Box<dyn Synthesiser + Send>,
    notices: Notices,
    stream: Shape,
    clock: C,
    spoken: Sender<Spoken>,
    inbox: Sender<Input>,
}

impl<C: FnMut() -> Duration> Synthesising<C> {
    /// Each `Say` and marker in the order sent, until the sender is
    /// dropped. Before each `Say` everything sent so far is read; a `Say`
    /// with its turn's marker among it was cut while it waited, and is told
    /// `Lost` into the inbox with nothing asked of the service.
    fn run(mut self, asked: Receiver<Asked>) {
        let mut queued = VecDeque::new();
        loop {
            if queued.is_empty() {
                let Ok(next) = asked.recv() else {
                    return;
                };
                queued.push_back(next);
            }
            queued.extend(asked.try_iter());
            match queued.pop_front().expect("one is queued") {
                Asked::Say(say)
                    if queued
                        .iter()
                        .any(|a| matches!(a, Asked::CutPassed(turn) if *turn == say.turn)) =>
                {
                    let _ = self.inbox.send(Input::Voice {
                        turn: say.turn,
                        voice: Voice::Lost,
                    });
                }
                Asked::Say(say) => self.say(say),
                Asked::CutPassed(turn) => {
                    let _ = self.spoken.send(Spoken::CutPassed { turn });
                }
            }
        }
    }

    /// One `Say`: `Lost` into the inbox where there is nothing to say, else
    /// the clip or the failure down the spoken channel.
    fn say(&mut self, say: Say) {
        let Say {
            turn,
            said,
            what,
            interruptible,
            gain,
        } = say;
        let text = match what {
            What::Text(text) => Some(text),
            What::Notice(Notice::Unsent) => self.notices.unsent.clone(),
            What::Notice(Notice::Unanswered) => self.notices.unanswered.clone(),
            What::Notice(Notice::Unfinished) => self.notices.unfinished.clone(),
        };
        let Some(text) = text.filter(|t| Text::new(t).is_some()) else {
            let _ = self.inbox.send(Input::Voice {
                turn,
                voice: Voice::Lost,
            });
            return;
        };
        let before = (self.clock)();
        let made = self
            .synthesiser
            .synthesise(Text::new(&text).expect("checked above"));
        let took = (self.clock)().saturating_sub(before);
        let spoken = match made {
            Err(failure) => Spoken::Failed {
                turn,
                text,
                why: Unsynthesised::Source(failure),
                took,
            },
            Ok(speech) => {
                let made = Shape {
                    rate_hz: speech.rate_hz(),
                    channels: speech.channels(),
                };
                let frames = speech.frames();
                match Clip::for_stream(Arc::from(speech.into_samples()), made, self.stream, gain) {
                    Ok(clip) => Spoken::Ready {
                        turn,
                        said,
                        text,
                        interruptible,
                        clip,
                        made,
                        frames,
                        took,
                    },
                    Err(e) => Spoken::Failed {
                        turn,
                        text,
                        why: Unsynthesised::Shape(e),
                        took,
                    },
                }
            }
        };
        let _ = self.spoken.send(spoken);
    }
}
