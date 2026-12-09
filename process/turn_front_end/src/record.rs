//! The writer of the turn's record.

use std::io::Write;

use brenn_stage::Addressed;
use event_lines::Lines;
use turn_lines::{Checkpoint, Detail, InvalidStarted, Placed, Started, Unread};
use turn_pipeline::{Input, Said, Stamp, Unreadable};
use wake_scoring_pipeline::Clipped;

/// The turn's record: a header, then every message a turn pipeline says, one
/// line each, in the order said.
///
/// | Said | Line | Under [`Detail::Decisions`] |
/// |---|---|---|
/// | `Front(Observation)` | `front_end_observation` | left out |
/// | `Front(Reference)` | `front_end_reference` | left out |
/// | `Front(Discontinuity)` | `front_end_discontinuity` | written |
/// | `Wake(Score)` | `wake_score` | left out |
/// | `Wake(Claim, Crossing, Clipped, Reset)` | `wake_claim`, `wake_crossing`, `wake_clipped`, `wake_reset` | written |
/// | `Policy` | `wake_request`, `wake_dropped` | written |
/// | `Ruling` | `wake_grant`, `wake_refusal` | written |
/// | `Barge` | `barge_cut`, `barge_spared` | written |
/// | `BargeMark` | `barge_mark_set`, `barge_mark_refused` | written |
/// | `Cut` | `cut_asked` | written |
/// | `Speech` | `speech_probability` | left out |
/// | `SpeechClipped` | `speech_clipped` | written |
/// | `Capture` | the eight listening lines | written |
/// | `Gate` | `transcript_gate` | written |
/// | `Link` | the `brenn_*` lines | written |
/// | `Turn` | `turn_nudge` … `turn_reply_dropped` | written |
/// | `Announcements` | `announcement_taken` … `announcement_ended` | written |
/// | `Level` | `turn_level` | written |
/// | `AnnouncementLevel` | `announcement_level` | written |
/// | `Volume` | `turn_volume_set`, `turn_volume_refused`, `turn_volume_stale` | written |
/// | `Say` | `turn_gain` | written |
/// | `Requests` | `transcript_ask`, `transcript_forgone`, `transcript_unanswered`, `transcript_stale`, `transcript_in_hand`, `transcript_dropped`, `transcript_ready` | written |
/// | `Transcribe` | `transcribe_asked` | written |
/// | `Forgo` | `transcribe_forgo_asked` | written |
/// | `Subscribe` | `subscribe_asked` | written |
/// | `Publish` | `publish_asked` | written |
/// | `Unread` | `turn_utterance_unread` | written |
/// | `Unplaced` | `turn_unplaced` | written |
/// | `Outside` | `turn_input` | written |
///
/// [`Record::checkpoint`] writes `turn_checkpoint`, a line of the live glue's
/// and no message of the pipeline's.
///
/// `front_end_discontinuity` is written under every detail, and a replay
/// rests on it: an outside input's place is its stamp's index and the number
/// of `front_end_discontinuity` lines before its line in the record.
///
/// **Clocks.** Every line about frames is written under the full address it
/// was said under; a `Policy` or `Capture` message, which carries a stream
/// and span beside its epoch, under the address the two make. An outside
/// input is written with its stamp: an index of the capture's clock in its
/// epoch, or none before the epoch's first capture call, and the reading of
/// the host's clock it was handed with. A record assumes the messages of one
/// call after another are said into it in order, all in the epoch its header
/// names.
pub struct Record<F: Write> {
    lines: Lines<F>,
    detail: Detail,
}

impl<F: Write> Record<F> {
    /// A record on `lines`, its header `started` written as its first line.
    /// A header that [`turn_lines::read`] would refuse is refused, and
    /// nothing is written.
    pub fn start(mut lines: Lines<F>, started: &Started) -> Result<Record<F>, InvalidStarted> {
        turn_lines::started(&mut lines, started)?;
        Ok(Record {
            lines,
            detail: started.detail,
        })
    }

