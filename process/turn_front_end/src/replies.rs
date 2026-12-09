//! The reply player: the clips the synthesiser's thread made, played through
//! a playback stream's queue, with each play's lines and each fate told to
//! the pipeline.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::time::Duration;

use alert_policy::Trouble;
use announcements::Owner;
use audio_input::ClockPair;
use audio_output::FramesOut;
use event_lines::Lines;
use playback_lines::{At, Device, NotSynthesised, Source, Synthesised, Unsynthesised};
use reply_playback::{Clip, CutRefused, Ending, Event, PORTED_WAITING, Rejected, ReplyPlayback};
use turn_ledger::Voice;
use turn_lines::Input;

use crate::SpeechArgs;
use crate::serve::Spoken;

/// The playback stream died; `playback_failed` has been written, and every
/// play held told [`Voice::Lost`].
#[derive(Debug, PartialEq, Eq)]
pub struct Died;

/// One play's record, the queue's owner type: whose it is and what its lines
/// name it. Shared, so that a clip offered again to a full queue copies
/// neither.
type Play = Arc<Whose>;

/// Compares equal by its owner alone, so a cut naming an owner, a turn or an
/// announcement, names every play of it.
#[derive(Debug)]
struct Whose {
    owner: Owner,
    /// Which thing `owner` asked, counted from 1.
    said: u32,
    source: Source,
}

impl PartialEq for Whose {
    fn eq(&self, other: &Self) -> bool {
        self.owner == other.owner
    }
}

impl Eq for Whose {}

/// A clip received and not yet accepted by the queue.
struct Kept {
    play: Play,
    clip: Clip,
    interruptible: bool,
}

/// The replies of a live turn pipeline through one playback stream.
///
/// It takes what comes down the spoken channel ([`crate::Served::spoken`])
/// and the cuts channel ([`crate::Served::cuts`]), keeps each clip in the
/// order received until the queue accepts it, turns the queue against `out`
/// once a step, writes every line of a play through `playback_lines`, and
/// sends each fate there is a word for into the inbox
/// ([`crate::Served::voices`]) as `Input::Voice`, under the play's owner, a
/// turn or an announcement:
///
/// | The queue says | The owner is told |
/// |---|---|
/// | `Started` | [`Voice::Started`], with the thing asked and the play's frames at the device's nominal rate as its length |
/// | `Ended` with `Played` | [`Voice::Played`] |
/// | `Ended` with `Cut` | [`Voice::Cut`] |
/// | `Ended` with `Stopped`, `Evicted`, `Died` naming its play | [`Voice::Lost`] |
/// | `Underrun` | nothing |
///
/// A clip the service made is `speech_synthesised` and its plays' source is
/// its text; a [`Spoken::Clip`], loaded from a file, has no line of its own
/// and its plays' source is the file. A synthesis that failed is
/// `speech_not_synthesised` and `Lost`; a clip the
/// queue refuses as dead or of another shape is `playback_rejected` and
/// `Lost`. A clip the queue refuses as full is kept for the next step, so a
/// turn's long answer is played whole however many parts it has. A turn's
/// plays and an announcement's share the one queue.
///
/// A cut takes everything held of its owner. Every cut waiting is taken at
/// the start of a step, and again on reading a [`Spoken::CutPassed`] before
/// the marker is handled, so an owner's marker is handled only after its
/// cut. For each cut: the owner is held as cut until its marker; every clip
/// of it kept is `playback_dropped` and `Lost`; the queue is cut for it, its
/// events written and told as above, and a refusal as not interruptible or
/// dead is `playback_cut_refused`. A clip of an owner held as cut is
/// `speech_synthesised`, `playback_dropped` and `Lost`. The marker ends the
/// holding.
///
/// A synthesis that failed is also sent as a [`Trouble::Synthesis`], or a
/// [`Trouble::SynthesisShape`] where the service's frames are not for the
/// stream, a stream that died as a [`Trouble::PlaybackDied`] with the
/// device's reason, and an underrun as a [`Trouble::PlaybackUnderrun`] with
/// the play and its count of underruns, each after its line is written.
///
/// One value, driven from one thread; no call waits. A send into an inbox,
/// or of a trouble, whose receiver is gone is dropped.
///
/// **Clocks.** `at_frame` is a frame index of the capture's clock, in its
/// epoch; the plays are on the playback device's clock, which nothing here
/// numbers, and the two are related only by the pairs of readings the lines
/// carry. `clocks` is called once for each line and assumed to read this
/// host's monotonic and wall clocks; no reading is compared with a frame
/// index or with the pipeline's own clock. A fate is sent when the queue
/// says its event and stamped by whoever hands it to the pipeline. A
/// synthesis's `took` is written as it was measured on the synthesiser's
/// thread. A cut and its marker are on no clock; a line of what a cut did
/// carries the `at_frame` of the step that took it.
pub struct Replies<O, C> {
    out: O,
    device: Device,
    queue: ReplyPlayback<Play>,
    spoken: Receiver<Spoken>,
    cuts: Receiver<Owner>,
    voices: Sender<Input>,
    troubles: Sender<Trouble>,
    kept: VecDeque<Kept>,
    /// The owners cut whose marker has not been read.
    cut: Vec<Owner>,
    clocks: C,
    url: String,
    model: String,
    voice: String,
}

