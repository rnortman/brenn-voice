//! The speech scorer's reading of an open window or of a watch, and the
//! utterances settled and waiting to be lent.

use std::collections::VecDeque;

use audio_input::ConvertError;
use brenn_stage::saved::{Put, Refused, Take};
use brenn_stage::{
    Address, Addressed, EpochId, FrameSource, Message, MessageSink, Planar, Span, StreamKey,
};
use own_playback::Playing;
use silero_vad::{SILERO_TIMING, SileroError, SileroModel, SileroVad};
use speech_probability::SpeechProbability;
use utterance_capture::{
    Barged, Capture, CaptureError, Decline, Heard, Listen, Rule, Said, Utterance,
};
use wake_policy::WakeRequest;
use wake_scoring_pipeline::{Clipped, channel_to_s16};

use crate::said::{Part, PipelineError, Said as PipelineSaid, Unreadable};

/// Where the speech scorer reads, and what for: an open window, or a watch
/// for speech over a reply.
///
/// **Clocks.** `next` is a frame index of the listened stream's clock in the
/// epoch it is in.
#[derive(Clone, Copy, Debug)]
struct Reading {
    /// Whether it reads for a watch rather than a window.
    watch: bool,
    /// The channel read.
    channel: usize,
    /// The next frame to read.
    next: u64,
    /// Whether the window opened since the scorer last read: the scorer is
    /// reset before it reads.
    fresh: bool,
}

/// What one reading of a window's channel gave: the samples that saturated
/// over the span read, and the probabilities in order. `failed` is the speech
/// scorer's failure after the probabilities before it.
pub(crate) struct Scored {
    pub(crate) clipped: Option<Message<Clipped>>,
    pub(crate) probabilities: Vec<Message<SpeechProbability>>,
    pub(crate) channel: usize,
    pub(crate) failed: Option<SileroError>,
}

/// The listening: the speech model and scorer, utterance capture and its
/// rule, the gain a channel is converted at, the floor, and where an open
/// window or a watch is read. A window takes the scorer from a watch; a watch
/// is started only with no window being read.
///
/// **Clocks.** Every index is of the listened stream's clock, the capture's,
/// in the epoch it is in. The floor is the first frame the ring held at the
/// epoch's first showing, then the end of each discontinuity's span: from it
/// on, no frame the ring holds is missing and none lies across a break. A
/// window or a watch is read from no earlier than the floor; a discontinuity
/// closes the window and ends the watch, so the floor stands from a window's
/// opening to its settling and through a watch. A new epoch forgets the
/// floor. The playback statement capture is handed is of
/// the reference's stream, on the listened stream's clock in the same epoch,
/// and a window or a watch is read no further than it reaches.
pub(crate) struct Listening {
    model: SileroModel,
    vad: SileroVad,
    capture: Capture,
    rule: Rule,
    gain: f64,
    samples: Vec<i16>,
    floor: Option<u64>,
    reading: Option<Reading>,
}

impl Listening {
    /// Listening by `rule` with `model`, converting at `gain`; no window, no
    /// floor.
    pub(crate) fn new(model: SileroModel, rule: Rule, gain: f64) -> Self {
        Self {
            model,
            vad: SileroVad::new(),
            capture: Capture::new(),
            rule,
            gain,
            samples: Vec::new(),
            floor: None,
            reading: None,
        }
    }

    pub(crate) fn floor(&self) -> Option<u64> {
        self.floor
    }

    /// Appends the speech scorer's state, capture's, the floor and where an
    /// open window or a watch is read: the channel, the next frame, whether
    /// the scorer is reset before it reads and whether it is a watch. The model, the rule and the gain are
    /// configuration; the samples are scratch.
    ///
    /// **Clocks.** Every index is of the listened stream's clock in the epoch
    /// it is in.
    pub(crate) fn save(&self, put: &mut Put<'_>) {
        self.vad.save(put);
        self.capture.save(put);
        put.option(self.floor, Put::u64);
        put.option(self.reading, |put, reading| {
            put.usize(reading.channel);
            put.u64(reading.next);
            put.bool(reading.fresh);
            put.bool(reading.watch);
        });
    }

