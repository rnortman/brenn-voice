//! The consumer that runs a turn pipeline behind a live capture.

use std::io::Write;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::time::Duration;

use alert_policy::{Published, Trouble};
use block_relay::{Consumer, Handed};
use brain_link::{Action, Notice};
use brenn_stage::EpochId;
use bus::CallFailure;
use event_lines::Lines;
use reply_playback::Gain;
use state_series::Name;
use turn_lines::{Checkpoint, Started};
use turn_pipeline::{Input, Pipeline, PipelineError, Said};
use wake_scoring_pipeline::channel_to_s16;

use crate::Record;
use crate::checkpoint::Checkpointer;
use crate::record::borrowed;
use crate::serve::Asks;

/// A turn pipeline behind a capture, run on the relay's thread: its record,
/// its inbox of outside inputs, where its requests go, and the clock its
/// inputs are stamped with.
///
/// It keeps the live glue's rules (the crate's documentation): the record
/// is started, then the pipeline told its epoch; before each capture call
/// every input waiting in the inbox is handed, each with a fresh reading,
/// then one [`turn_pipeline::Input::Time`]; every message is written to the
/// record in the order said, and a request among them is then sent to its
/// worker: a transcription with the utterance's span converted at its gain,
/// a subscribe or a publish to the bus's calls, a `Say` to the synthesiser,
/// a `Cut` to the reply player with its marker behind the turn's `Say`s.
///
/// At the top of each capture call, before the inbox is handed, a checkpoint
/// is taken where the capture stands at an index the item about to be
/// handed starts at, that index is at or past the next one due, and the
/// [`Checkpointer`]'s buffer is in hand. The first is due `every_frames`
/// after the first index handed, each later one `every_frames` after the
/// last taken; one that finds the buffer away waits for the first later call
/// that finds it in hand. Taking one: the pipeline saved into the buffer;
/// `turn_checkpoint` written to the record with the place, the next name and
/// the saved length; the name and the buffer handed to the writer. A save
/// longer than half the checkpoints' budget is not taken: no line is
/// written, nothing is handed, [`crate::CheckpointEvent::Failed`] states the
/// two lengths under the name it would have had, which the next one takes,
/// and the next is due an interval later. So every file the series is
/// handed is at most half its budget, and a write never deletes the newest
/// whole checkpoint to make room.
///
/// A refusal of the pipeline's, its save's among them, a record that can no
/// longer be written, and a worker's thread that has ended each end the
/// consumer with the reason. `spent` does nothing: the relay states its own
/// counts.
///
/// Each message that is a trouble of the process, a transcription's failure
/// or the bus's loss, attachment or end, is sent as a [`Trouble`] after it is
/// written. An ending of the consumer's is only returned: the relay holds it
/// as its end, and whoever runs the relay reports it. Nothing is judged
/// here, and a trouble whose receiver is gone is dropped.
///
/// **Clocks.** Every frame index is the capture's clock's, in the epoch
/// [`Live::start`] was told; the record is of that one epoch. `now` is read
/// once for each input handed, when it is handed and not when it arrived,
/// and that reading is the input's stamp; `Live` assumes every reading is of
/// one monotonic clock from one origin, none before the last, and compares
/// none with a frame index. A break or a loss is the pipeline's to state
/// from the item handed. A checkpoint's `at_frame` is the capture's index the
/// call handed next starts at, and the interval is frames of that clock; its
/// `discontinuities` is the count of `front_end_discontinuity` messages the
/// pipeline said before it, on no clock.
pub struct Live<F: Write, N> {
    pipeline: Pipeline,
    record: Record<F>,
    inbox: Receiver<turn_lines::Input>,
    asks: Asks,
    troubles: Sender<Trouble>,
    now: N,
    checkpoints: Checkpoints,
    /// The `front_end_discontinuity` messages said so far.
    discontinuities: u64,
}

/// Where a [`Live`]'s checkpoints stand.
struct Checkpoints {
    checkpointer: Checkpointer,
    /// The record's header, restated on each checkpoint's line.
    started: Started,
    /// The name the next checkpoint taken is written under.
    next: Name,
    every_frames: u64,
    /// The index the next checkpoint is due at; `None` before the first
    /// item handed.
    due: Option<u64>,
}