impl<O: FramesOut, C: FnMut() -> ClockPair> Replies<O, C> {
    /// The replies through `out`, the stream `device` names, on a queue of
    /// its shape that holds [`PORTED_WAITING`] plays beyond the one running.
    /// `speech` names the synthesiser on the lines; `spoken`, `cuts` and
    /// `voices` are [`crate::serve`]'s; the troubles go to `troubles`.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        out: O,
        device: Device,
        speech: &SpeechArgs,
        spoken: Receiver<Spoken>,
        cuts: Receiver<Owner>,
        voices: Sender<Input>,
        troubles: Sender<Trouble>,
        clocks: C,
    ) -> Self {
        let queue = ReplyPlayback::new(device.shape(), PORTED_WAITING)
            .expect("a stream opened at a rate and with channels");
        Self {
            out,
            device,
            queue,
            spoken,
            cuts,
            voices,
            troubles,
            kept: VecDeque::new(),
            cut: Vec::new(),
            clocks,
            url: speech.url.clone(),
            model: speech.model.clone(),
            voice: speech.voice.clone(),
        }
    }

    /// One step, with the capture at `at_frame`: every cut waiting taken,
    /// everything on the spoken channel taken, the kept clips handed to the
    /// queue oldest first while it takes them, then one turn of the queue.
    /// `Err` when the stream died in it; every play held and every clip kept
    /// has been told `Lost`.
    pub fn step<W: Write>(&mut self, at_frame: u64, lines: &mut Lines<W>) -> Result<(), Died> {
        let mut died = self.take_cuts(at_frame, lines);
        died = died || self.take_spoken(at_frame, lines);
        if !died {
            self.offer(at_frame, lines);
            died = self.told(at_frame, lines, |queue, out, said| {
                queue.turn(out, &mut { said })
            });
        }
        if died {
            self.lose_kept();
            return Err(Died);
        }
        Ok(())
    }

    /// End everything held, with the capture at `at_frame`: every cut
    /// waiting and what is on the spoken channel taken and written, the
    /// queue stopped (the running play `playback_ended` with `stopped`, or
    /// `playback_evicted`, every waiting play `playback_evicted`), each fate
    /// told, and every clip kept told `Lost`. `Err` when the stream would not
    /// stop or died at a cut.
    pub fn stop<W: Write>(&mut self, at_frame: u64, lines: &mut Lines<W>) -> Result<(), Died> {
        let mut died = self.take_cuts(at_frame, lines);
        died = died || self.take_spoken(at_frame, lines);
        if !died {
            died = self.told(at_frame, lines, |queue, out, said| {
                queue.stop(out, &mut { said })
            });
        }
        self.lose_kept();
        if died { Err(Died) } else { Ok(()) }
    }

    /// Every cut waiting on the cuts channel, each taken as the type's
    /// documentation states; whether the stream died at one. Nothing more
    /// is taken after a death.
    fn take_cuts<W: Write>(&mut self, at_frame: u64, lines: &mut Lines<W>) -> bool {
        loop {
            let owner = match self.cuts.try_recv() {
                Ok(owner) => owner,
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return false,
            };
            if self.cut_one(owner, at_frame, lines) {
                return true;
            }
        }
    }

    /// One cut of `owner`: held as cut, its kept clips dropped, the queue cut
    /// for it; whether the stream died.
    fn cut_one<W: Write>(&mut self, owner: Owner, at_frame: u64, lines: &mut Lines<W>) -> bool {
        if !self.cut.contains(&owner) {
            self.cut.push(owner.clone());
        }
        let mut kept = std::mem::take(&mut self.kept);
        kept.retain(|k| {
            if k.play.owner != owner {
                return true;
            }
            self.drop_clip(&k.play, at_frame, lines);
            false
        });
        self.kept = kept;
        let named = Whose {
            owner,
            said: 0,
            source: Source::Speech {
                text: String::new(),
            },
        };
        let mut refused = None;
        let died = self.told(at_frame, lines, |queue, out, said| {
            refused = queue.cut(&Arc::new(named), out, &mut { said }).err();
        });
        match refused {
            None | Some(CutRefused::NothingHeld) => {}
            Some(why @ (CutRefused::NotInterruptible | CutRefused::Dead)) => {
                let at = At {
                    frame: at_frame,
                    clocks: (self.clocks)(),
                };
                playback_lines::cut_refused(lines, why, at);
            }
        }
        died
    }

    /// A clip of `play`'s never offered to the queue, written
    /// `playback_dropped` and told `Lost`.
    fn drop_clip<W: Write>(&mut self, play: &Whose, at_frame: u64, lines: &mut Lines<W>) {
        let at = At {
            frame: at_frame,
            clocks: (self.clocks)(),
        };
        playback_lines::dropped(lines, &play.source, at);
        self.tell(play.owner.clone(), Voice::Lost);
    }

    /// Everything on the spoken channel: a failure written and told `Lost`; a
    /// clip the service made written and kept, a clip loaded from a file
    /// kept, each dropped where its owner is held as cut; a
    /// marker, after every cut waiting is taken, ending its owner's holding.
    /// Whether the stream died at a cut; nothing more is taken after it.
    fn take_spoken<W: Write>(&mut self, at_frame: u64, lines: &mut Lines<W>) -> bool {
        loop {
            let spoken = match self.spoken.try_recv() {
                Ok(spoken) => spoken,
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return false,
            };
            match spoken {
                Spoken::CutPassed { owner } => {
                    if self.take_cuts(at_frame, lines) {
                        return true;
                    }
                    self.cut.retain(|o| *o != owner);
                }
                Spoken::Failed {
                    owner,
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
                    let _ = self.troubles.send(match why {
                        Unsynthesised::Source(f) => Trouble::Synthesis(f),
                        Unsynthesised::Shape(e) => Trouble::SynthesisShape {
                            detail: e.to_string(),
                        },
                    });
                    self.tell(owner, Voice::Lost);
                }
                Spoken::Ready {
                    owner,
                    said,
                    text,
                    interruptible,
                    clip,
                    made,
                    frames,
                    took,
                } => {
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
                            gain_db: clip.gain().db(),
                            clipped_samples: clip.clipped_samples(),
                        },
                        (self.clocks)(),
                    );
                    let play = Whose {
                        owner,
                        said,
                        source: Source::Speech { text },
                    };
                    self.keep(play, clip, interruptible, at_frame, lines);
                }
                Spoken::Clip {
                    owner,
                    said,
                    path,
                    file_channels,
                    interruptible,
                    clip,
                } => {
                    let play = Whose {
                        owner,
                        said,
                        source: Source::File {
                            path,
                            file_channels,
                        },
                    };
                    self.keep(play, clip, interruptible, at_frame, lines);
                }
            }
        }
    }

    /// A clip of `play`'s kept for the queue, or dropped where its owner is
    /// held as cut.
    fn keep<W: Write>(
        &mut self,
        play: Whose,
        clip: Clip,
        interruptible: bool,
        at_frame: u64,
        lines: &mut Lines<W>,
    ) {
        if self.cut.contains(&play.owner) {
            self.drop_clip(&play, at_frame, lines);
            return;
        }
        self.kept.push_back(Kept {
            play: Arc::new(play),
            clip,
            interruptible,
        });
    }

    /// The kept clips handed to the queue, oldest first, until it is full. A
    /// refusal as dead or of another shape is `playback_rejected` and `Lost`.
    fn offer<W: Write>(&mut self, at_frame: u64, lines: &mut Lines<W>) {
        while let Some(kept) = self.kept.pop_front() {
            let Kept {
                play,
                clip,
                interruptible,
            } = kept;
            // A clip shares its frames and a play's record is shared, so the
            // copies kept for a full queue copy neither.
            let Err(why) = self
                .queue
                .enqueue(play.clone(), clip.clone(), interruptible)
            else {
                continue;
            };
            if why == Rejected::QueueFull {
                self.kept.push_front(Kept {
                    play,
                    clip,
                    interruptible,
                });
                return;
            }
            let at = At {
                frame: at_frame,
                clocks: (self.clocks)(),
            };
            playback_lines::rejected(lines, &play.source, why, at);
            self.tell(play.owner.clone(), Voice::Lost);
        }
    }

    /// `run` over the queue and the stream, each event written as its line
    /// and its fate told; whether the stream died.
    fn told<W: Write>(
        &mut self,
        at_frame: u64,
        lines: &mut Lines<W>,
        run: impl FnOnce(&mut ReplyPlayback<Play>, &mut O, &mut dyn FnMut(Event<'_, Play>)),
    ) -> bool {
        let Self {
            out,
            device,
            queue,
            voices,
            troubles,
            clocks,
            ..
        } = self;
        let mut died = false;
        let rate_hz = u128::from(device.shape().rate_hz);
        run(queue, out, &mut |said| {
            let fate = match said {
                Event::Started {
                    owner: play,
                    frames,
                    ..
                } => Some((
                    play.owner.clone(),
                    Voice::Started {
                        said: play.said,
                        length: Duration::from_nanos(
                            u64::try_from(u128::from(frames) * 1_000_000_000 / rate_hz)
                                .unwrap_or(u64::MAX),
                        ),
                    },
                )),
                Event::Underrun { .. } => None,
                Event::Ended {
                    owner: play, how, ..
                } => Some((
                    play.owner.clone(),
                    match how {
                        Ending::Played => Voice::Played,
                        Ending::Cut => Voice::Cut,
                        Ending::Stopped => Voice::Lost,
                    },
                )),
                Event::Evicted { owner: play, .. } => Some((play.owner.clone(), Voice::Lost)),
                Event::Died { during, .. } => {
                    died = true;
                    during.map(|running| (running.owner.owner.clone(), Voice::Lost))
                }
            };
            let at = At {
                frame: at_frame,
                clocks: clocks(),
            };
            let trouble = match said {
                Event::Died { reason, .. } => Some(Trouble::PlaybackDied {
                    detail: reason.to_owned(),
                }),
                Event::Underrun {
                    play,
                    frames_taken,
                    underruns,
                    ..
                } => Some(Trouble::PlaybackUnderrun {
                    detail: format!(
                        "play {play} underran after {frames_taken} frames taken; \
                         {underruns} underruns in the play"
                    ),
                }),
                // Not errors: a play's start, its end and its eviction are
                // what became of a reply.
                Event::Started { .. } | Event::Ended { .. } | Event::Evicted { .. } => None,
            };
            playback_lines::event(lines, said, |play| &play.source, device, at);
            if let Some(trouble) = trouble {
                let _ = troubles.send(trouble);
            }
            if let Some((owner, voice)) = fate {
                let _ = voices.send(Input::Voice { owner, voice });
            }
        });
        died
    }

    /// Every clip kept told `Lost`, and dropped.
    fn lose_kept(&mut self) {
        while let Some(kept) = self.kept.pop_front() {
            self.tell(kept.play.owner.clone(), Voice::Lost);
        }
    }

    fn tell(&self, owner: Owner, voice: Voice) {
        let _ = self.voices.send(Input::Voice { owner, voice });
    }
}

/// `took` in whole microseconds, saturating.
fn micros(took: Duration) -> u64 {
    u64::try_from(took.as_micros()).unwrap_or(u64::MAX)
}
