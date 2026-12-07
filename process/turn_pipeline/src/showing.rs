//! What happens at a showing of the rings and at what the front end says,
//! and the routing of what each stage says to the next.

use std::cell::RefCell;
use std::time::Duration;

use aec_beams_pipeline::{Cause, Rings, Said as FrontSaid, Tap};
use announcements::{Announcements, Engaged, Owner, Place};
use barge::{Barge, By};
use brain_codec::{Ambient, Level, LevelSource, RoomSurvey, Wake};
use brain_link::{Action, Link, Outbound};
use brenn_acoustics::activity::{Activity, Block};
use brenn_stage::{
    Address, Addressed, ClockEpochs, EpochId, FrameSource, Message, MessageSink, Span,
    StreamClocks, StreamKey,
};
use own_playback::Playing;
use reply_volume::Volume;
use room_level::{Asked, Reading, Room, RoomError};
use silero_vad::SILERO_TIMING;
use speech_probability::SpeechProbability;
use transcript::{Failure, Transcript};
use transcript_gate::Verdict;
use transcript_requests::Requests;
use turn_ledger::{Ledger, What};
use utterance_capture::{Barged, Decline, Ear, Heard, Listen, Opening, Transcribed, Utterance};
use wake_arbiter::{OneSource, Ruling, SourceId, Sourced};
use wake_claim::Direction;
use wake_policy::{Meaning, Pending, Policy, WordPolicy};
use wake_scoring_pipeline::Scoring;

use crate::listening::{self, Listening};
use crate::said::{PipelineError, Said, Sink};

/// Claims the wake policy holds pending at most.
pub(crate) const PENDING_CLAIMS: usize = 64;

/// The streams the pipeline registers, and so the most clocks it holds an
/// epoch for.
pub(crate) const STREAMS: usize = 2;

/// A word's policy, owned.
///
/// **Clocks.** A level floor is on no clock.
#[derive(Clone, Debug)]
pub(crate) struct OwnedWord {
    pub(crate) word: String,
    /// `None` for a command; the route for an address.
    pub(crate) route: Option<String>,
    pub(crate) level_floor: Option<f32>,
}

/// The policies of `words`, borrowed.
pub(crate) fn policies(words: &[OwnedWord]) -> Vec<WordPolicy<'_>> {
    words
        .iter()
        .map(|w| WordPolicy {
            word: &w.word,
            meaning: match &w.route {
                None => Meaning::Command,
                Some(route) => Meaning::Address { route },
            },
            level_floor: w.level_floor,
        })
        .collect()
}

/// The policy of `words`, made from [`policies`], with `saying_frames` and
/// the own-playback rule `own`, each as [`crate::Pipeline::new`] took them.
/// Made again at each showing, each reference block and each
/// discontinuity: a [`Policy`] borrows its words, which [`Deciding`] owns, so
/// none is held.
pub(crate) fn policy<'p>(
    words: &'p [WordPolicy<'p>],
    saying_frames: u64,
    own: own_playback::Rule,
) -> Policy<'p> {
    Policy::new(words, saying_frames, Some(own)).expect("the policy was taken when built")
}

/// The deciding: the words, the saying's window, the own-playback rule, the
/// claims pending with the statement, and the arbiter its requests go to
/// with their source.
///
/// **Clocks.** `saying_frames` and the rule's tail are frames of the beams'
/// clock, the capture's; the claims pending and the statement are of that
/// clock in the epoch it is in.
pub(crate) struct Deciding {
    pub(crate) words: Vec<OwnedWord>,
    pub(crate) saying_frames: u64,
    pub(crate) own_playback: own_playback::Rule,
    pub(crate) pending: Pending<PENDING_CLAIMS>,
    pub(crate) arbiter: OneSource,
    pub(crate) source: SourceId,
}

/// One thing the brain link asked for or said, in the order it did.
enum LinkOut {
    Act(Action),
    Said(brain_link::Said),
}

/// What one call of the link's asked for and said, in order, not yet routed.
pub(crate) struct LinkOuts(Vec<LinkOut>);

impl LinkOuts {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Everything after the policy: the listening, the transcript requests, the
/// gate, Barge, the ledger, the announcements, the volume state,
/// the room's meter and the room stage, the link, and the table of clocks
/// with each clock's epoch beside it.
///
/// **Clocks.** The table holds the capture's stream, which is also the
/// reference's, and the beams'. `shown` is the span the beams' ring held at
/// the last showing of the epoch its clock is in, `None` before the epoch's
/// first; `advance` is the most frames the ring's end moves between two
/// showings, the longest block and the front end's lags; `rate_hz` is the
/// nominal rate of the beams' clock. `metered` is the frame of the captured
/// microphones' ring the meter reads from next, in the epoch the capture's
/// clock is in, `None` before the epoch's first showing. `now` is a reading
/// of the host's clock, set beside a frame index only by the room stage's
/// carried level.
pub(crate) struct Turn {
    pub(crate) listening: Listening,
    pub(crate) requests: Requests,
    pub(crate) gate: transcript_gate::Rule,
    /// Barge's floor, of the ledger's turns and the announcements, and its
    /// speech rule, whose ear is where a turn's talker was heard.
    pub(crate) barge: Barge<Owner, Ear>,
    pub(crate) ledger: Ledger,
    pub(crate) announcements: Announcements,
    /// The volume state, for the pipeline's life, across epochs.
    pub(crate) volume: Volume,
    pub(crate) link: Link,
    pub(crate) pod: String,
    pub(crate) clocks: StreamClocks<STREAMS>,
    pub(crate) epochs: ClockEpochs<STREAMS>,
    pub(crate) captured: StreamKey,
    pub(crate) beams: StreamKey,
    pub(crate) shown: Option<Span>,
    pub(crate) advance: u64,
    pub(crate) rate_hz: u32,
    /// The room's level, for the pipeline's life: its readings within an
    /// epoch, its last level read across epochs.
    pub(crate) room: Room,
    /// The meter of the microphone the room is read from.
    pub(crate) meter: Activity,
    /// The channel the meter reads.
    pub(crate) room_mic: usize,
    pub(crate) metered: Option<u64>,
}

impl Turn {
    /// The epoch `stream`'s clock is in, asked of the table; `None` before
    /// one is stated or for a stream the table does not hold.
    pub(crate) fn epoch_of(&self, stream: StreamKey) -> Option<EpochId> {
        let clock = self.clocks.shared(&[stream]).ok()?;
        self.epochs.of(clock.id)
    }

