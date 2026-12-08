//! The workers that answer a live turn pipeline's requests, each on a thread
//! of its own, so the pipeline's thread waits for none of them.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use announcements::Owner;
use brain_bus::{Answer, Budgets, Calls, Reader, Received};
use brain_link::Action;
use brenn_stage::Address;
use bus_attachment::Attachment;
use playback_lines::Unsynthesised;
use reply_playback::{Clip, Gain, Shape};
use synthesis::{Synthesiser, Text};
use transcript::{Audio, Phrase, PhraseBuf, Transcriber};
use turn_ledger::{Notice, Voice, What};
use turn_lines::Input;

use crate::notices::{LoadedNotices, LoadedUntranscribed, NoticeClip};

/// What the workers are built over: the two services' clients, the bus
/// attachment and its calls' budgets, and the notices loaded by
/// [`crate::Notices::load`] for the playback stream every reply is made
/// into clips for, each at the gain asked with it.
///
/// **Clocks.** The budgets are durations on the host's monotonic clock;
/// the stream's rate is as [`LoadedNotices`] states it.
pub struct Services {
    pub transcriber: Box<dyn Transcriber + Send>,
    pub synthesiser: Box<dyn Synthesiser + Send>,
    pub attachment: Arc<Attachment>,
    pub budgets: Budgets,
    pub notices: LoadedNotices,
}

/// What [`serve`] gives its caller.
pub struct Served {
    /// The pipeline's side of the workers, for [`crate::Live`].
    pub asks: Asks,
    /// Every answer and bus event, owned, for [`crate::Live`] to hand.
    pub inbox: Receiver<Input>,
    /// Clips ready to play, made by the service or loaded from a file,
    /// syntheses that failed and the markers of cuts, in the order asked,
    /// for the reply player.
    pub spoken: Receiver<Spoken>,
    /// The owners whose speech is cut, in the order cut, for the reply
    /// player.
    pub cuts: Receiver<Owner>,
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
    transcribe: Sender<Transcribing>,
    say: Sender<Asked>,
    cut: Sender<Owner>,
    calls: Calls,
}

impl Asks {
    /// Transcribe `samples`, at `rate_hz`, of the utterance at `utterance`,
    /// handing the transcriber `phrase`, words the samples hold, or none;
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
        phrase: Option<Phrase<'_>>,
    ) -> Result<(), String> {
        self.transcribe
            .send(Transcribing::Request(Transcription {
                utterance,
                samples,
                rate_hz,
                phrase: phrase.map(PhraseBuf::from),
            }))
            .map_err(|_| "the transcriber's thread has ended".to_owned())
    }

    /// The transcript of the utterance at `utterance`, asked before, is no
    /// longer wanted: a marker goes down the transcriber's queue, behind its
    /// request. A request still waiting there when the transcriber reaches
    /// it is not sent to the service and puts nothing into the inbox; one
    /// already begun or answered is answered as any other. `Err` where the
    /// transcriber's thread has ended. Does not wait.
    ///
    /// **Clocks.** `utterance` is compared for equality with the addresses
    /// of the requests asked, and is on no clock of its own here.
    pub fn forgo(&self, utterance: Address) -> Result<(), String> {
        self.transcribe
            .send(Transcribing::Forgo(utterance))
            .map_err(|_| "the transcriber's thread has ended".to_owned())
    }

    /// Say `what`, the thing `owner` asked `said`th, at `gain`: its clip,
    /// made at `gain`, or its failure goes down the spoken channel, or its
    /// `Lost` into the inbox, after every one asked before it. `Err` where
    /// the synthesiser's thread has ended. Does not wait.
    pub fn say(
        &self,
        owner: Owner,
        said: u32,
        what: What,
        interruptible: bool,
        gain: Gain,
    ) -> Result<(), String> {
        self.say
            .send(Asked::Say(Say {
                owner,
                said,
                what,
                interruptible,
                gain,
            }))
            .map_err(|_| "the synthesiser's thread has ended".to_owned())
    }

    /// Cut everything `owner` asked to be said: `owner` goes down the cuts
    /// channel to the reply player at once, then a marker down the
    /// synthesiser's queue, behind every `Say` asked before it, which the
    /// synthesiser's thread passes on as [`Spoken::CutPassed`]. A `Say` of
    /// `owner` still waiting in that queue is told `Lost` into the inbox and
    /// not synthesised; one already being synthesised is finished. `Err` where
    /// the synthesiser's thread has ended; a cut whose reply player is gone
    /// is dropped. Does not wait.
    pub fn cut(&self, owner: Owner) -> Result<(), String> {
        let _ = self.cut.send(owner.clone());
        self.say
            .send(Asked::CutPassed(owner))
            .map_err(|_| "the synthesiser's thread has ended".to_owned())
    }

    /// Start `action`'s call; its answer reaches the inbox. Does not wait.
    pub fn call(&mut self, action: Action) {
        self.calls.start(action);
    }
}

