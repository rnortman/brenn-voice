//! The consumer that runs a turn pipeline behind a live capture.

use std::io::Write;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use block_relay::{Consumer, Handed};
use brain_link::Action;
use brenn_stage::EpochId;
use event_lines::Lines;
use reply_playback::Gain;
use turn_lines::Started;
use turn_pipeline::{Pipeline, PipelineError, Said};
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
    /// epoch, the record failed or a request cannot be sent.
    pub fn start(
        mut pipeline: Pipeline,
        epoch: EpochId,
        lines: Lines<F>,
        started: &Started,
        inbox: Receiver<turn_lines::Input>,
        mut asks: Asks,
        now: N,
    ) -> Result<Self, String> {
        let mut record =
            Record::start(lines, started).map_err(|e| format!("the turn record's header: {e}"))?;
        let mut lost = None;
        let told = pipeline.epoch_began(epoch, &mut sink(&mut record, &mut asks, &mut lost));
        let live = Live {
            pipeline,
            record,
            inbox,
            asks,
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
            ..
        } = self;
        let done = f(pipeline, &mut sink(record, asks, &mut lost));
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
}

/// The sink of one call: each message written to `record`, then sent to
/// its worker if it is a request. The first worker found ended is kept in
/// `lost`, and nothing more is sent after it.
fn sink<'r, F: Write>(
    record: &'r mut Record<F>,
    asks: &'r mut Asks,
    lost: &'r mut Option<String>,
) -> impl FnMut(Said<'_>) + 'r {
    move |said: Said<'_>| {
        record.said(&said);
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
                turn,
                said,
                what,
                interruptible,
                gain,
            } => asks.say(
                turn,
                said,
                what,
                interruptible,
                Gain::from_db(gain.applied_db())
                    .expect("a resolved gain lies inside finite bounds"),
            ),
            Said::Cut { turn } => asks.cut(turn),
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
        self.hand_inbox()?;
        self.hand(&turn_lines::Input::Time)?;
        match handed {
            Handed::Block(block) => self.call(|p, mut said| p.block(&block, &mut said)),
            Handed::Gap(gap) => self.call(|p, mut said| p.gap(&gap, &mut said)),
            Handed::NotTaken(span) => self.call(|p, mut said| p.not_taken(span, &mut said)),
        }
    }

    fn spent(&mut self, _frames: u64, _spent_us: u64) {}

    /// The inbox handed once more; the first failure is returned and
    /// nothing is handed after it.
    fn finish(&mut self) -> Result<(), String> {
        self.hand_inbox()
    }
}