    /// A new epoch of the capture's clock: the floor, the beams' position,
    /// the meter's position and the room's readings are forgotten. The block
    /// the epoch's end cut short went to the room stage at its
    /// discontinuity, so the meter holds none.
    pub(crate) fn forget(&mut self) {
        self.listening.forget();
        self.shown = None;
        self.room.forget();
        self.metered = None;
    }

    /// The room stage's level of `utterance`, asked at `now` as its opening
    /// says: a grant's as the wake word's end, the claim's start and the
    /// utterance's start, a listen's as the utterance's span. The table is
    /// asked that the streams named share the microphones' clock.
    fn level_of(
        &mut self,
        utterance: &Addressed<Utterance>,
        now: Duration,
    ) -> Result<Level, PipelineError> {
        let span = utterance.address.span;
        let asked = match utterance.body.opening {
            Opening::Grant {
                stream,
                span: claim,
                wake_end,
            } => {
                self.clocks
                    .shared(&[stream, utterance.address.stream, self.captured])
                    .map_err(PipelineError::Clock)?;
                Asked::Wake {
                    wake_end,
                    claim_start: claim.start(),
                    utterance_start: span.start(),
                }
            }
            Opening::Listen | Opening::Barge => {
                self.clocks
                    .shared(&[utterance.address.stream, self.captured])
                    .map_err(PipelineError::Clock)?;
                Asked::Listen { utterance: span }
            }
        };
        let level = self.room.level(asked, now);
        Ok(Level {
            speech_dbfs: level.speech_dbfs,
            ambient: level.ambient.map(|a| Ambient {
                dbfs: a.dbfs,
                blocks: a.blocks,
                age_ms: a.age_ms,
                carried: a.carried,
            }),
            source: LevelSource::RawMic,
            room: RoomSurvey {
                held: level.survey.held,
                playing: level.survey.playing,
                addressed: level.survey.addressed,
                dead: level.survey.dead,
            },
        })
    }

    /// `span` of `stream` to the room stage as speech addressed to the
    /// device, once the table says `stream` shares the microphones' clock.
    fn addressed(&mut self, stream: StreamKey, span: Span) -> Result<(), PipelineError> {
        self.clocks
            .shared(&[stream, self.captured])
            .map_err(PipelineError::Clock)?;
        self.room.addressed(span);
        Ok(())
    }

    /// A request the arbiter granted: to Barge, with no prior; then to the
    /// ledger; then the claim's stream, channel and direction to the
    /// announcements as where a person was last heard; then its claim's span
    /// to the room stage as speech addressed to the device, then to capture,
    /// listening on the claim's own stream, channel and direction. What Barge says is passed on, and a cut is asked of
    /// whatever plays as [`Said::Cut`], then handed to the ledger as a turn's
    /// interruption or to the announcements as an announcement's.
    fn granted(&mut self, granted: Sourced<'_>, said: &mut impl Sink) -> Result<(), PipelineError> {
        let mut barged = Vec::new();
        self.barge
            .granted(&granted, None, &mut |b| barged.push(b))
            .expect("every word has a phrase, checked when built");
        for b in barged {
            said.emit(Said::Barge(b.clone()));
            if let barge::Said::Cut { owner, .. } = b.body {
                self.cut(owner, said)?;
            }
        }
        let mut out = Vec::new();
        self.ledger.granted(&granted, &mut |s| out.push(s));
        self.turn_said(out, said)?;
        let Addressed { address, body } = granted.request;
        let on = Heard {
            stream: address.stream,
            channel: body.claim.channel,
            direction: body.claim.direction,
        };
        self.announcements.heard(Place {
            stream: on.stream,
            channel: on.channel,
            direction: on.direction,
        });
        self.addressed(address.stream, address.span)?;
        self.clocks
            .shared(&[address.stream, on.stream])
            .map_err(PipelineError::Clock)?;
        let request = Message {
            stream: address.stream,
            span: address.span,
            body,
        };
        let out = self
            .listening
            .granted(request, on)
            .map_err(PipelineError::Capture)?;
        self.capture_routed(out, said)?;
        Ok(())
    }

    /// A cut Barge said of `owner`'s reply: asked of whatever plays as
    /// [`Said::Cut`], then handed to the ledger as a turn's interruption or to
    /// the announcements as an announcement's.
    fn cut(&mut self, owner: Owner, said: &mut impl Sink) -> Result<(), PipelineError> {
        said.emit(Said::Cut {
            owner: owner.clone(),
        });
        match owner {
            Owner::Turn(turn) => {
                let mut out = Vec::new();
                self.ledger.interrupted(&turn, &mut |s| out.push(s));
                self.turn_said(out, said)
            }
            Owner::Announcement(announcement) => {
                let mut out = Vec::new();
                self.announcements
                    .interrupted(announcement, &mut |s| out.push(s));
                self.announced(out, said)
            }
        }
    }

    /// Before the scorer reads at a showing of the beams' ring holding
    /// `held`: with no window being read, Barge is asked where speech is
    /// wanted. An ear starts a watch on its channel where none is on it,
    /// reading from `held`'s end, once the table says the ear's stream shares
    /// the beams' clock; no ear ends a watch.
    ///
    /// # Panics
    ///
    /// On an ear of another stream than the beams': an ear is told only from
    /// an utterance, which is heard on the beams.
    fn watch(&mut self, held: Span) -> Result<(), PipelineError> {
        if self.listening.reading() {
            return Ok(());
        }
        let Some(ear) = self.barge.ear() else {
            self.listening.unwatch();
            return Ok(());
        };
        self.clocks
            .shared(&[ear.stream, self.beams])
            .map_err(PipelineError::Clock)?;
        assert_eq!(ear.stream, self.beams, "an ear is of the beams' stream");
        if self.listening.watching() != Some(ear.channel) {
            self.listening.watch(ear.channel, held.end());
        }
        Ok(())
    }

