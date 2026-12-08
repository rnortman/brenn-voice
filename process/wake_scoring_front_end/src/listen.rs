//! The listening behind the deciding: each granted address handed to
//! utterance capture, and the speech scorer run over the beams' ring on the
//! channel a window names, from where it says.

use std::io::Write;

use audio_input::ConvertError;
use brenn_stage::{Address, Addressed, EpochId, FrameSource, Message, Planar, Span};
use event_lines::Lines;
use silero_vad::{SILERO_TIMING, SileroModel, SileroVad};
use speech_probability::SpeechProbability;
use transcript::{Audio, PhraseBuf, Transcriber};
use utterance_capture::{Capture, Heard, Rule, Said, Utterance};
use wake_claim::WakeClaim;
use wake_hint::{UnknownWord, WakeHints};
use wake_policy::WakeRequest;
use wake_scoring_pipeline::channel_to_s16;

use crate::wake::WakeError;

/// Where the speech scorer reads while a window is open.
///
/// **Clocks.** `next` is a frame index of the beams' stream's clock in the
/// consumer's one epoch.
#[derive(Clone, Copy, Debug)]
struct Reading {
    /// The beam the window listens on.
    channel: usize,
    /// The next frame to read.
    next: u64,
    /// Whether the window opened since the scorer last read: the scorer is
    /// reset before it reads.
    fresh: bool,
}

/// What follows from what the capture says: its lines, where to read, and
/// with a transcriber, the utterances it is to read.
///
/// **Clocks.** `floor` is a frame index of the beams' stream's clock in
/// `epoch`, the consumer's one epoch: the first frame the beams' ring held,
/// then the end of each discontinuity's span.
struct Follow {
    epoch: EpochId,
    floor: Option<u64>,
    reading: Option<Reading>,
    /// The transcribing; `None` transcribes nothing.
    transcribe: Option<Transcribe>,
}

impl Follow {
    /// One thing the capture said, as its line. An opening sets where to
    /// read: its span's start less the speech scorer's context, saturating,
    /// raised to the floor. A closing stops the reading. With a transcriber,
    /// an utterance is kept with the floor, its window's, and the wake hint
    /// decided for it against the claims in hand, a withdrawal drops it, and
    /// a settling queues it.
    fn said<F: Write>(&mut self, lines: &mut Lines<F>, said: Said) {
        wake_lines::listened(lines, self.epoch, &said);
        if let Some(transcribe) = &mut self.transcribe {
            match said {
                Said::Utterance(utterance) => {
                    let floor = self
                        .floor
                        .expect("an utterance is heard in a window, which opens after a showing");
                    let hint =
                        transcribe
                            .hints
                            .hint(&utterance.addressed(self.epoch))
                            .map(|hint| KeptHint {
                                word: hint.word.to_owned(),
                                phrase: hint.phrase.into(),
                            });
                    transcribe.said = Some(Kept {
                        utterance,
                        floor,
                        hint,
                    });
                }
                Said::Withdrawn(_) => transcribe.said = None,
                Said::Settled(settled) => {
                    let kept = transcribe
                        .said
                        .take()
                        .expect("capture settles only an utterance it said");
                    assert_eq!(
                        (kept.utterance.stream, kept.utterance.span),
                        (settled.stream, settled.span)
                    );
                    transcribe.settled.push(kept);
                }
                _ => {}
            }
        }
        match said {
            Said::Opened(opened) => {
                let floor = self
                    .floor
                    .expect("a window opens only on a claim of frames the beams' ring held");
                self.reading = Some(Reading {
                    channel: opened.body.channel,
                    next: opened
                        .span
                        .start()
                        .saturating_sub(SILERO_TIMING.context)
                        .max(floor),
                    fresh: true,
                });
            }
            Said::Closed(_) => self.reading = None,
            _ => {}
        }
    }
}