impl<F, N> Live<F, N>
where
    F: Write + Send + 'static,
    N: FnMut() -> Duration + Send + 'static,
{
    /// Starts the record on `lines` with `started`, then tells `pipeline`
    /// `epoch` with the record as its sink. Checkpoints are taken every
    /// `every_frames`, above zero, through `checkpointer`, the first under
    /// the name `first`. `Err` where the header is refused, with nothing
    /// written, and where the pipeline refuses the epoch, the record failed
    /// or a request cannot be sent. The troubles of the messages said go to
    /// `troubles`.
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        mut pipeline: Pipeline,
        epoch: EpochId,
        lines: Lines<F>,
        started: &Started,
        inbox: Receiver<turn_lines::Input>,
        mut asks: Asks,
        troubles: Sender<Trouble>,
        now: N,
        checkpointer: Checkpointer,
        first: Name,
        every_frames: u64,
    ) -> Result<Self, String> {
        let mut record =
            Record::start(lines, started).map_err(|e| format!("the turn record's header: {e}"))?;
        let mut lost = None;
        let mut discontinuities = 0;
        let told = pipeline.epoch_began(
            epoch,
            &mut sink(
                &mut record,
                &mut asks,
                &troubles,
                &mut lost,
                &mut discontinuities,
            ),
        );
        let live = Live {
            pipeline,
            record,
            inbox,
            asks,
            troubles,
            now,
            checkpoints: Checkpoints {
                checkpointer,
                started: started.clone(),
                next: first,
                every_frames,
                due: None,
            },
            discontinuities,
        };
        live.ended(
            told.map_err(|e| format!("the turn pipeline refused the epoch: {e}")),
            lost,
        )?;
        Ok(live)
    }

    /// Every input waiting in the inbox, each with a fresh reading. Stops at
    /// the first failure.
    fn hand_inbox(&mut self) -> Result<(), String> {
        loop {
            let input = match self.inbox.try_recv() {
                Ok(input) => input,
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => return Ok(()),
            };
            self.hand(&input)?;
        }
    }

    /// A checkpoint where one is due, the inbox, a reading, then `handed`,
    /// for [`Consumer::handed`].
    fn hand_handed(&mut self, handed: Handed<'_>) -> Result<(), String> {
        let starts = match &handed {
            Handed::Block(block) => block.first_frame(),
            Handed::Gap(gap) => gap.at_frame,
            Handed::Dropped(span, _) => span.start(),
        };
        self.checkpoint(starts)?;
        self.hand_inbox()?;
        self.hand(&turn_lines::Input::Time)?;
        match handed {
            Handed::Block(block) => self.call(|p, mut said| p.block(&block, &mut said)),
            Handed::Gap(gap) => self.call(|p, mut said| p.gap(&gap, &mut said)),
            Handed::Dropped(span, cause) => {
                self.call(|p, mut said| p.dropped(span, cause, &mut said))
            }
        }
    }

    /// A checkpoint taken before the call whose item starts at `starts`,
    /// where one is due and the buffer is in hand.
    fn checkpoint(&mut self, starts: u64) -> Result<(), String> {
        let c = &mut self.checkpoints;
        let Some(due) = c.due else {
            c.due = Some(starts.saturating_add(c.every_frames));
            return Ok(());
        };
        if self.pipeline.front().expected() != Some(starts) || starts < due {
            return Ok(());
        }
        let Some(mut buffer) = c.checkpointer.take() else {
            return Ok(());
        };
        self.pipeline
            .save(&mut buffer)
            .map_err(|e| format!("the turn pipeline refused to save: {e}"))?;
        c.due = Some(starts.saturating_add(c.every_frames));
        let file = c.next.to_string();
        let state_bytes = buffer.len() as u64;
        let half = c.checkpointer.budget_bytes() / 2;
        if state_bytes > half {
            c.checkpointer.keep(buffer);
            c.checkpointer.failed(
                &file,
                &format!(
                    "the saved state is {state_bytes} bytes, more than half the checkpoints' \
                     budget, {half}"
                ),
            );
            return Ok(());
        }
        let following = c
            .next
            .next()
            .ok_or("the checkpoints' sequence numbers are spent")?;
        let name = std::mem::replace(&mut c.next, following);
        self.record.checkpoint(&Checkpoint {
            started: c.started.clone(),
            seq: name.seq(),
            file,
            at_frame: starts,
            discontinuities: self.discontinuities,
            state_bytes,
        });
        c.checkpointer.write(name, buffer);
        self.ended(Ok(()), None)
    }

    /// One outside input with a fresh reading.
    fn hand(&mut self, input: &turn_lines::Input) -> Result<(), String> {
        let now = (self.now)();
        self.call(|pipeline, mut said| pipeline.take(borrowed(input), now, &mut said))
    }

    /// One call of the pipeline's with the record and the workers as its
    /// sink, then the checks every call is followed by.
    fn call(
        &mut self,
        f: impl FnOnce(&mut Pipeline, &mut dyn FnMut(Said<'_>)) -> Result<(), PipelineError>,
    ) -> Result<(), String> {
        let mut lost = None;
        let Live {
            pipeline,
            record,
            asks,
            troubles,
            discontinuities,
            ..
        } = self;
        let done = f(
            pipeline,
            &mut sink(record, asks, troubles, &mut lost, discontinuities),
        );
        self.ended(
            done.map_err(|e| format!("the turn pipeline refused: {e}")),
            lost,
        )
    }

    /// What ends the consumer after a call: the call's refusal, a worker's
    /// thread found ended, or the record failed, in that order. A record
    /// that failed is stated with the error its write met.
    fn ended(&self, done: Result<(), String>, lost: Option<String>) -> Result<(), String> {
        done?;
        if let Some(lost) = lost {
            return Err(lost);
        }
        if let Some(error) = self.record.failure() {
            return Err(format!("a write to the turn record failed: {error}"));
        }
        Ok(())
    }
}

/// The trouble `said` states, if it is one: a transcription's failure; the
/// bus's loss, attachment or end; a publish to the brain that failed, a
/// subscription not held, or a channel the bus named that no route holds.
fn trouble(said: &Said<'_>) -> Option<Trouble> {
    use brain_link::Said as Link;
    let published = |what, channel: &str, failure: &CallFailure| Trouble::BrainPublish {
        what,
        channel: channel.to_owned(),
        detail: failure.to_string(),
        may_have_landed: failure.may_have_landed(),
    };
    match said {
        Said::Outside {
            input: Input::Transcript { heard: Err(f), .. },
            ..
        } => Some(Trouble::Transcription((*f).clone())),
        Said::Link(link) => match link {
            Link::Detached { detail } => Some(Trouble::BusDetached {
                detail: detail.clone(),
            }),
            Link::Attached(_) => Some(Trouble::BusAttached),
            Link::Ended(end) => Some(Trouble::BusEnded(end.clone())),
            Link::SendFailed {
                channel, failure, ..
            } => Some(published(Published::Utterance, channel, failure)),
            Link::NoticeFailed {
                channel,
                notice,
                failure,
                ..
            } => Some(published(
                match notice {
                    Notice::Wake => Published::Wake,
                    Notice::Interruption => Published::Interruption,
                    Notice::Dropped => Published::Dropped,
                    Notice::Missed => Published::Missed,
                },
                channel,
                failure,
            )),
            Link::CommandFailed {
                channel, failure, ..
            } => Some(published(Published::Command, channel, failure)),
            Link::ContractRefused {
                channel, failure, ..
            } => Some(published(Published::Contract, channel, failure)),
            Link::RestartedRefused {
                channel, failure, ..
            } => Some(published(Published::Restarted, channel, failure)),
            Link::NotListening {
                channel, failure, ..
            } => Some(Trouble::BrainSubscription {
                channel: channel.clone(),
                detail: failure.as_ref().map_or_else(
                    || "the bus answered it unavailable or dropped it".to_owned(),
                    ToString::to_string,
                ),
            }),
            Link::UnknownChannel { channel } => Some(Trouble::BrainUnknownChannel {
                channel: channel.clone(),
            }),
            // Not errors: what became of a message from the brain or of a
            // publish that went out, which the record and the link carry.
            Link::Listening { .. }
            | Link::Reply { .. }
            | Link::Announcement { .. }
            | Link::Refused { .. }
            | Link::Missed { .. }
            | Link::Dropped { .. }
            | Link::Sent { .. }
            | Link::ContractPublished { .. }
            | Link::RestartedPublished { .. } => None,
        },
        _ => None,
    }
}

/// The sink of one call: a front-end discontinuity counted in
/// `discontinuities`, each message written to `record`, its trouble sent to
/// `troubles`, then sent to its worker if it is a request. The first worker
/// found ended is kept in `lost`, and nothing more is sent to a worker after
/// it.
fn sink<'r, F: Write>(
    record: &'r mut Record<F>,
    asks: &'r mut Asks,
    troubles: &'r Sender<Trouble>,
    lost: &'r mut Option<String>,
    discontinuities: &'r mut u64,
) -> impl FnMut(Said<'_>) + 'r {
    move |said: Said<'_>| {
        if matches!(
            said,
            Said::Front(aec_beams_pipeline::Said::Discontinuity(_))
        ) {
            *discontinuities += 1;
        }
        record.said(&said);
        if let Some(trouble) = trouble(&said) {
            let _ = troubles.send(trouble);
        }
        if lost.is_some() {
            return;
        }
        let sent = match said {
            Said::Transcribe {
                utterance,
                frames,
                gain,
                rate_hz,
                hint,
            } => {
                let channel = utterance.body.channel;
                let mut samples = Vec::new();
                channel_to_s16(frames, channel, utterance.address.span, gain, &mut samples)
                    .expect("the pipeline lends frames all finite, at a gain it took");
                asks.transcribe(utterance.address, samples, rate_hz, hint.map(|h| h.phrase))
            }
            Said::Subscribe(hold) => {
                asks.call(Action::Subscribe(hold));
                Ok(())
            }
            Said::Publish { publish, purpose } => {
                asks.call(Action::Publish { publish, purpose });
                Ok(())
            }
            Said::Say {
                owner,
                said,
                what,
                interruptible,
                gain,
            } => asks.say(
                owner,
                said,
                what,
                interruptible,
                Gain::from_db(gain.applied_db())
                    .expect("a resolved gain lies inside finite bounds"),
            ),
            Said::Cut { owner } => asks.cut(owner),
            Said::Forgo { utterance } => asks.forgo(utterance),
            _ => Ok(()),
        };
        if let Err(e) = sent {
            *lost = Some(e);
        }
    }
}