    /// One probability of a watch, under its full address, to Barge with no
    /// prior; what Barge says is passed on. A cut by speech is asked of
    /// whatever plays as [`Said::Cut`], handed to the ledger as the turn's
    /// interruption, and then to capture as speech that cut the reply, with
    /// the run's address, the ear's channel, direction and route, and the
    /// least frame readable at the next showing.
    fn watched(
        &mut self,
        probability: &Addressed<SpeechProbability>,
        said: &mut impl Sink,
    ) -> Result<(), PipelineError> {
        let mut out = Vec::new();
        self.barge
            .speech(probability, None, &mut |b| out.push(b))
            .map_err(PipelineError::Barge)?;
        for b in out {
            said.emit(Said::Barge(b.clone()));
            let barge::Said::Cut {
                owner,
                by: By::Speech(ear),
            } = b.body
            else {
                continue;
            };
            self.cut(owner, said)?;
            let shown = self
                .shown
                .expect("a watch is read at a showing of the epoch");
            let request = Message {
                stream: b.address.stream,
                span: b.address.span,
                body: Barged {
                    channel: ear.channel,
                    direction: ear.direction,
                    route: ear.route.as_str(),
                    readable_from: self.readable_from(shown),
                },
            };
            let out = self
                .listening
                .barged(request)
                .map_err(PipelineError::Capture)?;
            self.capture_routed(out, said)?;
        }
        Ok(())
    }

    /// What the device is doing with a person, read off the other stages for
    /// the announcements: whether a window is being read, whether a
    /// transcript is wanted and not yet decided on, and whether the ledger
    /// has a turn open. Read, not decided on: what the three mean
    /// together is the announcements' rule.
    pub(crate) fn engaged(&self) -> Engaged {
        Engaged {
            listening: self.listening.reading(),
            deciding: self.requests.pending(),
            turn: self.ledger.open().is_some(),
        }
    }

    /// What the announcements said: passed on, then routed. A `<volume/>`
    /// mark an announcement comes up with goes to the volume state before its
    /// speech is asked; a thing asked to be said goes to Barge with its text
    /// and is asked again as [`Said::Say`], owned by the announcement, with
    /// the gain the volume state resolved for it; a cut is asked as
    /// [`Said::Cut`]; an interruption and an end go to Barge as the
    /// announcement's speech over; a listen request is placed as a turn's is.
    /// A request forgone is passed on and goes nowhere.
    pub(crate) fn announced(
        &mut self,
        out: Vec<announcements::Said>,
        said: &mut impl Sink,
    ) -> Result<(), PipelineError> {
        for s in out {
            said.emit(Said::Announcements(s.clone()));
            match s {
                announcements::Said::Began {
                    volume: Some(mark), ..
                } => {
                    self.volume.mark(&mark, &mut |v| said.emit(Said::Volume(v)));
                }
                announcements::Said::Say {
                    announcement,
                    text,
                    db,
                } => self.say(
                    Owner::Announcement(announcement),
                    1,
                    What::Text(text),
                    true,
                    db,
                    None,
                    said,
                ),
                announcements::Said::Cut { announcement } => said.emit(Said::Cut {
                    owner: Owner::Announcement(announcement),
                }),
                announcements::Said::Interrupted { announcement, .. }
                | announcements::Said::Ended { announcement, .. } => {
                    self.barge.over(&Owner::Announcement(announcement));
                }
                announcements::Said::Listen {
                    announcement,
                    route,
                    place,
                    after,
                } => self.place(
                    Owner::Announcement(announcement),
                    place.stream,
                    place.channel,
                    place.direction,
                    &route,
                    after,
                    said,
                )?,
                _ => {}
            }
        }
        Ok(())
    }

    /// What capture said, each message passed on in the order said, then an
    /// utterance, a withdrawal and a settling to the transcript requests, and
    /// an utterance's span to the room stage as speech addressed to the
    /// device. What the requests say is passed on where it is said: an
    /// utterance to transcribe is lent from `ring` there, with the floor as it
    /// stands, before the next of capture's messages is routed, or said
    /// [`Said::Unread`] and its request unmade; a request forgone is asked as
    /// [`Said::Forgo`]; an utterance ready for the gate is returned, for its
    /// caller to decide on once the last message is passed on.
    ///
    /// # Panics
    ///
    /// On an utterance with no ring: capture says one only of a probability,
    /// which is read at a showing of the beams' ring. On two utterances
    /// ready in one call: a settling says one only of a transcript in hand.
    fn capture_said(
        &mut self,
        out: Vec<utterance_capture::Said>,
        ring: Option<&dyn FrameSource<f32>>,
        said: &mut impl Sink,
    ) -> Result<Option<Addressed<Utterance>>, PipelineError> {
        let mut ready = None;
        for s in out {
            let stream = match s {
                utterance_capture::Said::Opened(m) => m.stream,
                utterance_capture::Said::Onset(m) => m.stream,
                utterance_capture::Said::Held(m) => m.stream,
                utterance_capture::Said::Utterance(m) => m.stream,
                utterance_capture::Said::Withdrawn(m) => m.stream,
                utterance_capture::Said::Settled(m) => m.stream,
                utterance_capture::Said::Closed(m) => m.stream,
                utterance_capture::Said::Unopened(m) => m.stream,
            };
            let epoch = self
                .epoch_of(stream)
                .expect("capture speaks of a stream in an epoch");
            said.emit(Said::Capture { epoch, said: s });
            let mut out = Vec::new();
            match s {
                utterance_capture::Said::Utterance(m) => {
                    self.requests
                        .said(&m.addressed(epoch), &mut |r| out.push(r))
                        .map_err(PipelineError::Requests)?;
                    self.requests_said(out, ring, said, &mut ready)?;
                    self.addressed(m.stream, m.span)?;
                }
                utterance_capture::Said::Withdrawn(m) => {
                    self.requests
                        .withdrawn(&m.addressed(epoch).address, &mut |r| out.push(r))
                        .map_err(PipelineError::Requests)?;
                    self.requests_said(out, ring, said, &mut ready)?;
                }
                utterance_capture::Said::Settled(m) => {
                    self.requests
                        .settled(&m.addressed(epoch).address, &mut |r| out.push(r))
                        .map_err(PipelineError::Requests)?;
                    self.requests_said(out, ring, said, &mut ready)?;
                }
                _ => {}
            }
        }
        Ok(ready)
    }