    /// Restores what [`Listening::save`] wrote: the speech scorer, then
    /// capture, then the floor and the reading. A reading of a channel at or
    /// past `channels`, the beams' count, is refused. A refusal names the
    /// part; the parts before it are restored.
    pub(crate) fn restore(
        &mut self,
        take: &mut Take<'_>,
        channels: usize,
    ) -> Result<(), (Part, Refused)> {
        self.vad
            .restore(take)
            .map_err(|r| (Part::SpeechScorer, r))?;
        self.capture.restore(take).map_err(|r| (Part::Capture, r))?;
        let mut ahead = take.clone();
        let floor = ahead.option("floor", |take| take.u64());
        let reading = floor.and_then(|floor| {
            let reading = ahead.option("reading", |take| {
                let channel = take.usize("reading's channel")?;
                if channel >= channels {
                    return Err(Refused::Value {
                        what: "reading's channel",
                    });
                }
                Ok(Reading {
                    channel,
                    next: take.u64()?,
                    fresh: take.bool("reading's freshness")?,
                    watch: take.bool("reading's purpose")?,
                })
            })?;
            Ok((floor, reading))
        });
        let (floor, reading) = reading.map_err(|r| (Part::Listening, r))?;
        *take = ahead;
        self.floor = floor;
        self.reading = reading;
        Ok(())
    }

    pub(crate) fn gain(&self) -> f64 {
        self.gain
    }

    /// A showing of the ring holding `held`: with no floor, it becomes
    /// `held`'s start.
    pub(crate) fn shown(&mut self, held: Span) {
        self.floor.get_or_insert(held.start());
    }

    /// A new epoch: the floor is forgotten.
    pub(crate) fn forget(&mut self) {
        self.floor = None;
    }

    /// A granted request under its address less the epoch, listening `on`:
    /// what capture says.
    pub(crate) fn granted(
        &mut self,
        request: Message<WakeRequest<'_>>,
        on: Heard,
    ) -> Result<Vec<Said>, CaptureError> {
        let mut said = Vec::new();
        self.capture
            .granted(&self.rule, request, on, &mut |s| said.push(s))?;
        self.follow(&said);
        Ok(said)
    }

    /// A request to listen again: what capture says.
    pub(crate) fn listen(
        &mut self,
        request: Message<Listen<'_>>,
    ) -> Result<Vec<Said>, CaptureError> {
        let mut said = Vec::new();
        self.capture
            .listen(&self.rule, request, &mut |s| said.push(s))?;
        self.follow(&said);
        Ok(said)
    }

    /// The turn's decline of an utterance: what capture says.
    pub(crate) fn declined(&mut self, decline: Message<Decline>) -> Vec<Said> {
        let mut said = Vec::new();
        self.capture.declined(decline, &mut |s| said.push(s));
        self.follow(&said);
        said
    }

    /// Speech that cut a reply: what capture says.
    pub(crate) fn barged(
        &mut self,
        request: Message<Barged<'_>>,
    ) -> Result<Vec<Said>, CaptureError> {
        let mut said = Vec::new();
        self.capture
            .barged(&self.rule, request, &mut |s| said.push(s))?;
        self.follow(&said);
        Ok(said)
    }

    /// A discontinuity: a watch ends and capture is told. What capture says,
    /// which belongs to the side before it and is routed under the floor as
    /// it stood there, before [`Listening::moved_floor`].
    pub(crate) fn discontinuity(&mut self) -> Vec<Said> {
        self.unwatch();
        let mut said = Vec::new();
        self.capture.discontinuity(&mut |s| said.push(s));
        self.follow(&said);
        said
    }

    /// One block of the playback statement, to capture. Says nothing.
    pub(crate) fn playback(&mut self, block: Message<Playing>) -> Result<(), CaptureError> {
        self.capture.playback(&self.rule, block)
    }

    /// The floor becomes `end`, the end of a discontinuity's span.
    pub(crate) fn moved_floor(&mut self, end: u64) {
        self.floor = Some(end);
    }

    /// Whether a window is being read. A watch is not a window.
    pub(crate) fn reading(&self) -> bool {
        self.reading.is_some_and(|reading| !reading.watch)
    }

    /// The channel a watch reads, `None` with no watch.
    pub(crate) fn watching(&self) -> Option<usize> {
        self.reading
            .filter(|reading| reading.watch)
            .map(|reading| reading.channel)
    }