impl<F, N> Consumer for Live<F, N>
where
    F: Write + Send + 'static,
    N: FnMut() -> Duration + Send + 'static,
{
    type Error = String;

    /// The inbox handed, then one [`turn_pipeline::Input::Time`], then
    /// `handed` as a block, a gap or a loss.
    fn handed(&mut self, handed: Handed<'_>) -> Result<(), String> {
        self.hand_handed(handed)
    }

    fn spent(&mut self, _frames: u64, _spent_us: u64) {}

    /// The inbox handed once more; the first failure is returned and
    /// nothing is handed after it.
    fn finish(&mut self) -> Result<(), String> {
        self.hand_inbox()
    }
}

#[cfg(test)]
mod tests {
    use brenn_stage::{Address, Addressed, EpochId, Span, StreamKey};
    use bus::{End, Facts};
    use transcript::{Failure, FailureKind, Transcript};
    use transcript_gate::{Decision, Provenance, Reason, Verdict};
    use turn_pipeline::Stamp;

    use super::*;

    fn address() -> Address {
        Address {
            stream: StreamKey(1),
            epoch: EpochId(1),
            span: Span::new(0, 1_600).unwrap(),
        }
    }

    fn outside(input: Input<'_>) -> Said<'_> {
        Said::Outside {
            stamp: Stamp {
                at: None,
                now: Duration::ZERO,
            },
            input,
        }
    }

    fn refused() -> Failure {
        Failure {
            kind: FailureKind::Refused,
            detail: "HTTP 500".to_owned(),
        }
    }

    #[test]
    fn a_transcription_s_failure_is_its_trouble() {
        let address = address();
        let failure = refused();
        let said = outside(Input::Transcript {
            utterance: &address,
            heard: Err(&failure),
        });
        assert_eq!(trouble(&said), Some(Trouble::Transcription(refused())));
    }

    #[test]
    fn the_bus_s_loss_attachment_and_end_are_troubles() {
        let cases = [
            (
                brain_link::Said::Detached {
                    detail: "reset".to_owned(),
                },
                Trouble::BusDetached {
                    detail: "reset".to_owned(),
                },
            ),
            (
                brain_link::Said::Attached(Facts {
                    session: "s".to_owned(),
                    protocol: 1,
                    max_body_bytes: 1,
                    alert_granted: true,
                }),
                Trouble::BusAttached,
            ),
            (
                brain_link::Said::Ended(End::Closed),
                Trouble::BusEnded(End::Closed),
            ),
        ];
        for (said, expected) in cases {
            assert_eq!(trouble(&Said::Link(said)), Some(expected));
        }
    }

    #[test]
    fn each_publish_to_the_brain_that_failed_is_its_trouble_with_what_it_was() {
        let failure = CallFailure::NotAttached;
        let lost = CallFailure::Lost {
            detail: "reset".to_owned(),
        };
        let channel = || "pod.u".to_owned();
        let notice = |notice| brain_link::Said::NoticeFailed {
            route: "assistant".to_owned(),
            channel: channel(),
            notice,
            failure: failure.clone(),
        };
        let cases = [
            (
                brain_link::Said::SendFailed {
                    route: "assistant".to_owned(),
                    channel: channel(),
                    turn: brain_codec::TurnRef::new("t-1").unwrap(),
                    failure: lost.clone(),
                },
                Published::Utterance,
                &lost,
            ),
            (notice(Notice::Wake), Published::Wake, &failure),
            (
                notice(Notice::Interruption),
                Published::Interruption,
                &failure,
            ),
            (notice(Notice::Dropped), Published::Dropped, &failure),
            (notice(Notice::Missed), Published::Missed, &failure),
            (
                brain_link::Said::CommandFailed {
                    word: "lights".to_owned(),
                    channel: channel(),
                    failure: lost.clone(),
                },
                Published::Command,
                &lost,
            ),
            (
                brain_link::Said::ContractRefused {
                    route: "assistant".to_owned(),
                    channel: channel(),
                    failure: failure.clone(),
                },
                Published::Contract,
                &failure,
            ),
            (
                brain_link::Said::RestartedRefused {
                    route: "assistant".to_owned(),
                    channel: channel(),
                    failure: failure.clone(),
                },
                Published::Restarted,
                &failure,
            ),
        ];
        for (said, what, failure) in cases {
            assert_eq!(
                trouble(&Said::Link(said)),
                Some(Trouble::BrainPublish {
                    what,
                    channel: channel(),
                    detail: failure.to_string(),
                    may_have_landed: failure.may_have_landed(),
                })
            );
        }
        assert!(lost.may_have_landed() && !failure.may_have_landed());
    }

    #[test]
    fn a_subscription_not_held_and_an_unknown_channel_are_troubles() {
        let not_listening = |failure| {
            Said::Link(brain_link::Said::NotListening {
                route: "assistant".to_owned(),
                channel: "pod.r".to_owned(),
                retry_in: Duration::from_secs(30),
                failure,
            })
        };
        assert_eq!(
            trouble(&not_listening(Some(CallFailure::TimedOut))),
            Some(Trouble::BrainSubscription {
                channel: "pod.r".to_owned(),
                detail: "no answer within the budget".to_owned(),
            })
        );
        assert_eq!(
            trouble(&not_listening(None)),
            Some(Trouble::BrainSubscription {
                channel: "pod.r".to_owned(),
                detail: "the bus answered it unavailable or dropped it".to_owned(),
            })
        );
        assert_eq!(
            trouble(&Said::Link(brain_link::Said::UnknownChannel {
                channel: "pod.x".to_owned(),
            })),
            Some(Trouble::BrainUnknownChannel {
                channel: "pod.x".to_owned(),
            })
        );
    }

    #[test]
    fn a_heard_transcript_a_decline_and_a_hold_are_no_trouble() {
        let address = address();
        let heard = Transcript {
            text: "hello".to_owned(),
            confidence: None,
        };
        assert_eq!(
            trouble(&outside(Input::Transcript {
                utterance: &address,
                heard: Ok(&heard),
            })),
            None
        );
        let declined = Said::Gate(Addressed {
            address,
            body: Decision {
                provenance: Provenance::Wake,
                verdict: Verdict::Decline(Reason::Failed(FailureKind::Refused)),
            },
        });
        assert_eq!(trouble(&declined), None);
        let listening = Said::Link(brain_link::Said::Listening {
            route: "assistant".to_owned(),
            channel: "pod.r".to_owned(),
            replay_count: 0,
            gap: None,
        });
        assert_eq!(trouble(&listening), None);
    }
}