    /// One message, as its line, or nothing where the record's detail
    /// leaves it out.
    pub fn said(&mut self, said: &Said<'_>) {
        let lines = &mut self.lines;
        let everything = self.detail == Detail::Everything;
        match said {
            Said::Front(s) => aec_beams_front_end::said_line(
                lines,
                if everything {
                    front_end_lines::Detail::Messages
                } else {
                    front_end_lines::Detail::Summary
                },
                s,
            ),
            Said::Wake(s) => {
                if everything || !matches!(s, wake_scoring_pipeline::Said::Score(_)) {
                    wake_scoring_front_end::said_line(lines, *s);
                }
            }
            Said::Policy { epoch, said } => match *said {
                wake_policy::Said::Request(r) => wake_lines::request(lines, &r.addressed(*epoch)),
                wake_policy::Said::Dropped(d) => wake_lines::dropped(lines, &d.addressed(*epoch)),
            },
            Said::Ruling(r) => wake_lines::ruling(lines, r),
            Said::Barge(s) => turn_lines::barge(lines, s),
            Said::BargeMark(s) => turn_lines::barge_mark(lines, s),
            Said::Cut { owner } => turn_lines::cut_asked(lines, owner),
            Said::Speech {
                channel,
                probability,
            } => {
                if everything {
                    wake_lines::speech_probability(lines, *channel, probability);
                }
            }
            Said::SpeechClipped(Addressed {
                address,
                body: Clipped { channel, samples },
            }) => wake_lines::speech_clipped(
                lines,
                &Addressed {
                    address: *address,
                    body: wake_lines::Clipped {
                        channel: *channel,
                        samples: *samples,
                    },
                },
            ),
            Said::Capture { epoch, said } => wake_lines::listened(lines, *epoch, said),
            Said::Gate(d) => wake_lines::transcript_gate(lines, d),
            Said::Turn(s) => turn_lines::ledger(lines, s),
            Said::Announcements(s) => turn_lines::announcements(lines, s),
            Said::Level { utterance, level } => turn_lines::level(lines, utterance, level),
            Said::AnnouncementLevel {
                announcement,
                level,
            } => turn_lines::announcement_level(lines, *announcement, level),
            Said::Volume(s) => turn_lines::volume(lines, s),
            Said::Say {
                owner, said, gain, ..
            } => turn_lines::gain(lines, owner, *said, gain),
            Said::Link(s) => brain_lines::emit(lines, s),
            Said::Transcribe {
                utterance,
                frames: _,
                gain,
                rate_hz,
                hint,
            } => turn_lines::transcribe_asked(
                lines,
                utterance,
                *gain,
                *rate_hz,
                hint.map(|h| h.word),
            ),
            Said::Requests(s) => turn_lines::requests(lines, s),
            Said::Forgo { utterance } => turn_lines::forgo_asked(lines, utterance),
            Said::Subscribe(hold) => turn_lines::subscribe_asked(lines, hold),
            Said::Publish { publish, purpose } => {
                turn_lines::publish_asked(lines, publish, purpose)
            }
            Said::Unread { utterance, why } => {
                turn_lines::utterance_unread(lines, utterance, unread(*why))
            }
            Said::Unplaced { owner } => turn_lines::unplaced(lines, owner),
            Said::Outside { stamp, input } => {
                turn_lines::input(lines, &placed(stamp), &owned(*input))
            }
        }
    }

    /// `turn_checkpoint`, under every detail: `checkpoint` states this
    /// record's header, which [`Record::start`] took, so it is not refused.
    pub fn checkpoint(&mut self, checkpoint: &Checkpoint) {
        turn_lines::checkpoint(&mut self.lines, checkpoint)
            .expect("the record's own header was taken at its start");
    }

    /// The text of the error the first failed write to the record's lines
    /// met, or `None` while none has failed. No line after it was written.
    pub fn failure(&self) -> Option<&str> {
        self.lines.failure()
    }
}

/// The plain form of `stamp`.
fn placed(stamp: &Stamp) -> Placed {
    let Stamp { at, now } = *stamp;
    Placed { at, now }
}

/// The plain form of `why`.
fn unread(why: Unreadable) -> Unread {
    match why {
        Unreadable::BeforeFloor => Unread::BeforeFloor,
        Unreadable::NotHeld => Unread::NotHeld,
    }
}

/// `input`, owned.
fn owned(input: Input<'_>) -> turn_lines::Input {
    match input {
        Input::Transcript { utterance, heard } => turn_lines::Input::Transcript {
            utterance: *utterance,
            heard: heard.cloned().map_err(Clone::clone),
        },
        Input::BusEvent(event) => turn_lines::Input::BusEvent(event.clone()),
        Input::BusEnded(end) => turn_lines::Input::BusEnded(end.clone()),
        Input::Subscribed { channel, answer } => turn_lines::Input::Subscribed {
            channel: channel.to_owned(),
            answer: answer.clone(),
        },
        Input::Published { purpose, outcome } => turn_lines::Input::Published {
            purpose: purpose.clone(),
            outcome: outcome.clone(),
        },
        Input::Voice { owner, voice } => turn_lines::Input::Voice {
            owner: owner.clone(),
            voice,
        },
        Input::Time => turn_lines::Input::Time,
    }
}

/// `input`, borrowed: the [`Input`] it is the owned form of.
pub(crate) fn borrowed(input: &turn_lines::Input) -> Input<'_> {
    match input {
        turn_lines::Input::Transcript { utterance, heard } => Input::Transcript {
            utterance,
            heard: heard.as_ref(),
        },
        turn_lines::Input::BusEvent(event) => Input::BusEvent(event),
        turn_lines::Input::BusEnded(end) => Input::BusEnded(end),
        turn_lines::Input::Subscribed { channel, answer } => Input::Subscribed { channel, answer },
        turn_lines::Input::Published { purpose, outcome } => Input::Published { purpose, outcome },
        turn_lines::Input::Voice { owner, voice } => Input::Voice {
            owner,
            voice: *voice,
        },
        turn_lines::Input::Time => Input::Time,
    }
}