    /// What capture said of a call with no probability and no transcript in
    /// hand, routed as [`Turn::capture_said`] states with no ring.
    ///
    /// # Panics
    ///
    /// As [`Turn::capture_said`] states, and on an utterance made ready,
    /// which only a transcript in hand makes.
    fn capture_routed(
        &mut self,
        out: Vec<utterance_capture::Said>,
        said: &mut impl Sink,
    ) -> Result<(), PipelineError> {
        let ready = self.capture_said(out, None, said)?;
        unready(ready);
        Ok(())
    }

    /// What the transcript requests said of capture's messages: passed on,
    /// then routed. An utterance to transcribe is lent from `ring` as
    /// [`Said::Transcribe`], or its request unmade and said [`Said::Unread`];
    /// a request forgone is asked as [`Said::Forgo`]; an utterance ready is
    /// kept in `ready`.
    ///
    /// # Panics
    ///
    /// As [`Turn::capture_said`] states, and on what the requests say only of
    /// an answer: an utterance in hand, a request passed over or one
    /// answered stale.
    fn requests_said(
        &mut self,
        out: Vec<transcript_requests::Said>,
        ring: Option<&dyn FrameSource<f32>>,
        said: &mut impl Sink,
        ready: &mut Option<Addressed<Utterance>>,
    ) -> Result<(), PipelineError> {
        for r in out {
            said.emit(Said::Requests(r));
            match r {
                transcript_requests::Said::Ask(utterance) => {
                    let ring = ring.expect("an utterance is said at a showing of the beams' ring");
                    let floor = self
                        .listening
                        .floor()
                        .expect("an utterance is said in a window, which opens after a showing");
                    match listening::ask(&mut self.requests, ring, &utterance, floor)
                        .map_err(PipelineError::Requests)?
                    {
                        None => said.emit(Said::Transcribe {
                            utterance,
                            frames: ring,
                            gain: self.listening.gain(),
                            rate_hz: self.rate_hz,
                        }),
                        Some(why) => said.emit(Said::Unread { utterance, why }),
                    }
                }
                transcript_requests::Said::Forgo(utterance) => {
                    said.emit(Said::Forgo { utterance });
                }
                transcript_requests::Said::Ready(utterance) => {
                    assert!(ready.is_none(), "one utterance is ready in a call");
                    *ready = Some(utterance);
                }
                transcript_requests::Said::Unanswered(_)
                | transcript_requests::Said::Stale(_)
                | transcript_requests::Said::InHand(_) => {
                    unreachable!("capture's messages answer no request")
                }
            }
        }
        Ok(())
    }