    /// A watch on `channel` from `from`, raised to the floor, the scorer reset
    /// before it reads; in place of a watch on another channel.
    ///
    /// # Panics
    ///
    /// With a window being read, or with no floor.
    pub(crate) fn watch(&mut self, channel: usize, from: u64) {
        assert!(!self.reading(), "a window has the scorer");
        let floor = self
            .floor
            .expect("a watch starts at a showing, which sets the floor");
        self.reading = Some(Reading {
            watch: true,
            channel,
            next: from.max(floor),
            fresh: true,
        });
    }

    /// A watch ends; a window being read goes on.
    pub(crate) fn unwatch(&mut self) {
        if self.watching().is_some() {
            self.reading = None;
        }
    }

    /// While a window is open or a watch is on, its channel of `ring` from
    /// where it reads, no earlier than the floor, to the ring's end or to
    /// where the playback statement reaches, whichever is less, converted at
    /// the gain and scored; with a rule that takes a statement, nothing
    /// before its first block. `None` with nothing being read or nothing new
    /// to read.
    ///
    /// Fails, with nothing scored: the ring no longer holds the next frame
    /// to read ([`PipelineError::ListenUnread`]); a sample that is not finite
    /// ([`PipelineError::NonFinite`]).
    pub(crate) fn score(
        &mut self,
        ring: &(impl FrameSource<f32> + ?Sized),
    ) -> Result<Option<Scored>, PipelineError> {
        let Some(reading) = self.reading else {
            return Ok(None);
        };
        let held = ring.held();
        if reading.next < held.start() {
            return Err(PipelineError::ListenUnread {
                frame: reading.next,
            });
        }
        let end = match self.rule.own_playback() {
            None => held.end(),
            Some(_) => match self.capture.playback_through() {
                None => return Ok(None),
                Some(through) => through.min(held.end()),
            },
        };
        if reading.next >= end {
            return Ok(None);
        }
        let span = Span::new(reading.next, end).expect("next is before the end read to");
        let channel = reading.channel;
        let saturated = channel_to_s16(ring, channel, span, self.gain, &mut self.samples).map_err(
            |e| match e {
                ConvertError::NonFinite { at } => PipelineError::NonFinite {
                    channel,
                    frame: span.start() + at as u64,
                },
                e => unreachable!("a gain taken when built: {e}"),
            },
        )?;
        if reading.fresh {
            self.vad.reset();
        }
        self.reading = Some(Reading {
            next: span.end(),
            fresh: false,
            ..reading
        });
        let stream = ring.stream();
        let one = [self.samples.as_slice()];
        let converted =
            Planar::new(stream, span.start(), &one).expect("the span read ends within the index");
        let mut probabilities = Vec::new();
        let failed = self
            .vad
            .score(&mut self.model, &converted, span, &mut |p| {
                probabilities.push(p)
            })
            .err();
        Ok(Some(Scored {
            clipped: (saturated > 0).then_some(Message {
                stream,
                span,
                body: Clipped {
                    channel,
                    samples: saturated,
                },
            }),
            probabilities,
            channel,
            failed,
        }))
    }

    /// One speech probability handed to capture: what it says.
    pub(crate) fn probability(
        &mut self,
        probability: Message<SpeechProbability>,
    ) -> Result<Vec<Said>, CaptureError> {
        let mut said = Vec::new();
        self.capture
            .probability(&self.rule, probability, &mut |s| said.push(s))?;
        self.follow(&said);
        Ok(said)
    }

