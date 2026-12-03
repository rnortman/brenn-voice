//! The reply player: the clips the synthesiser's thread made, played through
//! a playback stream's queue, with each play's lines and each fate told to
//! the pipeline.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};

use audio_input::ClockPair;
use audio_output::FramesOut;
use brain_codec::TurnRef;
use event_lines::Lines;
use playback_lines::{At, Device, NotSynthesised, Source, Synthesised};
use reply_playback::{Clip, Ending, Event, PORTED_WAITING, Rejected, ReplyPlayback};
use turn_ledger::Voice;
use turn_lines::Input;

use crate::SpeechArgs;
use crate::serve::Spoken;

/// The playback stream died; `playback_failed` has been written, and every
/// play held told [`Voice::Lost`].
#[derive(Debug, PartialEq, Eq)]
pub struct Died;

/// Whose a play is: the turn that asked for it, and what its lines name it.
/// Shared, so that a clip offered again to a full queue copies neither.
type Owner = Arc<Whose>;

#[derive(Debug, PartialEq, Eq)]
struct Whose {
    turn: TurnRef,
    source: Source,
}

/// A clip received and not yet accepted by the queue.
struct Kept {
    owner: Owner,
    clip: Clip,
    interruptible: bool,
}

/// The replies of a live turn pipeline through one playback stream.
///
/// It takes what comes down the spoken channel ([`crate::Served::spoken`]),
/// keeps each clip in the order received until the queue accepts it, turns
/// the queue against `out` once a step, writes every line of a play through
/// `playback_lines`, and sends each fate the ledger has a word for into the
/// inbox ([`crate::Served::voices`]) as `Input::Voice`:
///
/// | The queue says | The turn is told |
/// |---|---|
/// | `Started` | [`Voice::Started`] |
/// | `Ended` with `Played` | [`Voice::Played`] |
/// | `Ended` with `Cut` | [`Voice::Cut`] |
/// | `Ended` with `Stopped`, `Evicted`, `Died` naming its play | [`Voice::Lost`] |
/// | `Underrun` | nothing |
///
/// A synthesis that failed is `speech_not_synthesised` and `Lost`; a clip the
/// queue refuses as dead or of another shape is `playback_rejected` and
/// `Lost`. A clip the queue refuses as full is kept for the next step, so a
/// turn's long answer is played whole however many parts it has. Nothing
/// here cuts a play.
///
/// One value, driven from one thread; no call waits. A send into an inbox
/// whose receiver is gone is dropped.
///
/// **Clocks.** `at_frame` is a frame index of the capture's clock, in its
/// epoch; the plays are on the playback device's clock, which nothing here
/// numbers, and the two are related only by the pairs of readings the lines
/// carry. `clocks` is called once for each line and assumed to read this
/// host's monotonic and wall clocks; no reading is compared with a frame
/// index or with the pipeline's own clock. A fate is sent when the queue
/// says its event and stamped by whoever hands it to the pipeline. A
/// synthesis's `took` is written as it was measured on the synthesiser's
/// thread.
pub struct Replies<O, C> {
    out: O,
    device: Device,
    queue: ReplyPlayback<Owner>,
    spoken: Receiver<Spoken>,
    voices: Sender<Input>,
    kept: VecDeque<Kept>,
    clocks: C,
    url: String,
    model: String,
    voice: String,
}

impl<O: FramesOut, C: FnMut() -> ClockPair> Replies<O, C> {
    /// The replies through `out`, the stream `device` names, on a queue of
    /// its shape that holds [`PORTED_WAITING`] plays beyond the one running.
    /// `speech` names the synthesiser on the lines; `spoken` and `voices` are
    /// [`crate::serve`]'s.
    pub fn new(
        out: O,
        device: Device,
        speech: &SpeechArgs,
        spoken: Receiver<Spoken>,
        voices: Sender<Input>,
        clocks: C,
    ) -> Self {
        let queue = ReplyPlayback::new(device.shape(), PORTED_WAITING)
            .expect("a stream opened at a rate and with channels");
        Self {
            out,
            device,
            queue,
            spoken,
            voices,
            kept: VecDeque::new(),
            clocks,
            url: speech.url.clone(),
            model: speech.model.clone(),
            voice: speech.voice.clone(),
        }
    }

    /// One step, with the capture at `at_frame`: everything on the spoken
    /// channel taken, the kept clips handed to the queue oldest first while
    /// it takes them, then one turn of the queue. `Err` when the stream died
    /// in it; every play held and every clip kept has been told `Lost`.
    pub fn step<W: Write>(&mut self, at_frame: u64, lines: &mut Lines<W>) -> Result<(), Died> {
        self.take_spoken(lines);
        self.offer(at_frame, lines);
        let died = self.told(at_frame, lines, |queue, out, said| {
            queue.turn(out, &mut { said })
        });
        if died {
            self.lose_kept();
            return Err(Died);
        }
        Ok(())
    }

