//! The speech scorer's reading of an open window or of a watch, and whether
//! an utterance can be lent.

use audio_input::ConvertError;
use brenn_stage::saved::{Put, Refused, Take};
use brenn_stage::{Address, Addressed, FrameSource, Message, Planar, Span};
use own_playback::Playing;
use silero_vad::{SILERO_TIMING, SileroError, SileroModel, SileroVad};
use speech_probability::SpeechProbability;
use transcript_requests::{Misuse, Requests};
use utterance_capture::{
    Barged, Capture, CaptureError, Decline, Heard, Listen, Rule, Said, Utterance,
};
use wake_policy::WakeRequest;
use wake_scoring_pipeline::{Clipped, channel_to_s16};

use crate::said::{Part, PipelineError, Unreadable};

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
/// window or a watch is read from no earlier than the floor. Capture is
/// handed the floor as the earliest readable frame of every grant, barge and
/// listen request, so every window it opens starts at or after the floor;
/// only a window restored from a state an earlier build saved can say an
/// utterance whose span starts before it, and [`lend`] refuses that one. A discontinuity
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

    /// A granted request under its address less the epoch, listening `on`,
    /// with the floor as the earliest frame capture may open its window at:
    /// what capture says.
    ///
    /// # Panics
    ///
    /// With no floor.
    pub(crate) fn granted(
        &mut self,
        request: Message<WakeRequest<'_>>,
        on: Heard,
    ) -> Result<Vec<Said>, CaptureError> {
        let floor = self.held_floor();
        let mut said = Vec::new();
        self.capture
            .granted(&self.rule, request, on, floor, &mut |s| said.push(s))?;
        self.follow(&said);
        Ok(said)
    }

    /// A request to listen again, its `readable_from` raised to the floor:
    /// what capture says.
    ///
    /// # Panics
    ///
    /// With no floor.
    pub(crate) fn listen(
        &mut self,
        request: Message<Listen<'_>>,
    ) -> Result<Vec<Said>, CaptureError> {
        let floor = self.held_floor();
        let request = Message {
            body: Listen {
                readable_from: request.body.readable_from.max(floor),
                ..request.body
            },
            ..request
        };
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

    /// Speech that cut a reply, its `readable_from` raised to the floor: what
    /// capture says.
    ///
    /// # Panics
    ///
    /// With no floor.
    pub(crate) fn barged(
        &mut self,
        request: Message<Barged<'_>>,
    ) -> Result<Vec<Said>, CaptureError> {
        let floor = self.held_floor();
        let request = Message {
            body: Barged {
                readable_from: request.body.readable_from.max(floor),
                ..request.body
            },
            ..request
        };
        let mut said = Vec::new();
        self.capture
            .barged(&self.rule, request, &mut |s| said.push(s))?;
        self.follow(&said);
        Ok(said)
    }

    /// The floor, which every opening follows a showing of the epoch to set.
    fn held_floor(&self) -> u64 {
        self.floor
            .expect("a window opens only after a showing of the epoch")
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
                    let floor = self.held_floor();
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

/// Whether `utterance` can be lent from `ring` with `floor`, the floor as it
/// stood when capture said it: refused [`Unreadable::BeforeFloor`] when its
/// span starts before `floor`, and [`Unreadable::NotHeld`] when `ring` does
/// not hold its whole span.
///
/// **Clocks.** `utterance` is of `ring`'s stream, in the epoch that stream's
/// clock is in; `floor` is an index of that clock in that epoch. Lent, its
/// frames are consecutive, none missing, none across a break.
///
/// # Panics
///
/// On an utterance of another stream than `ring`'s.
fn lend(
    ring: &dyn FrameSource<f32>,
    utterance: &Addressed<Utterance>,
    floor: u64,
) -> Result<(), Unreadable> {
    let Address { stream, span, .. } = utterance.address;
    assert_eq!(
        stream,
        ring.stream(),
        "an utterance is lent from its stream's ring"
    );
    if span.start() < floor {
        Err(Unreadable::BeforeFloor)
    } else if !ring.held().contains(&span) {
        Err(Unreadable::NotHeld)
    } else {
        Ok(())
    }
}

/// Whether `utterance`, whose request `requests` has just asked, is lent
/// from `ring` with `floor`, as [`lend`] decides: `None` where it is, and
/// otherwise why not, its request then unmade. A refusal of `requests` is
/// returned, its request left as it was.
///
/// **Clocks.** As [`lend`]; `requests` compares addresses for equality only.
///
/// # Panics
///
/// As [`lend`].
pub(crate) fn ask(
    requests: &mut Requests,
    ring: &dyn FrameSource<f32>,
    utterance: &Addressed<Utterance>,
    floor: u64,
) -> Result<Option<Unreadable>, Misuse> {
    match lend(ring, utterance, floor) {
        Ok(()) => Ok(None),
        Err(why) => {
            requests.unmade(&utterance.address)?;
            Ok(Some(why))
        }
    }
}

#[cfg(test)]
mod tests {
    use brenn_stage::{EpochId, StreamKey};
    use transcript_requests::Said as Asked;
    use utterance_capture::{End, Opening, Route};
    use wake_claim::Direction;

    use super::*;

    const BEAMS: StreamKey = StreamKey(2);
    const EPOCH: EpochId = EpochId(5);

    fn heard() -> transcript::Transcript {
        transcript::Transcript {
            text: "lights on".into(),
            confidence: None,
        }
    }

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

    /// What lending each of `kept`, an utterance with its floor, from a ring
    /// of two channels holding `[first, first + len)` gives, the frames lent
    /// checked against the ring.
    fn lend_each(
        kept: &[(Addressed<Utterance>, u64)],
        first: u64,
        len: usize,
    ) -> Vec<Option<Unreadable>> {
        let samples: Vec<f32> = (0..len).map(|i| i as f32 / len as f32).collect();
        let channels = [samples.as_slice(), samples.as_slice()];
        let ring = Planar::new(BEAMS, first, &channels).unwrap();
        kept.iter()
            .map(|(utterance, floor)| match lend(&ring, utterance, *floor) {
                Ok(()) => {
                    assert!(ring.held().contains(&utterance.address.span));
                    None
                }
                Err(why) => Some(why),
            })
            .collect()
    }

    #[test]
    fn an_utterance_kept_with_a_floor_above_its_start_is_unread() {
        let out = lend_each(&[(utterance(100, 200), 101)], 0, 1_000);
        assert_eq!(out, [Some(Unreadable::BeforeFloor)]);
    }

    #[test]
    fn an_utterance_kept_with_a_floor_at_or_below_its_start_is_lent() {
        let kept = [(utterance(100, 200), 100), (utterance(300, 400), 0)];
        assert_eq!(lend_each(&kept, 0, 1_000), [None, None]);
    }

    #[test]
    fn an_utterance_the_ring_no_longer_holds_whole_is_unread() {
        let kept = [
            (utterance(100, 200), 0),
            (utterance(150, 250), 0),
            (utterance(900, 1_001), 0),
        ];
        assert_eq!(
            lend_each(&kept, 150, 850),
            [Some(Unreadable::NotHeld), None, Some(Unreadable::NotHeld)]
        );
    }

    /// `utterance` said to fresh requests and asked from a ring of two
    /// channels holding `[first, first + len)` with `floor`: the requests,
    /// what asking gave, and checks that the requests said only its `Ask`.
    fn asked(
        utterance: &Addressed<Utterance>,
        first: u64,
        len: usize,
        floor: u64,
    ) -> (Requests, Option<Unreadable>) {
        let samples = vec![0.0f32; len];
        let channels = [samples.as_slice(), samples.as_slice()];
        let ring = Planar::new(BEAMS, first, &channels).unwrap();
        let mut requests = Requests::new();
        let mut out = Vec::new();
        requests.said(utterance, &mut |s| out.push(s)).unwrap();
        assert_eq!(out, [Asked::Ask(*utterance)]);
        let why = ask(&mut requests, &ring, utterance, floor).unwrap();
        (requests, why)
    }

    #[test]
    fn an_utterance_that_cannot_be_lent_is_unmade_and_goes_silently() {
        let u = utterance(100, 200);
        for (first, floor, unreadable) in [
            (0, 101, Unreadable::BeforeFloor),
            (150, 0, Unreadable::NotHeld),
        ] {
            let (mut requests, why) = asked(&u, first, 1_000, floor);
            assert_eq!(why, Some(unreadable));
            assert!(!requests.pending());
            let mut out = Vec::new();
            requests.settled(&u.address).unwrap();
            assert_eq!(requests.outstanding().count(), 0);
            assert_eq!(
                requests.answered(&u.address, Ok(&heard()), &mut |s| out.push(s)),
                Err(Misuse::NotAsked)
            );

            // Withdrawn: removed with nothing said, so nothing is forgone.
            let (mut requests, _) = asked(&u, first, 1_000, floor);
            requests
                .withdrawn(&u.address, &mut |s| out.push(s))
                .unwrap();
            assert!(out.is_empty(), "{out:?}");
            assert_eq!(requests.outstanding().count(), 0);
        }
    }

    #[test]
    fn an_utterance_lent_stays_asked_and_its_settling_awaits_the_answer() {
        let u = utterance(100, 200);
        let (mut requests, why) = asked(&u, 0, 1_000, 100);
        assert_eq!(why, None);
        let mut out = Vec::new();
        requests.settled(&u.address).unwrap();
        assert!(requests.pending());
        requests
            .answered(&u.address, Ok(&heard()), &mut |s| out.push(s))
            .unwrap();
        assert!(out.is_empty(), "{out:?}");
        let taken = requests.due(&mut |s| out.push(s));
        assert_eq!(out, [Asked::Ready(u)]);
        assert_eq!(taken, Some((u, Ok(heard()))));
    }

    #[test]
    fn an_unlendable_utterance_with_no_unsettled_request_is_refused_and_changes_nothing() {
        // Its request already settled: not the unsettled one.
        let u = utterance(100, 200);
        let (mut requests, why) = asked(&u, 0, 1_000, 0);
        assert_eq!(why, None);
        requests.settled(&u.address).unwrap();
        let samples = vec![0.0f32; 1_000];
        let channels = [samples.as_slice(), samples.as_slice()];
        let ring = Planar::new(BEAMS, 150, &channels).unwrap();
        assert_eq!(ask(&mut requests, &ring, &u, 0), Err(Misuse::NotUnsettled));
        assert!(requests.pending());
        // Another address than the one asked.
        let (mut requests, _) = asked(&u, 0, 1_000, 0);
        let other = utterance(120, 200);
        assert_eq!(
            ask(&mut requests, &ring, &other, 0),
            Err(Misuse::NotUnsettled)
        );
        requests.settled(&u.address).unwrap();
        assert!(requests.pending());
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
                direction: DIRECTION,
                route: "assistant",
                readable_from: 0,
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

    /// Listening under the ported rule with its floor at `floor` and nothing
    /// being read.
    fn floored(floor: u64) -> Listening {
        let mut listening = reading_from(0, 0);
        listening.reading = None;
        listening.shown(Span::new(floor, floor + 1_000).unwrap());
        listening
    }

    /// The span and opening of the one window `said` opens.
    fn opened_by(said: &[Said]) -> (Span, Opening) {
        let [Said::Opened(opened)] = said[..] else {
            panic!("{said:?}");
        };
        (opened.span, opened.body.opening)
    }

    const DIRECTION: Direction = Direction::FixedBeam { angle: 0.0 };

    #[test]
    fn a_grant_whose_nominal_start_is_below_the_floor_opens_and_reads_at_the_floor() {
        let figures = utterance_capture::Figures::PORTED;
        let floor = 100_000;
        let wake_end = floor + 6_400;
        let mut listening = floored(floor);
        let request = Message {
            stream: StreamKey(4),
            span: Span::new(floor, wake_end + 1_280).unwrap(),
            body: WakeRequest {
                claim: wake_claim::WakeClaim {
                    word: "hey_brenn",
                    channel: 1,
                    score: 0.9,
                    level: 1e-4,
                    direction: DIRECTION,
                    wake_end,
                },
                meaning: wake_policy::Meaning::Address { route: "assistant" },
                claims: 1,
            },
        };
        let on = Heard {
            stream: BEAMS,
            channel: 1,
            direction: DIRECTION,
        };
        let said = listening.granted(request, on).unwrap();
        let (span, opening) = opened_by(&said);
        assert!(matches!(opening, Opening::Grant { .. }), "{opening:?}");
        assert_eq!(
            span,
            Span::new(floor, wake_end + figures.command_wait_frames).unwrap()
        );
        assert_eq!(read_at(&listening), (floor, true));
    }

    #[test]
    fn a_barge_whose_preroll_reaches_below_the_floor_opens_at_the_floor() {
        let figures = utterance_capture::Figures::PORTED;
        let floor = 100_000;
        let run = Span::new(floor + 2_000, floor + 6_000).unwrap();
        assert!(run.start() - floor < figures.preroll_frames);
        let mut listening = floored(floor);
        let request = Message {
            stream: BEAMS,
            span: run,
            body: Barged {
                channel: 1,
                direction: DIRECTION,
                route: "assistant",
                readable_from: 0,
            },
        };
        let said = listening.barged(request).unwrap();
        assert_eq!(
            opened_by(&said),
            (
                Span::new(floor, run.end() + figures.command_wait_frames).unwrap(),
                Opening::Barge
            )
        );
        assert_eq!(read_at(&listening), (floor, true));
    }

    #[test]
    fn a_listen_request_ending_before_the_floor_opens_at_the_floor_and_keeps_its_deadline() {
        let wait = utterance_capture::Figures::PORTED.listen_wait_frames;
        let floor = 100_000;
        let request = |end: u64| Message {
            stream: BEAMS,
            span: Span::new(end - 500, end).unwrap(),
            body: Listen {
                channel: 1,
                direction: DIRECTION,
                route: "assistant",
                readable_from: 0,
            },
        };
        let end = floor - 3_000;
        let mut listening = floored(floor);
        let said = listening.listen(request(end)).unwrap();
        assert_eq!(
            opened_by(&said),
            (Span::new(floor, end + wait).unwrap(), Opening::Listen)
        );
        assert_eq!(read_at(&listening), (floor, true));

        // One ending at or after the floor opens at its end.
        for end in [floor, floor + 3_000] {
            let mut listening = floored(floor);
            let said = listening.listen(request(end)).unwrap();
            assert_eq!(
                opened_by(&said),
                (Span::new(end, end + wait).unwrap(), Opening::Listen)
            );
        }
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