    /// What the ledger said: passed on, then routed. A nudge, a command, a
    /// dispatch and an interruption go to the link, a listen request is placed, a
    /// segment's `<volume/>` mark goes to the volume state, and a thing asked
    /// to be said goes to Barge with its text and is asked again as
    /// [`Said::Say`] with the gain the volume state resolved for it. A
    /// segment's `<barge/>` mark goes to Barge as the turn's, said as
    /// [`Said::BargeMark`]. A segment comes before its own `Say`, so a
    /// standing change in a reply, and a reply's mark, governs that reply's
    /// speech. A reply over goes to Barge, and a cut is asked as
    /// [`Said::Cut`]. A turn's start goes to Barge as where a talker over the
    /// turn's reply is heard, the utterance's stream, channel, direction and
    /// route, then to the announcements, before anything the turn asks to be
    /// said, so Barge's floor has left an announcement the start cuts before
    /// the turn takes it.
    fn turn_said(
        &mut self,
        out: Vec<turn_ledger::Said>,
        said: &mut impl Sink,
    ) -> Result<(), PipelineError> {
        for s in out {
            said.emit(Said::Turn(s.clone()));
            match s {
                turn_ledger::Said::Nudge { route } => {
                    let wake = Wake {
                        pod: self.pod.clone(),
                    };
                    self.send(&route, Outbound::Wake(&wake), said);
                }
                turn_ledger::Said::Command { body } => {
                    let mut out = Vec::new();
                    self.link
                        .command(&body, &mut |a| out.push(LinkOut::Act(a)))
                        .expect("every command word has a channel, checked when built");
                    self.link_out(out, None, said)
                        .expect("a command asks and says nothing the ledger is told");
                }
                turn_ledger::Said::Dispatch { route, body } => {
                    self.send(&route, Outbound::Utterance(&body), said);
                }
                turn_ledger::Said::Listen {
                    turn,
                    stream,
                    channel,
                    direction,
                    route,
                    after,
                } => self.place(
                    Owner::Turn(turn),
                    stream,
                    channel,
                    direction,
                    &route,
                    after,
                    said,
                )?,
                turn_ledger::Said::Segment { turn, reply, .. } => {
                    if let Some(mark) = reply.volume() {
                        self.volume.mark(mark, &mut |v| said.emit(Said::Volume(v)));
                    }
                    if let Some(mark) = reply.barge() {
                        self.barge.mark(&Owner::Turn(turn), mark, &mut |m| {
                            said.emit(Said::BargeMark(m))
                        });
                    }
                }
                turn_ledger::Said::Say {
                    turn,
                    said: asked,
                    what,
                    interruptible,
                    db,
                    level,
                } => self.say(
                    Owner::Turn(turn),
                    asked,
                    what,
                    interruptible,
                    db,
                    level.as_ref(),
                    said,
                ),
                turn_ledger::Said::Interruption { route, body } => {
                    self.send(&route, Outbound::Interruption(&body), said);
                }
                turn_ledger::Said::ReplyOver { turn } => self.barge.over(&Owner::Turn(turn)),
                turn_ledger::Said::Cut { turn } => said.emit(Said::Cut {
                    owner: Owner::Turn(turn),
                }),
                turn_ledger::Said::Started {
                    turn, utterance, ..
                } => {
                    let Utterance {
                        channel,
                        direction,
                        route,
                        ..
                    } = utterance.body;
                    let ear = Ear {
                        stream: utterance.address.stream,
                        channel,
                        direction,
                        route,
                    };
                    self.barge.hears(&Owner::Turn(turn), ear);
                    let mut out = Vec::new();
                    self.announcements.turn_began(&mut |s| out.push(s));
                    self.announced(out, said)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// One thing `owner` asks to be said, the `asked`th, emitted as
    /// [`Said::Say`] after Barge is told of it, with the gain the volume
    /// state resolves for `db` against `level`: a turn's the level its
    /// utterance carried, an announcement's none.
    #[allow(clippy::too_many_arguments)]
    fn say(
        &mut self,
        owner: Owner,
        asked: u32,
        what: What,
        interruptible: bool,
        db: Option<f32>,
        level: Option<&Level>,
        said: &mut impl Sink,
    ) {
        let text = match &what {
            What::Text(text) => Some(text.as_str()),
            What::Notice(_) => None,
        };
        self.barge.saying(&owner, text);
        let gain = self.volume.resolve(db, level);
        said.emit(Said::Say {
            owner,
            said: asked,
            what,
            interruptible,
            gain,
        });
    }

    /// One body sent on `route`: its publish leaves as a request.
    fn send(&mut self, route: &str, body: Outbound<'_>, said: &mut impl Sink) {
        let mut out = Vec::new();
        self.link
            .send(route, body, &mut |a| out.push(LinkOut::Act(a)))
            .expect("every route a word or an utterance names was taken when built");
        self.link_out(out, None, said)
            .expect("a send asks and says nothing the ledger is told");
    }

    /// What the link asked for and said, in order: each request leaves, each
    /// message is passed on, a reply goes to the ledger with its route and a
    /// failed send to the ledger, at `now`, and an announcement to the
    /// announcements with its route.
    fn link_out(
        &mut self,
        out: Vec<LinkOut>,
        now: Option<Duration>,
        said: &mut impl Sink,
    ) -> Result<(), PipelineError> {
        for out in out {
            match out {
                LinkOut::Act(Action::Subscribe(hold)) => said.emit(Said::Subscribe(hold)),
                LinkOut::Act(Action::Publish { publish, purpose }) => {
                    said.emit(Said::Publish { publish, purpose })
                }
                LinkOut::Said(s) => {
                    said.emit(Said::Link(s.clone()));
                    let mut told = Vec::new();
                    match s {
                        brain_link::Said::Reply { route, reply, .. } => {
                            let now = now.expect("a reply is read at a reading");
                            self.ledger.reply(&route, reply, now, &mut |s| told.push(s));
                        }
                        brain_link::Said::SendFailed { turn, .. } => {
                            let now = now.expect("a failed send is told at a reading");
                            self.ledger.send_failed(&turn, now, &mut |s| told.push(s));
                        }
                        brain_link::Said::Announcement { route, reply, .. } => {
                            let mut out = Vec::new();
                            self.announcements
                                .taken(&route, reply, &mut |s| out.push(s));
                            self.announced(out, said)?;
                        }
                        _ => {}
                    }
                    self.turn_said(told, said)?;
                }
            }
        }
        Ok(())
    }

    /// A call of the link's, `call`, handed where it asks and where it says:
    /// what it returned, and what it asked and said, not yet routed.
    pub(crate) fn ask_link<R>(
        &mut self,
        call: impl FnOnce(&mut Link, &mut dyn FnMut(Action), &mut dyn FnMut(brain_link::Said)) -> R,
    ) -> (R, LinkOuts) {
        let out = RefCell::new(Vec::new());
        let returned = call(
            &mut self.link,
            &mut |a| out.borrow_mut().push(LinkOut::Act(a)),
            &mut |s| out.borrow_mut().push(LinkOut::Said(s)),
        );
        (returned, LinkOuts(out.into_inner()))
    }

    /// What a call of the link's asked and said, routed at `now`.
    pub(crate) fn route_link(
        &mut self,
        out: LinkOuts,
        now: Duration,
        said: &mut impl Sink,
    ) -> Result<(), PipelineError> {
        self.link_out(out.0, Some(now), said)
    }

    /// What the ledger said in a call made outside this module, routed.
    pub(crate) fn told(
        &mut self,
        out: Vec<turn_ledger::Said>,
        said: &mut impl Sink,
    ) -> Result<(), PipelineError> {
        self.turn_said(out, said)
    }

    /// The least frame a window opened now can be read from at the next
    /// showing, `shown` being the span the beams' ring held at the last: the
    /// ring's start moves by at most `advance` before then, and a window is
    /// first read from its start less the speech scorer's context, raised to
    /// the floor. A frame of the beams' clock in the epoch it is in.
    fn readable_from(&self, shown: Span) -> u64 {
        let floor = self
            .listening
            .floor()
            .expect("a showing of the epoch sets the floor");
        let start = shown.start().saturating_add(self.advance);
        if floor >= start {
            0
        } else {
            start.saturating_add(SILERO_TIMING.context)
        }
    }

    /// The transcript of `utterance`, ready for the gate: the gate's decision;
    /// for a dispatch or a notice, where the table says the utterance's
    /// stream's clock is still in the utterance's epoch, its level asked of
    /// the room stage at `now` and said; then the decision with the
    /// transcript's text and the level to the ledger, then, for
    /// a decline, the decline to capture where the table says the
    /// utterance's stream's clock is still in the utterance's epoch, with
    /// the least frame readable at the next showing.
    pub(crate) fn transcribed(
        &mut self,
        utterance: Addressed<Utterance>,
        heard: Result<&Transcript, &Failure>,
        now: Duration,
        said: &mut impl Sink,
    ) -> Result<(), PipelineError> {
        let Address {
            stream,
            epoch,
            span,
        } = utterance.address;
        let message = Message {
            stream,
            span,
            body: utterance.body,
        };
        let decision = transcript_gate::decide(&self.gate, &message, heard);
        said.emit(Said::Gate(decision.addressed(epoch)));
        let declined = matches!(decision.body.verdict, Verdict::Decline(_));
        let level = if !declined && self.epoch_of(stream) == Some(epoch) {
            let level = self.level_of(&utterance, now)?;
            said.emit(Said::Level {
                utterance: utterance.address,
                level,
            });
            Some(level)
        } else {
            None
        };
        let mut out = Vec::new();
        self.ledger
            .decided(
                &utterance,
                decision.body,
                heard.ok().map(|t| t.text.as_str()),
                Some(self.volume.state()),
                level,
                now,
                &mut |s| out.push(s),
            )
            .map_err(PipelineError::Ledger)?;
        self.turn_said(out, said)?;
        if declined && self.epoch_of(stream) == Some(epoch) {
            let shown = self
                .shown
                .expect("an utterance of the epoch was said after a showing of it");
            let decline = Message {
                stream,
                span,
                body: Decline {
                    readable_from: self.readable_from(shown),
                },
            };
            let out = self.listening.declined(decline);
            self.capture_routed(out, said)?;
        }
        Ok(())
    }

    /// What the transcript requests said of an answer, the transcript or the
    /// failure `heard` of `utterance`, read at `now`: passed on and routed.
    /// An utterance in hand goes to capture, once the table says its
    /// stream's clock is in its epoch, as its transcript in hand under its
    /// stream and span; what capture says is routed, and the utterance its
    /// settling makes ready is decided on after the last of it. An utterance
    /// ready is decided on with `heard` and `now`.
    pub(crate) fn answered(
        &mut self,
        out: Vec<transcript_requests::Said>,
        heard: Result<&Transcript, &Failure>,
        now: Duration,
        said: &mut impl Sink,
    ) -> Result<(), PipelineError> {
        for r in out {
            match r {
                transcript_requests::Said::InHand(utterance) => {
                    said.emit(Said::Requests(r));
                    let Address {
                        stream,
                        epoch,
                        span,
                    } = utterance.address;
                    assert_eq!(
                        self.epoch_of(stream),
                        Some(epoch),
                        "a window does not outlive its epoch, so an unsettled utterance is of \
                         the current one"
                    );
                    let out = self
                        .listening
                        .transcribed(Message {
                            stream,
                            span,
                            body: Transcribed,
                        })
                        .map_err(PipelineError::Capture)?;
                    let ready = self
                        .capture_said(out, None, said)?
                        .expect("a transcript in hand settles its utterance ready");
                    self.transcribed(ready, heard, now, said)?;
                }
                transcript_requests::Said::Ready(utterance) => {
                    said.emit(Said::Requests(r));
                    self.transcribed(utterance, heard, now, said)?;
                }
                transcript_requests::Said::Unanswered(_) | transcript_requests::Said::Stale(_) => {
                    said.emit(Said::Requests(r));
                }
                transcript_requests::Said::Ask(_) | transcript_requests::Said::Forgo(_) => {
                    unreachable!("an answer asks for no transcript and forgoes no request")
                }
            }
        }
        Ok(())
    }

    /// A listen request of `owner`'s, a turn's as the ledger states it for
    /// glue or an announcement's as the announcements state it, placed alike:
    /// from `after`'s end where the table says `after`'s stream and `stream`
    /// share a clock, `after`'s epoch is the one that clock is in, and the
    /// beams' ring can still be read from there at the next showing;
    /// otherwise at `stream`'s position, the end of the ring at the last
    /// showing, an empty span there. With no showing in the epoch,
    /// [`Said::Unplaced`] naming `owner`.
    #[allow(clippy::too_many_arguments)]
    fn place(
        &mut self,
        owner: Owner,
        stream: StreamKey,
        channel: usize,
        direction: Direction,
        route: &str,
        after: Option<Address>,
        said: &mut impl Sink,
    ) -> Result<(), PipelineError> {
        let Some(shown) = self.shown else {
            said.emit(Said::Unplaced { owner });
            return Ok(());
        };
        let current = self.epoch_of(stream);
        let readable_from = self.readable_from(shown);
        let at = after
            .filter(|after| {
                self.clocks.shared(&[after.stream, stream]).is_ok()
                    && Some(after.epoch) == current
                    && after.span.end() >= readable_from
            })
            .map_or(shown.end(), |after| after.span.end());
        let request = Message {
            stream,
            span: Span::new(at, at).expect("an empty span"),
            body: Listen {
                channel,
                direction,
                route,
            },
        };
        let out = self
            .listening
            .listen(request)
            .map_err(PipelineError::Capture)?;
        self.capture_routed(out, said)?;
        Ok(())
    }
}

/// Holds that a call of capture's other than a transcript's made no
/// utterance ready: a settling makes one ready only of a transcript in hand,
/// which is in hand only inside its answer's call.
fn unready(ready: Option<Addressed<Utterance>>) {
    assert!(
        ready.is_none(),
        "only a transcript in hand settles an utterance ready"
    );
}

/// The policy's messages, in `epoch`, passed on: each request ruled on by
/// the arbiter for `source`, the ruling passed on, and each grant handed to
/// `turn`.
fn decided<'p>(
    turn: &mut Turn,
    arbiter: OneSource,
    source: SourceId,
    epoch: EpochId,
    out: Vec<wake_policy::Said<'p>>,
    said: &mut impl Sink,
) -> Result<(), PipelineError> {
    for s in out {
        said.emit(Said::Policy { epoch, said: s });
        if let wake_policy::Said::Request(request) = s {
            let mut rulings: Vec<Ruling<'p>> = Vec::new();
            arbiter.request(
                Sourced {
                    source,
                    request: request.addressed(epoch),
                },
                &mut |r| rulings.push(r),
            );
            for ruling in rulings {
                said.emit(Said::Ruling(ruling));
                if let Ruling::Granted(granted) = ruling {
                    turn.granted(granted, said)?;
                }
            }
        }
    }
    Ok(())
}

/// The pipeline's stages behind the front end inside one call of the front
/// end's: shown the rings wherever frames were written, and told what the
/// front end says, in the fixed order. The first failure is kept and nothing
/// is done after it.
pub(crate) struct Showing<'s, S: Sink> {
    pub(crate) scoring: &'s mut Scoring,
    pub(crate) deciding: &'s mut Deciding,
    pub(crate) turn: &'s mut Turn,
    pub(crate) said: &'s mut S,
    pub(crate) failed: Option<PipelineError>,
}

impl<S: Sink> Showing<'_, S> {
    /// One showing of the rings, in order: the floor set when there is none;
    /// the beams scored, each claim to the policy; the policy's bound; a
    /// watch started or ended as Barge asks; an open window or a watch read,
    /// an utterance it says lent there; the one microphone scored; the room's
    /// microphone metered.
    fn show(&mut self, rings: Rings<'_>) -> Result<(), PipelineError> {
        let beams: &dyn FrameSource<f32> = rings.beams;
        self.turn.listening.shown(beams.held());
        self.turn.shown = Some(beams.held());
        self.score_beams(beams)?;
        self.read(beams)?;
        let said = &mut *self.said;
        self.scoring
            .score(
                rings.captured_mics,
                &mut |s: wake_scoring_pipeline::Said<'_>| said.emit(Said::Wake(s)),
            )
            .map_err(PipelineError::Scoring)?;
        self.meter(rings.captured_mics)
    }

    /// The room's microphone metered from where the meter reads next, or the
    /// ring's start at the epoch's first showing, to the ring's end, each
    /// block to the room stage.
    fn meter(&mut self, mics: &dyn FrameSource<f32>) -> Result<(), PipelineError> {
        let held = mics.held();
        let from = self.turn.metered.unwrap_or(held.start());
        if from < held.start() || from > held.end() {
            return Err(PipelineError::Unmetered { frame: from, held });
        }
        let span = Span::new(from, held.end()).expect("from is within what is held");
        let Turn { meter, room, .. } = &mut *self.turn;
        let mut refused = None;
        meter
            .process(mics, span, &mut |block| read(room, block, &mut refused))
            .map_err(PipelineError::Meter)?;
        if let Some(error) = refused {
            return Err(PipelineError::Room(error));
        }
        self.turn.metered = Some(held.end());
        Ok(())
    }

    /// The beams scored, each claim handed to the policy as it is said, then
    /// the policy told its bound: the ring's end less the wake scorer's lag.
    fn score_beams(&mut self, beams: &dyn FrameSource<f32>) -> Result<(), PipelineError> {
        let Self {
            scoring,
            deciding,
            turn,
            said,
            ..
        } = self;
        let words = policies(&deciding.words);
        let policy = policy(&words, deciding.saying_frames, deciding.own_playback);
        let epoch = turn
            .epoch_of(turn.beams)
            .expect("a showing is of an epoch stated");
        let (arbiter, source) = (deciding.arbiter, deciding.source);
        let pending = &mut deciding.pending;
        let mut failed = None;
        scoring
            .score(beams, &mut |s: wake_scoring_pipeline::Said<'_>| {
                if failed.is_some() {
                    return;
                }
                let claim = match &s {
                    wake_scoring_pipeline::Said::Claim(c) => Some(Message {
                        stream: c.address.stream,
                        span: c.address.span,
                        body: c.body,
                    }),
                    _ => None,
                };
                said.emit(Said::Wake(s));
                if let Some(claim) = claim {
                    let mut out = Vec::new();
                    let decided = pending
                        .claim(policy, claim, &mut |p| out.push(p))
                        .map_err(PipelineError::Policy)
                        .and_then(|()| decided(turn, arbiter, source, epoch, out, &mut **said));
                    if let Err(error) = decided {
                        failed = Some(error);
                    }
                }
            })
            .map_err(PipelineError::Scoring)?;
        if let Some(error) = failed {
            return Err(error);
        }
        let bound = beams.held().end().saturating_sub(scoring.timing().lag);
        let mut out = Vec::new();
        pending
            .heard_through(policy, bound, &mut |p| out.push(p))
            .map_err(PipelineError::Policy)?;
        decided(turn, arbiter, source, epoch, out, &mut **said)
    }