/// An utterance capture said, with the floor when it was said and the wake
/// hint decided for it then.
///
/// **Clocks.** The envelope is the beams' stream and a span of its clock in
/// the consumer's one epoch, as capture said it. `floor` is an index of that
/// clock in that epoch: the end of the last discontinuity before the
/// utterance's window opened, or the first frame the ring held. A
/// discontinuity closes a window, so no frame from `floor` to the window's
/// end is missing, and the window's speech was scored from `floor` at the
/// earliest; a frame before it may lie on the far side of a break. The hint
/// is on no clock.
struct Kept {
    utterance: Message<Utterance>,
    floor: u64,
    hint: Option<KeptHint>,
}

/// A wake hint, owned: the word the wake hints answered for the utterance,
/// and its phrase. On no clock.
struct KeptHint {
    word: String,
    phrase: PhraseBuf,
}

/// The transcribing behind the listening: the transcriber, the rate of the
/// frames it is handed, the transcript gate's rule, the wake hints told
/// every claim of the beams, the buffer its frames are converted into, and
/// the utterances capture said: the one said last and neither withdrawn nor
/// settled, and those settled and not yet read.
///
/// **Clocks.** `rate_hz` is the nominal rate of the beams' stream's clock.
/// The hints are told claims of the beams' stream alone, in the consumer's
/// one epoch, so one state is for one stream as theirs must be. Each
/// utterance is as [`Kept`] has it.
pub(crate) struct Transcribe {
    transcriber: Box<dyn Transcriber + Send>,
    rate_hz: u32,
    rule: transcript_gate::Rule,
    hints: WakeHints,
    samples: Vec<i16>,
    said: Option<Kept>,
    settled: Vec<Kept>,
}

impl Transcribe {
    /// Transcribing with `transcriber`, handed frames at `rate_hz`, the
    /// nominal rate of the beams' stream's clock, deciding by `rule` and
    /// sending each utterance with the phrase `hints` answers; nothing said
    /// yet.
    pub(crate) fn new(
        transcriber: Box<dyn Transcriber + Send>,
        rate_hz: u32,
        rule: transcript_gate::Rule,
        hints: WakeHints,
    ) -> Self {
        Self {
            transcriber,
            rate_hz,
            rule,
            hints,
            samples: Vec::new(),
            said: None,
            settled: Vec::new(),
        }
    }
}

/// The listening: the speech model and scorer, utterance capture and its
/// rule, where to read, and with a transcriber, the transcribing of each
/// settled utterance.
///
/// It reads the beams' ring alone, and the window's stream is the granted
/// claim's own: on the captured stream's clock, in the consumer's one epoch,
/// which is the one assumption of capture's about clocks that it holds. A
/// read is of frames none of which was lost: a discontinuity closes the
/// window and raises the floor past it. A settled utterance is read from the
/// beams' ring only when the ring holds its whole span and the span starts
/// at or after its window's floor, which is then of frames none of which
/// was lost and none across a break: a loss restarts the ring past it, and
/// a window opened after a break may start before it.
pub(crate) struct Listening {
    model: SileroModel,
    vad: SileroVad,
    capture: Capture,
    rule: Rule,
    gain: f64,
    retain_frames: usize,
    samples: Vec<i16>,
    follow: Follow,
}

impl Listening {
    /// Listening by `rule` at `gain` with `model`, in `epoch`, over a beams'
    /// ring of `retain_frames`, transcribing each settled utterance with
    /// `transcribe` when it is given.
    pub(crate) fn new(
        model: SileroModel,
        rule: Rule,
        gain: f64,
        retain_frames: usize,
        epoch: EpochId,
        transcribe: Option<Transcribe>,
    ) -> Self {
        Self {
            model,
            vad: SileroVad::new(),
            capture: Capture::new(),
            rule,
            gain,
            retain_frames,
            samples: Vec::new(),
            follow: Follow {
                epoch,
                floor: None,
                reading: None,
                transcribe,
            },
        }
    }

