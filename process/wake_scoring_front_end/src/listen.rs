//! The listening behind the deciding: each granted address handed to
//! utterance capture, and the speech scorer run over the beams' ring on the
//! channel a window names, from where it says.

use std::io::Write;

use audio_input::ConvertError;
use brenn_stage::{Address, Addressed, EpochId, FrameSource, Message, Planar, Span};
use event_lines::Lines;
use silero_vad::{SILERO_TIMING, SileroModel, SileroVad};
use speech_probability::SpeechProbability;
use utterance_capture::{Capture, Heard, Rule, Said};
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

/// What follows from what the capture says: its lines, and where to read.
///
/// **Clocks.** `floor` is a frame index of the beams' stream's clock in
/// `epoch`, the consumer's one epoch: the first frame the beams' ring held,
/// then the end of each discontinuity's span.
struct Follow {
    epoch: EpochId,
    floor: Option<u64>,
    reading: Option<Reading>,
}

impl Follow {
    /// One thing the capture said, as its line. An opening sets where to
    /// read: its span's start less the speech scorer's context, saturating,
    /// raised to the floor. A closing stops the reading.
    fn said<F: Write>(&mut self, lines: &mut Lines<F>, said: Said) {
        wake_lines::listened(lines, self.epoch, &said);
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

/// The listening: the speech model and scorer, utterance capture and its
/// rule, and where to read.
///
/// It reads the beams' ring alone, and the window's stream is the granted
/// claim's own: on the captured stream's clock, in the consumer's one epoch,
/// which is the one assumption of capture's about clocks that it holds. A
/// read is of frames none of which was lost: a discontinuity closes the
/// window and raises the floor past it.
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
    /// ring of `retain_frames`.
    pub(crate) fn new(
        model: SileroModel,
        rule: Rule,
        gain: f64,
        retain_frames: usize,
        epoch: EpochId,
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
            },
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
    /// while a window is open, its channel from the next frame to read to
    /// the ring's end is converted at the gain, scored, and each probability
    /// written and handed to capture in order. After capture says the
    /// window closed, the probabilities of the call are dropped unwritten.
    pub(crate) fn read<F: Write>(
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