    /// A watch started or ended as Barge asks; then, while a window is open
    /// or a watch is on, its channel read and scored, each probability
    /// passed on and handed to capture for a window and to Barge for a
    /// watch; those after the window closes, or after the watch ends, in the
    /// call dropped unsaid.
    fn read(&mut self, beams: &dyn FrameSource<f32>) -> Result<(), PipelineError> {
        let turn = &mut *self.turn;
        let said = &mut *self.said;
        turn.watch(beams.held())?;
        let watch = turn.listening.watching().is_some();
        let Some(scored) = turn.listening.score(beams)? else {
            return Ok(());
        };
        let epoch = turn
            .epoch_of(beams.stream())
            .expect("a showing is of an epoch stated");
        if let Some(clipped) = scored.clipped {
            said.emit(Said::SpeechClipped(clipped.addressed(epoch)));
        }
        for probability in scored.probabilities {
            let on = if watch {
                turn.listening.watching().is_some()
            } else {
                turn.listening.reading()
            };
            if !on {
                break;
            }
            let addressed = probability.addressed(epoch);
            said.emit(Said::Speech {
                channel: scored.channel,
                probability: addressed,
            });
            if watch {
                turn.watched(&addressed, said)?;
                continue;
            }
            let out = turn
                .listening
                .probability(probability)
                .map_err(PipelineError::Capture)?;
            let ready = turn.capture_said(out, Some(beams), said)?;
            unready(ready);
        }
        scored
            .failed
            .map_or(Ok(()), |e| Err(PipelineError::Speech(e)))
    }