    /// With a transcriber, each utterance settled and not yet read, in the
    /// order settled, against `beams` as it stands: one the ring no longer
    /// holds whole, or that starts before its window's floor, is written
    /// `utterance_unread`; else its channel over its span is converted at
    /// the gain and handed to the transcriber, what it made of it is
    /// written, and the transcript gate's decision after it. The transcriber
    /// is handed the phrase of the wake hint decided when the utterance was
    /// said, and its line names the hint's word.
    /// A sample that is not finite fails before the transcriber is called,
    /// and the utterances after it are dropped unread with the consumer.
    ///
    /// **Clocks.** Each utterance's span is of the beams' stream's clock in
    /// the consumer's one epoch, the ring's, and is compared with what the
    /// ring holds and with its window's floor: from the floor on, no frame
    /// is missing and none lies across a break, so the frames handed are
    /// consecutive, with none missing, at the clock's nominal rate.
    pub(crate) fn transcribe_settled<F: Write>(
        &mut self,
        beams: &(impl FrameSource<f32> + ?Sized),
        lines: &mut Lines<F>,
    ) -> Result<(), WakeError> {
        let epoch = self.follow.epoch;
        let Some(transcribe) = &mut self.follow.transcribe else {
            return Ok(());
        };
        let held = beams.held();
        for Kept {
            utterance,
            floor,
            hint,
        } in std::mem::take(&mut transcribe.settled)
        {
            assert_eq!(
                utterance.stream,
                beams.stream(),
                "an utterance is heard on the beams' stream"
            );
            let span = utterance.span;
            let address = Address {
                stream: utterance.stream,
                epoch,
                span,
            };
            if span.start() < held.start().max(floor) || span.end() > held.end() {
                wake_lines::utterance_unread(
                    lines,
                    &Addressed {
                        address,
                        body: wake_lines::Unread,
                    },
                );
                continue;
            }
            let channel = utterance.body.channel;
            let converted =
                channel_to_s16(beams, channel, span, self.gain, &mut transcribe.samples);
            let clipped_samples = match converted {
                Ok(saturated) => saturated,
                Err(ConvertError::NonFinite { at }) => {
                    return Err(WakeError::ListenNonFinite {
                        channel,
                        frame: span.start() + at as u64,
                    });
                }
                Err(e) => unreachable!("a gain taken when built: {e}"),
            };
            let audio = Audio::new(&transcribe.samples, transcribe.rate_hz)
                .expect("an utterance's span is not empty and the rate is not zero");
            let phrase = hint.as_ref().map(|h| h.phrase.as_phrase());
            let heard = transcribe.transcriber.transcribe(audio, phrase);
            wake_lines::transcribed(
                lines,
                &Addressed {
                    address,
                    body: wake_lines::Heard {
                        channel,
                        clipped_samples,
                        hint_word: hint.as_ref().map(|h| h.word.as_str()),
                        heard: heard.as_ref(),
                    },
                },
            );
            let decision = transcript_gate::decide(&transcribe.rule, &utterance, heard.as_ref());
            wake_lines::transcript_gate(lines, &decision.addressed(epoch));
        }
        Ok(())
    }

    /// A claim of the beams, handed to the wake hints with a transcriber and
    /// to nothing without one. Refuses a word the hints were not built with.
    ///
    /// **Clocks.** The claim is of the beams' stream in the consumer's one
    /// epoch, the stream and epoch every utterance is said in.
    pub(crate) fn claimed(&mut self, claim: &Addressed<WakeClaim<'_>>) -> Result<(), UnknownWord> {
        match &mut self.follow.transcribe {
            Some(transcribe) => transcribe.hints.claimed(claim),
            None => Ok(()),
        }
    }

    /// The beams' ring shown: the first showing sets the floor to the first
    /// frame it holds.
    pub(crate) fn shown(&mut self, beams: &(impl FrameSource<f32> + ?Sized)) {
        self.follow.floor.get_or_insert(beams.held().start());
    }

    /// A request an arbiter granted, under its address less the epoch: handed
    /// to capture with the kept claim's stream, channel and direction to
    /// listen on, writing what it says.
    pub(crate) fn granted<F: Write>(
        &mut self,
        lines: &mut Lines<F>,
        request: Message<WakeRequest<'_>>,
    ) {
        let on = Heard {
            stream: request.stream,
            channel: request.body.claim.channel,
            direction: request.body.claim.direction,
        };
        let Self {
            capture,
            rule,
            follow,
            ..
        } = self;
        capture
            .granted(rule, request, on, &mut |said| follow.said(lines, said))
            .expect("the route was taken when built");
    }