    /// An opening sets where to read, in place of a watch: its span's start
    /// less the speech scorer's context, saturating, raised to the floor. A
    /// closing stops the reading.
    fn follow(&mut self, said: &[Said]) {
        for said in said {
            match said {
                Said::Opened(opened) => {
                    let floor = self
                        .floor
                        .expect("a window opens only after a showing of the epoch");
                    self.reading = Some(Reading {
                        watch: false,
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
}

/// A settled utterance, kept with the floor as it stood when its transcript
/// was asked for: its window's.
///
/// **Clocks.** The utterance's address is of its stream's clock in the epoch
/// it was said in; `floor` is an index of that clock in that epoch.
#[derive(Clone, Copy, Debug)]
struct Kept {
    utterance: Addressed<Utterance>,
    floor: u64,
}

/// The utterances settled and waiting to be lent, and those lent and not yet
/// answered, each in order.
///
/// **Clocks.** Each utterance's address is of its stream's clock in the
/// epoch it was said in. An utterance is lent only from a ring of its stream
/// in that epoch, holding its whole span, with the span starting at or after
/// the floor it was kept with: consecutive frames, none missing, none across
/// a break.
#[derive(Debug, Default)]
pub(crate) struct Lending {
    waiting: VecDeque<Kept>,
    asked: VecDeque<Addressed<Utterance>>,
}

impl Lending {
    /// A settled utterance whose transcript was asked for, kept with `floor`.
    pub(crate) fn wait(&mut self, utterance: Addressed<Utterance>, floor: u64) {
        self.waiting.push_back(Kept { utterance, floor });
    }

    /// Each utterance waiting, in order, lent from `ring` as
    /// [`PipelineSaid::Transcribe`] at `gain` and `rate_hz` and then asked,
    /// or said [`PipelineSaid::Unread`]: when its epoch is not `current`, the
    /// epoch `ring`'s stream's clock is in; when its span starts before the
    /// floor it was kept with; when `ring` does not hold its whole span.
    ///
    /// # Panics
    ///
    /// On an utterance of another stream than `ring`'s.
    pub(crate) fn lend<'r>(
        &mut self,
        ring: &'r dyn FrameSource<f32>,
        current: Option<EpochId>,
        gain: f64,
        rate_hz: u32,
        said: &mut impl MessageSink<PipelineSaid<'r>>,
    ) {
        let held = ring.held();
        while let Some(Kept { utterance, floor }) = self.waiting.pop_front() {
            let Address {
                stream,
                epoch,
                span,
            } = utterance.address;
            assert_eq!(
                stream,
                ring.stream(),
                "an utterance is lent from its stream's ring"
            );
            let why = if Some(epoch) != current {
                Some(Unreadable::EpochEnded)
            } else if span.start() < floor {
                Some(Unreadable::BeforeFloor)
            } else if !held.contains(&span) {
                Some(Unreadable::NotHeld)
            } else {
                None
            };
            match why {
                Some(why) => said.emit(PipelineSaid::Unread { utterance, why }),
                None => {
                    self.asked.push_back(utterance);
                    said.emit(PipelineSaid::Transcribe {
                        utterance,
                        frames: ring,
                        gain,
                        rate_hz,
                    });
                }
            }
        }
    }

    /// The oldest utterance lent and not yet answered.
    pub(crate) fn oldest(&self) -> Option<&Addressed<Utterance>> {
        self.asked.front()
    }

    /// The oldest utterance lent is answered.
    pub(crate) fn answered(&mut self) -> Option<Addressed<Utterance>> {
        self.asked.pop_front()
    }

    /// Whether an utterance waits to be lent or is lent and unanswered.
    pub(crate) fn pending(&self) -> bool {
        !self.waiting.is_empty() || !self.asked.is_empty()
    }

    /// Appends the utterances waiting, each under its address with the floor
    /// it was kept with, then those asked, each under its address, each list
    /// behind its count and in order.
    ///
    /// **Clocks.** Each address and floor is of its stream's clock in the
    /// epoch the address names.
    pub(crate) fn save(&self, put: &mut Put<'_>) {
        put.usize(self.waiting.len());
        for kept in &self.waiting {
            save_utterance(put, &kept.utterance);
            put.u64(kept.floor);
        }
        put.usize(self.asked.len());
        for utterance in &self.asked {
            save_utterance(put, utterance);
        }
    }

    /// Restores what [`Lending::save`] wrote. Refuses, changing nothing, an
    /// utterance its reader refuses, one of another stream than `stream`,
    /// the beams', and bytes that end early.
    pub(crate) fn restore(
        &mut self,
        take: &mut Take<'_>,
        stream: StreamKey,
    ) -> Result<(), Refused> {
        let mut ahead = take.clone();
        let mut waiting = VecDeque::new();
        for _ in 0..ahead.usize("utterances waiting")? {
            let utterance = restore_utterance(&mut ahead, stream)?;
            let floor = ahead.u64()?;
            waiting.push_back(Kept { utterance, floor });
        }
        let mut asked = VecDeque::new();
        for _ in 0..ahead.usize("utterances asked")? {
            asked.push_back(restore_utterance(&mut ahead, stream)?);
        }
        *take = ahead;
        self.waiting = waiting;
        self.asked = asked;
        Ok(())
    }
}

/// Appends `utterance`'s address, then its body.
fn save_utterance(put: &mut Put<'_>, utterance: &Addressed<Utterance>) {
    put.address(utterance.address);
    utterance.body.save(put);
}

/// Reads what [`save_utterance`] wrote, refusing an address of another
/// stream than `stream`.
fn restore_utterance(
    take: &mut Take<'_>,
    stream: StreamKey,
) -> Result<Addressed<Utterance>, Refused> {
    let address = take.address()?;
    if address.stream != stream {
        return Err(Refused::Value {
            what: "utterance's stream",
        });
    }
    Ok(Addressed {
        address,
        body: Utterance::restore(take)?,
    })
}

#[cfg(test)]
mod tests {
    use utterance_capture::{End, Opening, Route};
    use wake_claim::Direction;

    use super::*;

    const BEAMS: StreamKey = StreamKey(2);
    const EPOCH: EpochId = EpochId(5);

    fn utterance(start: u64, end: u64) -> Addressed<Utterance> {
        Addressed {
            address: Address {
                stream: BEAMS,
                epoch: EPOCH,
                span: Span::new(start, end).unwrap(),
            },
            body: Utterance {
                channel: 1,
                direction: Direction::FixedBeam { angle: 0.0 },
                route: Route::new("assistant").unwrap(),
                opening: Opening::Listen,
                end: End::Speech,
                over_playback: None,
            },
        }
    }

    /// What lending `kept` from a ring of two channels holding `[first,
    /// first + len)` says, as `Some(why)` for an unread utterance and `None`
    /// for one lent, with the frames lent checked against the ring.
    fn lend(
        kept: &[(Addressed<Utterance>, u64)],
        first: u64,
        len: usize,
        current: Option<EpochId>,
    ) -> (Vec<Option<Unreadable>>, Lending) {
        let samples: Vec<f32> = (0..len).map(|i| i as f32 / len as f32).collect();
        let channels = [samples.as_slice(), samples.as_slice()];
        let ring = Planar::new(BEAMS, first, &channels).unwrap();
        let mut lending = Lending::default();
        for &(utterance, floor) in kept {
            lending.wait(utterance, floor);
        }
        let mut out = Vec::new();
        lending.lend(&ring, current, 2.0, 16_000, &mut |said: PipelineSaid<
            '_,
        >| match said {
            PipelineSaid::Unread { why, .. } => out.push(Some(why)),
            PipelineSaid::Transcribe {
                utterance,
                frames,
                gain,
                rate_hz,
            } => {
                assert!(frames.held().contains(&utterance.address.span));
                assert_eq!((frames.stream(), gain, rate_hz), (BEAMS, 2.0, 16_000));
                out.push(None);
            }
            other => panic!("unexpected {other:?}"),
        });
        (out, lending)
    }

    #[test]
    fn an_utterance_kept_with_a_floor_above_its_start_is_unread() {
        let (out, lending) = lend(&[(utterance(100, 200), 101)], 0, 1_000, Some(EPOCH));
        assert_eq!(out, [Some(Unreadable::BeforeFloor)]);
        assert!(lending.oldest().is_none());
    }

    #[test]
    fn an_utterance_kept_with_a_floor_at_or_below_its_start_is_lent() {
        // The floor has since moved past the span: the ring held frames from
        // 0, and the floor kept is the window's.
        let kept = [(utterance(100, 200), 100), (utterance(300, 400), 0)];
        let (out, mut lending) = lend(&kept, 0, 1_000, Some(EPOCH));
        assert_eq!(out, [None, None]);
        assert_eq!(lending.answered(), Some(kept[0].0));
        assert_eq!(lending.oldest(), Some(&kept[1].0));
    }

    #[test]
    fn an_utterance_the_ring_no_longer_holds_whole_is_unread() {
        let kept = [
            (utterance(100, 200), 0),
            (utterance(150, 250), 0),
            (utterance(900, 1_001), 0),
        ];
        let (out, lending) = lend(&kept, 150, 850, Some(EPOCH));
        assert_eq!(
            out,
            [Some(Unreadable::NotHeld), None, Some(Unreadable::NotHeld)]
        );
        assert_eq!(lending.oldest(), Some(&kept[1].0));
    }

    #[test]
    fn an_utterance_of_an_epoch_that_ended_is_unread() {
        let kept = [(utterance(100, 200), 0)];
        let (out, _) = lend(&kept, 0, 1_000, Some(EpochId(6)));
        assert_eq!(out, [Some(Unreadable::EpochEnded)]);
        let (out, _) = lend(&kept, 0, 1_000, None);
        assert_eq!(out, [Some(Unreadable::EpochEnded)]);
    }

    #[test]
    fn utterances_of_another_stream_than_the_beams_are_refused_on_restore() {
        let mut lending = Lending::default();
        lending.wait(utterance(100, 200), 50);
        let mut bytes = Vec::new();
        lending.save(&mut Put::new(&mut bytes));

        let mut other = Lending::default();
        let mut take = Take::new(&bytes);
        assert_eq!(
            other.restore(&mut take, StreamKey(3)),
            Err(Refused::Value {
                what: "utterance's stream"
            })
        );
        assert_eq!(take.left(), bytes.len());
        assert!(!other.pending());

        let mut take = Take::new(&bytes);
        other.restore(&mut take, BEAMS).unwrap();
        assert_eq!(take.left(), 0);
        assert_eq!(other.waiting.len(), 1);
        assert_eq!(other.waiting[0].utterance, utterance(100, 200));
        assert_eq!(other.waiting[0].floor, 50);
    }

    /// Listening with a window open on `channel`, reading from `next`, at a
    /// gain of 1.
    fn reading_from(channel: usize, next: u64) -> Listening {
        let model = SileroModel::from_bytes(silero_vad::GRAPH).unwrap();
        let rule = Rule::new(utterance_capture::Figures::PORTED, None).unwrap();
        let mut listening = Listening::new(model, rule, 1.0);
        listening.reading = Some(Reading {
            watch: false,
            channel,
            next,
            fresh: true,
        });
        listening
    }

    #[test]
    fn a_window_is_read_no_further_than_the_playback_statement() {
        let samples = [0.0f32; 1_000];
        let channels = [samples.as_slice(), samples.as_slice()];
        let ring = Planar::new(BEAMS, 500, &channels).unwrap();
        let own = own_playback::Rule::new(own_playback::Figures {
            mode: own_playback::Mode::Wake,
            tail_frames: own_playback::PORTED_TAIL_FRAMES,
        })
        .unwrap();
        let mut listening = reading_from(1, 600);
        listening.rule = Rule::new(utterance_capture::Figures::PORTED, Some(own)).unwrap();

        // No block yet: nothing is read.
        assert!(listening.score(&ring).unwrap().is_none());
        assert_eq!(read_at(&listening), (600, true));

        // A statement to 1 200: read to there and not to the ring's end.
        let block = |start: u64, end: u64| Message {
            stream: StreamKey(7),
            span: Span::new(start, end).unwrap(),
            body: Playing { active: false },
        };
        listening.playback(block(0, 1_200)).unwrap();
        assert!(listening.score(&ring).unwrap().is_some());
        assert_eq!(read_at(&listening), (1_200, false));
        assert!(listening.score(&ring).unwrap().is_none());

        // A statement past the ring's end: read to the ring's end.
        listening.playback(block(1_200, 2_000)).unwrap();
        assert!(listening.score(&ring).unwrap().is_some());
        assert_eq!(read_at(&listening), (1_500, false));
    }

    #[test]
    fn a_reading_of_a_channel_the_beams_do_not_have_is_refused_on_restore() {
        let mut bytes = Vec::new();
        reading_from(1, 600).save(&mut Put::new(&mut bytes));

        let mut restored = reading_from(0, 0);
        restored.reading = None;
        let refused = restored.restore(&mut Take::new(&bytes), 1).unwrap_err();
        assert_eq!(
            refused,
            (
                Part::Listening,
                Refused::Value {
                    what: "reading's channel"
                }
            )
        );
        assert!(restored.reading.is_none());

        let mut take = Take::new(&bytes);
        restored.restore(&mut take, 2).unwrap();
        assert_eq!(take.left(), 0);
        assert_eq!(read_at(&restored), (600, true));
        assert_eq!(restored.reading.map(|r| r.channel), Some(1));
    }

    /// Where `listening` reads next and whether it is fresh.
    fn read_at(listening: &Listening) -> (u64, bool) {
        let reading = listening.reading.expect("a window is open");
        (reading.next, reading.fresh)
    }

    /// Listening with a floor at 500 and a watch on channel 1 from 2 000.
    fn watching() -> Listening {
        let mut listening = reading_from(0, 0);
        listening.reading = None;
        listening.shown(Span::new(500, 1_500).unwrap());
        listening.watch(1, 2_000);
        listening
    }

    #[test]
    fn a_watch_is_no_window_and_an_opening_takes_the_scorer_from_it() {
        let mut listening = watching();
        assert!(!listening.reading());
        assert_eq!(listening.watching(), Some(1));
        assert_eq!(read_at(&listening), (2_000, true));

        // Raised to the floor; another channel's watch replaces it.
        listening.watch(0, 100);
        assert_eq!(listening.watching(), Some(0));
        assert_eq!(read_at(&listening), (500, true));

        let request = Message {
            stream: BEAMS,
            span: Span::new(3_000, 3_000).unwrap(),
            body: Listen {
                channel: 1,
                direction: Direction::FixedBeam { angle: 0.0 },
                route: "assistant",
            },
        };
        let said = listening.listen(request).unwrap();
        let [Said::Opened(opened)] = said[..] else {
            panic!("{said:?}");
        };
        assert!(listening.reading());
        assert_eq!(listening.watching(), None);
        let from = opened
            .span
            .start()
            .saturating_sub(SILERO_TIMING.context)
            .max(500);
        assert_eq!(read_at(&listening), (from, true));
        // Ending a watch leaves the window.
        listening.unwatch();
        assert!(listening.reading());
    }

    #[test]
    fn a_discontinuity_ends_a_watch() {
        let mut listening = watching();
        assert!(listening.discontinuity().is_empty());
        assert_eq!(listening.watching(), None);
        assert!(listening.reading.is_none());
    }

    #[test]
    fn a_watch_is_saved_and_restored_as_a_watch() {
        let mut bytes = Vec::new();
        watching().save(&mut Put::new(&mut bytes));
        let mut restored = reading_from(0, 0);
        let mut take = Take::new(&bytes);
        restored.restore(&mut take, 2).unwrap();
        assert_eq!(take.left(), 0);
        assert_eq!(restored.watching(), Some(1));
        assert!(!restored.reading());
        assert_eq!(read_at(&restored), (2_000, true));
    }

    #[test]
    fn a_window_read_from_before_the_ring_s_start_is_unread_at_that_frame() {
        let samples = [0.0f32; 1_000];
        let channels = [samples.as_slice(), samples.as_slice()];
        let ring = Planar::new(BEAMS, 500, &channels).unwrap();
        let mut listening = reading_from(1, 499);
        let error = listening.score(&ring).err().expect("refused");
        assert!(
            matches!(error, PipelineError::ListenUnread { frame: 499 }),
            "{error}"
        );
        assert_eq!(read_at(&listening), (499, true));

        // From the ring's start it reads to the ring's end.
        let mut listening = reading_from(1, 500);
        let scored = listening.score(&ring).unwrap().expect("read");
        assert_eq!(scored.channel, 1);
        assert!(scored.clipped.is_none() && scored.failed.is_none());
        assert_eq!(read_at(&listening), (1_500, false));
    }

    #[test]
    fn a_sample_not_finite_is_named_by_its_channel_and_frame() {
        let clean = [0.0f32; 1_000];
        let mut bad = [0.0f32; 1_000];
        bad[300] = f32::NAN;
        let channels = [clean.as_slice(), bad.as_slice()];
        let ring = Planar::new(BEAMS, 500, &channels).unwrap();
        let mut listening = reading_from(1, 600);
        let error = listening.score(&ring).err().expect("refused");
        assert!(
            matches!(
                error,
                PipelineError::NonFinite {
                    channel: 1,
                    frame: 800
                }
            ),
            "{error}"
        );
        assert_eq!(read_at(&listening), (600, true));

        // The other channel reads the same span.
        let mut listening = reading_from(0, 600);
        assert!(listening.score(&ring).unwrap().is_some());
    }
}