    /// What the front end said: passed on; a reference block to the ledger,
    /// the announcements, the policy, capture, Barge and the room stage; a
    /// discontinuity, unless the end of an epoch, to the scoring for both
    /// scored streams, then any to the policy, to capture, which ends a
    /// watch, the floor, Barge, the ledger, the announcements, the meter,
    /// whose block cut short goes to the room stage, and the room stage. The meter reads
    /// next from the discontinuity's end.
    fn front_said(&mut self, s: FrontSaid) -> Result<(), PipelineError> {
        self.said.emit(Said::Front(s));
        match s {
            FrontSaid::Observation(_) => Ok(()),
            FrontSaid::Reference(block) => self.reference(&block),
            FrontSaid::Discontinuity(discontinuity) => {
                let span = discontinuity.address.span;
                if discontinuity.body.cause != Cause::EpochEnded {
                    let said = &mut *self.said;
                    for stream in [self.turn.beams, self.turn.captured] {
                        self.scoring
                            .discontinuity(stream, span, &mut |w: wake_scoring_pipeline::Said<
                                '_,
                            >| {
                                said.emit(Said::Wake(w))
                            })
                            .map_err(PipelineError::Scoring)?;
                    }
                }
                let Self {
                    deciding,
                    turn,
                    said,
                    ..
                } = self;
                let words = policies(&deciding.words);
                let policy = policy(&words, deciding.saying_frames, deciding.own_playback);
                let mut out = Vec::new();
                deciding
                    .pending
                    .discontinuity(policy, &mut |p| out.push(p))
                    .map_err(PipelineError::Policy)?;
                decided(
                    turn,
                    deciding.arbiter,
                    deciding.source,
                    discontinuity.address.epoch,
                    out,
                    &mut **said,
                )?;
                // What this says belongs to the side before it, so the floor
                // moves only once capture's messages are routed.
                let out = turn.listening.discontinuity();
                turn.capture_routed(out, &mut **said)?;
                turn.listening.moved_floor(span.end());
                turn.barge.lost();
                turn.ledger.reference_lost();
                turn.announcements.reference_lost();
                let Turn { meter, room, .. } = &mut **turn;
                let mut refused = None;
                meter.lost(&mut |block| read(room, block, &mut refused));
                if let Some(error) = refused {
                    return Err(PipelineError::Room(error));
                }
                room.discontinuity();
                turn.metered = Some(span.end());
                Ok(())
            }
        }
    }