    /// The beams' ring shown, after the deciding has been told its bound:
    /// with a transcriber, the utterances settled since the last showing are
    /// transcribed ([`Listening::transcribe_settled`]); then, while a window
    /// is open, its channel from the next frame to read to the ring's end is
    /// converted at the gain, scored, and each probability written and
    /// handed to capture in order, after capture says the window closed the
    /// probabilities of the call dropped unwritten; then the utterances that
    /// settled are transcribed.
    pub(crate) fn read<F: Write>(
        &mut self,
        beams: &(impl FrameSource<f32> + ?Sized),
        lines: &mut Lines<F>,
    ) -> Result<(), WakeError> {
        self.transcribe_settled(beams, lines)?;
        self.listen(beams, lines)?;
        self.transcribe_settled(beams, lines)
    }

    /// An open window's beam read from the next frame to read to the ring's
    /// end, as [`Listening::read`] has it.
    fn listen<F: Write>(
        &mut self,
        beams: &(impl FrameSource<f32> + ?Sized),
        lines: &mut Lines<F>,
    ) -> Result<(), WakeError> {
        let Some(reading) = self.follow.reading else {
            return Ok(());
        };
        let held = beams.held();
        if reading.next < held.start() {
            return Err(WakeError::ListenUnread {
                frame: reading.next,
                retain_frames: self.retain_frames,
                least: self.retain_frames as u64 + (held.start() - reading.next),
            });
        }
        if reading.next >= held.end() {
            return Ok(());
        }
        let span = Span::new(reading.next, held.end()).expect("next is before the ring's end");
        let stream = beams.stream();
        let epoch = self.follow.epoch;
        let channel = reading.channel;

        let saturated = channel_to_s16(beams, channel, span, self.gain, &mut self.samples)
            .map_err(|e| match e {
                ConvertError::NonFinite { at } => WakeError::ListenNonFinite {
                    channel,
                    frame: span.start() + at as u64,
                },
                e => unreachable!("a gain taken when built: {e}"),
            })?;
        if saturated > 0 {
            wake_lines::speech_clipped(
                lines,
                &Addressed {
                    address: Address {
                        stream,
                        epoch,
                        span,
                    },
                    body: wake_lines::Clipped {
                        channel,
                        samples: saturated,
                    },
                },
            );
        }

        if reading.fresh {
            self.vad.reset();
        }
        self.follow.reading = Some(Reading {
            next: span.end(),
            fresh: false,
            ..reading
        });
        let one = [self.samples.as_slice()];
        let converted =
            Planar::new(stream, span.start(), &one).expect("the span read ends within the index");
        let Self {
            model,
            vad,
            capture,
            rule,
            follow,
            ..
        } = self;
        let mut refused = None;
        vad.score(model, &converted, span, &mut |probability: Message<
            SpeechProbability,
        >| {
            if refused.is_some() || follow.reading.is_none() {
                return;
            }
            wake_lines::speech_probability(lines, channel, &probability.addressed(epoch));
            if let Err(error) =
                capture.probability(rule, probability, &mut |said| follow.said(lines, said))
            {
                refused = Some(error);
            }
        })
        .map_err(WakeError::Speech)?;
        // The scorer's chunks continue one another from `next`, so capture
        // refuses here only a probability the speech model gave out of
        // [0, 1], which no test's audio makes it give.
        refused.map_or(Ok(()), |error| Err(WakeError::Listening(error)))
    }

    /// A discontinuity whose span ends at `end`: capture is told, writing
    /// what it says, and the floor becomes `end`.
    pub(crate) fn discontinuity<F: Write>(&mut self, lines: &mut Lines<F>, end: u64) {
        let Self {
            capture, follow, ..
        } = self;
        capture.discontinuity(&mut |said| follow.said(lines, said));
        follow.floor = Some(end);
    }
}