/// What the transcriber's thread is handed, in the order asked.
enum Transcribing {
    Request(Transcription),
    /// The request of this address sent before it is no longer wanted.
    Forgo(Address),
}

/// One utterance to transcribe.
struct Transcription {
    utterance: Address,
    samples: Vec<i16>,
    rate_hz: u32,
    phrase: Option<PhraseBuf>,
}

/// What the synthesiser's thread is handed, in the order asked.
enum Asked {
    Say(Say),
    /// Every `Say` of the owner's sent before its cut is ahead of this.
    CutPassed(Owner),
}

/// One thing an owner, a turn or an announcement, asked to be said.
struct Say {
    owner: Owner,
    said: u32,
    what: What,
    interruptible: bool,
    gain: Gain,
}

/// What became of one thing an owner asked to be said that reached the
/// synthesiser: a clip the service made or one loaded from a file, or why
/// there is none; or the marker of a cut, behind every one the cut owner
/// asked. In the order asked.
///
/// **Clocks.** A clip's frames are on no clock until a device plays them.
/// `took` is the difference of two readings of the clock the synthesiser's
/// thread was given, taken around the request.
#[derive(Debug)]
pub enum Spoken {
    Ready {
        owner: Owner,
        /// Which thing `owner` asked, counted from 1.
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
    /// A file's frames, loaded at start; the service was asked nothing.
    Clip {
        owner: Owner,
        /// Which thing `owner` asked, counted from 1.
        said: u32,
        /// The file's path as stated, and its channel count.
        path: String,
        file_channels: u16,
        interruptible: bool,
        /// The frames for the stream, at the gain asked with it.
        clip: Clip,
    },
    Failed {
        owner: Owner,
        text: String,
        why: Unsynthesised,
        took: Duration,
    },
    /// Nothing more of `owner`'s comes down this channel: every clip or
    /// failure of a thing it asked before it was cut is ahead of this.
    CutPassed { owner: Owner },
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
///   asked, less those forgone before they began. A request with its forgo
///   marker already queued behind it is not sent to the service, nothing is
///   sent into the inbox for it, and the marker is spent; a marker that
///   reaches the front names a request already begun or answered, and is
///   dropped.
/// - The synthesiser's thread takes each `Say` in the order sent. A notice
///   is its configured text or clip; with neither, or a text that trims to
///   nothing, it sends `Input::Voice` with [`Voice::Lost`] into the inbox
///   and asks the service nothing. A clip is made at the gain asked with the
///   `Say` and sent down the spoken channel as [`Spoken::Clip`], the service
///   asked nothing. Otherwise it asks the service and sends a clip at the
///   gain asked with the `Say`, or the failure, down the spoken channel. A
///   `Say` with its owner's cut marker already queued behind it is told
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

/// The transcriber's thread: each request and marker in the order sent,
/// until the sender is dropped. Before each request everything sent so far
/// is read; a request with its marker among it was forgone while it waited,
/// and is dropped with its marker, asking the service nothing. Every other
/// request's answer goes into the inbox. A marker that reaches the front is
/// dropped.
fn transcribing(
    mut transcriber: Box<dyn Transcriber + Send>,
    requests: Receiver<Transcribing>,
    answers: Sender<Input>,
) {
    let mut queued = VecDeque::new();
    loop {
        if queued.is_empty() {
            let Ok(next) = requests.recv() else {
                return;
            };
            queued.push_back(next);
        }
        queued.extend(requests.try_iter());
        let Transcribing::Request(Transcription {
            utterance,
            samples,
            rate_hz,
            phrase,
        }) = queued.pop_front().expect("one is queued")
        else {
            continue;
        };
        if let Some(at) = queued
            .iter()
            .position(|t| matches!(t, Transcribing::Forgo(forgone) if *forgone == utterance))
        {
            queued.remove(at);
            continue;
        }
        let audio = Audio::new(&samples, rate_hz)
            .expect("an utterance's span is not empty and its rate is not zero");
        let heard = transcriber.transcribe(audio, phrase.as_ref().map(PhraseBuf::as_phrase));
        let _ = answers.send(Input::Transcript { utterance, heard });
    }
}

/// The synthesiser's thread and what it holds.
struct Synthesising<C> {
    synthesiser: Box<dyn Synthesiser + Send>,
    notices: LoadedNotices,
    clock: C,
    spoken: Sender<Spoken>,
    inbox: Sender<Input>,
}

impl<C: FnMut() -> Duration> Synthesising<C> {
    /// Each `Say` and marker in the order sent, until the sender is
    /// dropped. Before each `Say` everything sent so far is read; a `Say`
    /// with its owner's marker among it was cut while it waited, and is told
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
                        .any(|a| matches!(a, Asked::CutPassed(owner) if *owner == say.owner)) =>
                {
                    let _ = self.inbox.send(Input::Voice {
                        owner: say.owner,
                        voice: Voice::Lost,
                    });
                }
                Asked::Say(say) => self.say(say),
                Asked::CutPassed(owner) => {
                    let _ = self.spoken.send(Spoken::CutPassed { owner });
                }
            }
        }
    }

    /// One `Say`: `Lost` into the inbox where there is nothing to say, else
    /// the clip or the failure down the spoken channel.
    fn say(&mut self, say: Say) {
        let Say {
            owner,
            said,
            what,
            interruptible,
            gain,
        } = say;
        let text = match what {
            What::Text(text) => Some(text),
            What::Notice(Notice::Untranscribed) => match &self.notices.untranscribed {
                None => None,
                Some(LoadedUntranscribed::Text(text)) => Some(text.clone()),
                Some(LoadedUntranscribed::Clip(clip)) => {
                    let spoken = self.clip(owner, said, clip, interruptible, gain);
                    let _ = self.spoken.send(spoken);
                    return;
                }
            },
            What::Notice(Notice::Unsent) => self.notices.unsent.clone(),
            What::Notice(Notice::Unanswered) => self.notices.unanswered.clone(),
            What::Notice(Notice::Unfinished) => self.notices.unfinished.clone(),
        };
        let Some(text) = text.filter(|t| Text::new(t).is_some()) else {
            let _ = self.inbox.send(Input::Voice {
                owner,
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
                owner,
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
                match Clip::for_stream(
                    Arc::from(speech.into_samples()),
                    made,
                    self.notices.stream,
                    gain,
                ) {
                    Ok(clip) => Spoken::Ready {
                        owner,
                        said,
                        text,
                        interruptible,
                        clip,
                        made,
                        frames,
                        took,
                    },
                    Err(e) => Spoken::Failed {
                        owner,
                        text,
                        why: Unsynthesised::Shape(e),
                        took,
                    },
                }
            }
        };
        let _ = self.spoken.send(spoken);
    }

    /// A loaded clip made at `gain` for the stream, as [`Spoken::Clip`].
    fn clip(
        &self,
        owner: Owner,
        said: u32,
        loaded: &NoticeClip,
        interruptible: bool,
        gain: Gain,
    ) -> Spoken {
        let stream = self.notices.stream;
        let clip = Clip::for_stream(Arc::clone(&loaded.samples), stream, stream, gain).expect(
            "a loaded clip's frames are whole, not empty and for the stream it is held with",
        );
        Spoken::Clip {
            owner,
            said,
            path: loaded.path.clone(),
            file_channels: loaded.file_channels,
            interruptible,
            clip,
        }
    }
}