    /// One block of the reference to the ledger; then under its full address
    /// to the announcements, with the device as read once what the ledger
    /// said is routed; then, where the table says the block's stream and the
    /// beams' share a clock, whether it was active to the policy, to capture,
    /// to Barge and to the room stage, under the block's stream and span. The block is
    /// of the epoch that clock is in: the one cut short at an epoch's end is
    /// said before the new epoch is stated.
    fn reference(&mut self, block: &Addressed<Block>) -> Result<(), PipelineError> {
        let mut out = Vec::new();
        self.turn.ledger.reference(block, &mut |s| out.push(s));
        self.turn.turn_said(out, &mut *self.said)?;
        let engaged = self.turn.engaged();
        let mut out = Vec::new();
        self.turn
            .announcements
            .reference(block.address, block.body.active, engaged, &mut |s| {
                out.push(s)
            });
        self.turn.announced(out, &mut *self.said)?;
        let Address {
            stream,
            epoch,
            span,
        } = block.address;
        let turn = &mut *self.turn;
        turn.clocks
            .shared(&[stream, turn.beams])
            .map_err(PipelineError::Clock)?;
        assert_eq!(
            turn.epoch_of(stream),
            Some(epoch),
            "a reference block is of the epoch its clock is in"
        );
        let playing = Message {
            stream,
            span,
            body: Playing {
                active: block.body.active,
            },
        };
        let deciding = &mut *self.deciding;
        let words = policies(&deciding.words);
        deciding
            .pending
            .playback(
                policy(&words, deciding.saying_frames, deciding.own_playback),
                playing,
            )
            .map_err(PipelineError::Policy)?;
        turn.listening
            .playback(playing)
            .map_err(PipelineError::Capture)?;
        turn.barge
            .playback(playing)
            .map_err(PipelineError::BargePlayback)?;
        turn.room.playing(playing).map_err(PipelineError::Room)
    }
}

/// One block of the meter's to `room` as a reading, under the block's stream
/// and span; the first refusal kept in `refused`, and nothing handed after
/// it.
fn read(room: &mut Room, block: Message<Block>, refused: &mut Option<RoomError>) {
    if refused.is_some() {
        return;
    }
    let reading = Message {
        stream: block.stream,
        span: block.span,
        body: Reading {
            mean_square: block.body.mean_square,
        },
    };
    if let Err(error) = room.reading(reading) {
        *refused = Some(error);
    }
}

impl<S: Sink> MessageSink<FrontSaid> for Showing<'_, S> {
    fn emit(&mut self, s: FrontSaid) {
        if self.failed.is_some() {
            return;
        }
        if let Err(error) = self.front_said(s) {
            self.failed = Some(error);
        }
    }
}

impl<S: Sink> Tap for Showing<'_, S> {
    fn wrote(&mut self, rings: Rings<'_>) {
        if self.failed.is_some() {
            return;
        }
        if let Err(error) = self.show(rings) {
            self.failed = Some(error);
        }
    }
}