    /// End everything held, with the capture at `at_frame`: what is on the
    /// spoken channel taken and written, the queue stopped (the running play
    /// `playback_ended` with `stopped`, or `playback_evicted`, every waiting
    /// play `playback_evicted`), each fate told, and every clip kept told
    /// `Lost`. `Err` when the stream would not stop.
    pub fn stop<W: Write>(&mut self, at_frame: u64, lines: &mut Lines<W>) -> Result<(), Died> {
        self.take_spoken(lines);
        let died = self.told(at_frame, lines, |queue, out, said| {
            queue.stop(out, &mut { said })
        });
        self.lose_kept();
        if died { Err(Died) } else { Ok(()) }
    }

    /// Everything on the spoken channel: a failure written and told `Lost`, a
    /// clip written and kept.
    fn take_spoken<W: Write>(&mut self, lines: &mut Lines<W>) {
        loop {
            let spoken = match self.spoken.try_recv() {
                Ok(spoken) => spoken,
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return,
            };
            match spoken {
                Spoken::Failed {
                    turn,
                    text,
                    why,
                    took,
                } => {
                    playback_lines::not_synthesised(
                        lines,
                        NotSynthesised {
                            text: &text,
                            url: &self.url,
                            model: &self.model,
                            voice: &self.voice,
                            why: &why,
                            elapsed_us: micros(took),
                        },
                        (self.clocks)(),
                    );
                    self.tell(turn, Voice::Lost);
                }
                Spoken::Ready {
                    turn,
                    text,
                    interruptible,
                    clip,
                    made,
                    frames,
                    took,
                } => {
                    // TODO(reply-gain-saturation-unreported): the clip's count of saturated
                    // samples is on no line.
                    playback_lines::synthesised(
                        lines,
                        Synthesised {
                            text: &text,
                            url: &self.url,
                            model: &self.model,
                            voice: &self.voice,
                            rate_hz: made.rate_hz,
                            channels: made.channels,
                            frames,
                            elapsed_us: micros(took),
                        },
                        (self.clocks)(),
                    );
                    self.kept.push_back(Kept {
                        owner: Arc::new(Whose {
                            turn,
                            source: Source::Speech { text },
                        }),
                        clip,
                        interruptible,
                    });
                }
            }
        }
    }

    /// The kept clips handed to the queue, oldest first, until it is full. A
    /// refusal as dead or of another shape is `playback_rejected` and `Lost`.
    fn offer<W: Write>(&mut self, at_frame: u64, lines: &mut Lines<W>) {
        while let Some(kept) = self.kept.pop_front() {
            let Kept {
                owner,
                clip,
                interruptible,
            } = kept;
            // A clip shares its frames and an owner is shared, so the copies
            // kept for a full queue copy neither.
            let Err(why) = self
                .queue
                .enqueue(owner.clone(), clip.clone(), interruptible)
            else {
                continue;
            };
            if why == Rejected::QueueFull {
                self.kept.push_front(Kept {
                    owner,
                    clip,
                    interruptible,
                });
                return;
            }
            let at = At {
                frame: at_frame,
                clocks: (self.clocks)(),
            };
            playback_lines::rejected(lines, &owner.source, why, at);
            self.tell(owner.turn.clone(), Voice::Lost);
        }
    }

    /// `run` over the queue and the stream, each event written as its line
    /// and its fate told; whether the stream died.
    fn told<W: Write>(
        &mut self,
        at_frame: u64,
        lines: &mut Lines<W>,
        run: impl FnOnce(&mut ReplyPlayback<Owner>, &mut O, &mut dyn FnMut(Event<'_, Owner>)),
    ) -> bool {
        let Self {
            out,
            device,
            queue,
            voices,
            clocks,
            ..
        } = self;
        let mut died = false;
        run(queue, out, &mut |said| {
            let fate = match said {
                Event::Started { owner, .. } => Some((owner.turn.clone(), Voice::Started)),
                Event::Underrun { .. } => None,
                Event::Ended { owner, how, .. } => Some((
                    owner.turn.clone(),
                    match how {
                        Ending::Played => Voice::Played,
                        Ending::Cut => Voice::Cut,
                        Ending::Stopped => Voice::Lost,
                    },
                )),
                Event::Evicted { owner, .. } => Some((owner.turn.clone(), Voice::Lost)),
                Event::Died { during, .. } => {
                    died = true;
                    during.map(|d| (d.owner.turn.clone(), Voice::Lost))
                }
            };
            let at = At {
                frame: at_frame,
                clocks: clocks(),
            };
            playback_lines::event(lines, said, |owner| &owner.source, device, at);
            if let Some((turn, voice)) = fate {
                let _ = voices.send(Input::Voice { turn, voice });
            }
        });
        died
    }

    /// Every clip kept told `Lost`, and dropped.
    fn lose_kept(&mut self) {
        while let Some(kept) = self.kept.pop_front() {
            self.tell(kept.owner.turn.clone(), Voice::Lost);
        }
    }

    fn tell(&self, turn: TurnRef, voice: Voice) {
        let _ = self.voices.send(Input::Voice { turn, voice });
    }
}

/// `took` in whole microseconds, saturating.
fn micros(took: std::time::Duration) -> u64 {
    u64::try_from(took.as_micros()).unwrap_or(u64::MAX)
}
