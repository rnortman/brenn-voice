//! The consumer that runs a turn pipeline behind a live capture.

use std::io::Write;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::time::Duration;

use alert_policy::Trouble;
use block_relay::{Consumer, Handed};
use brain_link::Action;
use brenn_stage::EpochId;
use event_lines::Lines;
use reply_playback::Gain;
use turn_lines::Started;
use turn_pipeline::{Input, Pipeline, PipelineError, Said};
use wake_scoring_pipeline::channel_to_s16;

use crate::Record;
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
/// A refusal of the pipeline's, a record that can no longer be written, and
/// a worker's thread that has ended each end the consumer with the reason.
/// `spent` does nothing: the relay states its own counts.
///
/// Each message that is a trouble of the process, a transcription's failure
/// or the bus's loss, attachment or end, is sent as a [`Trouble`] after it is
/// written; an ending of the consumer's is sent as
/// [`Trouble::PipelineEnded`] with the text it returns. Nothing is judged
/// here, and a trouble whose receiver is gone is dropped.
///
/// **Clocks.** Every frame index is the capture's clock's, in the epoch
/// [`Live::start`] was told; the record is of that one epoch. `now` is read
/// once for each input handed, when it is handed and not when it arrived,
/// and that reading is the input's stamp; `Live` assumes every reading is of
/// one monotonic clock from one origin, none before the last, and compares
/// none with a frame index. A break or a loss is the pipeline's to state
/// from the item handed.
pub struct Live<F: Write, N> {
    pipeline: Pipeline,
    record: Record<F>,
    inbox: Receiver<turn_lines::Input>,
    asks: Asks,
    troubles: Sender<Trouble>,
    now: N,
}

impl<F, N> Live<F, N>
where
    F: Write + Send + 'static,
    N: FnMut() -> Duration + Send + 'static,
{
    /// Starts the record on `lines` with `started`, then tells `pipeline`
    /// `epoch` with the record as its sink. `Err` where the header is
    /// refused, with nothing written, and where the pipeline refuses the
    /// epoch, the record failed or a request cannot be sent. The troubles
    /// of the messages said, and an ending, go to `troubles`.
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
    ) -> Result<Self, String> {
        let mut record =
            Record::start(lines, started).map_err(|e| format!("the turn record's header: {e}"))?;
        let mut lost = None;
        let told = pipeline.epoch_began(
            epoch,
            &mut sink(&mut record, &mut asks, &troubles, &mut lost),
        );
        let live = Live {
            pipeline,
            record,
            inbox,
            asks,
            troubles,
            now,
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

    /// The inbox, a reading, then `handed`, for [`Consumer::handed`].
    fn hand_handed(&mut self, handed: Handed<'_>) -> Result<(), String> {
        self.hand_inbox()?;
        self.hand(&turn_lines::Input::Time)?;
        match handed {
            Handed::Block(block) => self.call(|p, mut said| p.block(&block, &mut said)),
            Handed::Gap(gap) => self.call(|p, mut said| p.gap(&gap, &mut said)),
            Handed::NotTaken(span) => self.call(|p, mut said| p.not_taken(span, &mut said)),
        }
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
            ..
        } = self;
        let done = f(pipeline, &mut sink(record, asks, troubles, &mut lost));
        self.ended(
            done.map_err(|e| format!("the turn pipeline refused: {e}")),
            lost,
        )
    }

    /// What ends the consumer after a call: the call's refusal, a worker's
    /// thread found ended, or the record failed, in that order.
    fn ended(&self, done: Result<(), String>, lost: Option<String>) -> Result<(), String> {
        done?;
        if let Some(lost) = lost {
            return Err(lost);
        }
        if self.record.failed() {
            return Err("a write to the turn record failed".to_owned());
        }
        Ok(())
    }

    /// `ended` sent as [`Trouble::PipelineEnded`] where it is a failure,
    /// then returned.
    fn said_ending(&self, ended: Result<(), String>) -> Result<(), String> {
        if let Err(detail) = &ended {
            let _ = self.troubles.send(Trouble::PipelineEnded {
                detail: detail.clone(),
            });
        }
        ended
    }
}

/// The trouble `said` states, if it is one: a transcription's failure, or
/// the bus's loss, attachment or end.
fn trouble(said: &Said<'_>) -> Option<Trouble> {
    match said {
        Said::Outside {
            input: Input::Transcript { heard: Err(f), .. },
            ..
        } => Some(Trouble::Transcription((*f).clone())),
        Said::Link(brain_link::Said::Detached { detail }) => Some(Trouble::BusDetached {
            detail: detail.clone(),
        }),
        Said::Link(brain_link::Said::Attached(_)) => Some(Trouble::BusAttached),
        Said::Link(brain_link::Said::Ended(end)) => Some(Trouble::BusEnded(end.clone())),
        _ => None,
    }
}

/// The sink of one call: each message written to `record`, its trouble sent
/// to `troubles`, then sent to its worker if it is a request. The first
/// worker found ended is kept in `lost`, and nothing more is sent to a
/// worker after it.
fn sink<'r, F: Write>(
    record: &'r mut Record<F>,
    asks: &'r mut Asks,
    troubles: &'r Sender<Trouble>,
    lost: &'r mut Option<String>,
) -> impl FnMut(Said<'_>) + 'r {
    move |said: Said<'_>| {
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
            } => {
                let channel = utterance.body.channel;
                let mut samples = Vec::new();
                channel_to_s16(frames, channel, utterance.address.span, gain, &mut samples)
                    .expect("the pipeline lends frames all finite, at a gain it took");
                asks.transcribe(utterance.address, samples, rate_hz)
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
        let ended = self.hand_handed(handed);
        self.said_ending(ended)
    }

    fn spent(&mut self, _frames: u64, _spent_us: u64) {}

    /// The inbox handed once more; the first failure is returned and
    /// nothing is handed after it.
    fn finish(&mut self) -> Result<(), String> {
        let ended = self.hand_inbox();
        self.said_ending(ended)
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
