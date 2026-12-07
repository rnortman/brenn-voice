//! The pipeline's whole state saved to bytes and restored from them.

use announcements::Owner;
use brenn_stage::saved::{Put, Refused, Take};
use brenn_stage::{ClockId, FrameSource, StreamKey};
use utterance_capture::Ear;

use crate::Pipeline;
use crate::said::{Layout, Part, PipelineError, RestoreError};

/// [`Pipeline`]'s mark in saved bytes.
const MARK: u32 = u32::from_le_bytes(*b"tpl7");

impl Pipeline {
    /// Appends the pipeline's whole state to `out`, as `brenn_stage::saved`
    /// states. Behind the pipeline's mark, the layout: what says which thing
    /// a saved value belongs to, which [`Pipeline::restore`] compares first.
    /// It is the words in the order of [`crate::Config::words`], Barge's
    /// words in the order of its configuration, the routes in their order,
    /// each with whether it has an announcements channel and a contract
    /// channel, the keys of the capture's stream, the cancelled microphones'
    /// and the beams', the identity of the capture's clock, the channel of
    /// the microphone scored alone, and the channel the room's level is read
    /// from. Then, in this order: the front end, the wake scoring, the
    /// policy's claims pending, the listening (the speech scorer, capture,
    /// the floor and where a window or a watch is read), the transcript
    /// requests, Barge (its floor, the ear, the reply's mark, the
    /// run of speech and its playback statement), the ledger, the announcements, the volume state,
    /// the room's meter with where it reads next, the room stage, the link,
    /// and the epochs with the beams' position. Figures, the models and the table of clocks are
    /// configuration and are not saved.
    ///
    /// Refuses [`PipelineError::Unusable`] on a pipeline that is, appending
    /// nothing.
    ///
    /// **Clocks.** A saved pipeline is of the capture's stream in the epoch it
    /// was last told, and its indices are that clock's; the readings inside
    /// it, a turn's deadlines and a hold's retry time, are of the host's
    /// clock from the origin its caller kept. Saving reads no clock.
    pub fn save(&self, out: &mut Vec<u8>) -> Result<(), PipelineError> {
        self.check_usable()?;
        let mut put = Put::new(out);
        put.mark(MARK);
        let words: Vec<&str> = self.deciding.words.iter().map(|w| &*w.word).collect();
        save_names(&mut put, &words);
        let barge: Vec<&str> = self.turn.barge.words().collect();
        save_names(&mut put, &barge);
        let routes = self.turn.link.routes();
        put.usize(routes.iter().count());
        for (name, channels) in routes.iter() {
            put.str(name);
            put.bool(channels.announcements.is_some());
            put.bool(channels.contract.is_some());
        }
        for stream in self.streams() {
            put.stream(stream);
        }
        put.u32(self.capture_clock().0);
        put.usize(self.scoring.mic());
        put.usize(self.turn.room_mic);
        // A failure of either leaves the pipeline unusable, so both take a
        // save of a usable one.
        self.front
            .save(&mut put)
            .expect("a usable pipeline's front end is usable");
        self.scoring
            .save(&mut put)
            .expect("a usable pipeline's scoring is usable");
        self.deciding.pending.save(&mut put);
        let turn = &self.turn;
        turn.listening.save(&mut put);
        turn.requests.save(&mut put);
        turn.barge
            .save(&mut put, |owner, put| owner.save(put), Ear::save);
        turn.ledger.save(&mut put);
        turn.announcements.save(&mut put);
        turn.volume.save(&mut put);
        turn.meter.save(&mut put);
        put.option(turn.metered, Put::u64);
        turn.room.save(&mut put);
        turn.link.save(&mut put);
        turn.epochs.save(&mut put);
        put.option(turn.shown, Put::span);
        Ok(())
    }

    /// Restores a pipeline [`Pipeline::save`] saved into this one, which
    /// must be as built: told no epoch and handed nothing. The restored
    /// pipeline stands where the saved one stood: the front end expects the
    /// saved index, it has been told the saved epoch, and telling it that
    /// epoch again ends nothing and says nothing.
    ///
    /// It is built from its own configuration and takes the saved state. What
    /// it does with a difference between the configuration the state was
    /// saved under and its own is the rule the crate's **Saved state**
    /// section states: a layout that differs is refused before anything
    /// changes; a length a state is shaped by that differs, or a figure the
    /// saved state does not fit, is refused by the part that holds it; every
    /// other figure is taken and rules from here on, over state the saved
    /// run's figures made, and a stage may refuse such a state at a later
    /// call.
    ///
    /// Refuses, changing nothing: [`RestoreError::Unusable`] on a pipeline
    /// that is; [`RestoreError::NotAsBuilt`] on one told an epoch or handed
    /// anything, refused or not; the pipeline's own mark or layout bytes
    /// that cannot be read ([`RestoreError::Refused`] naming
    /// [`Part::Pipeline`]); and a layout that differs
    /// ([`RestoreError::Layout`]). Every refusal after the layout, a part's
    /// ([`RestoreError::Refused`]) or bytes left over
    /// ([`RestoreError::LeftOver`]), is made part-way and leaves the
    /// pipeline unusable. Among the parts' refusals: a saved request whose
    /// utterance is of another stream than the beams', naming
    /// [`Part::Requests`]; a saved place a person
    /// was last heard whose stream is not the beams' or whose channel is at
    /// or past the beams' count, naming [`Part::Announcements`]; a saved ear
    /// of the same, naming [`Part::Barge`]; and a saved `<barge/>` mark of
    /// `cut` under an own-playback mode of `mute`, naming [`Part::Barge`].
    ///
    /// **Clocks.** Its caller hands it next the capture stream from the
    /// saved index, in the saved epoch, after telling it that epoch, and
    /// readings of the host's clock from the origin the run's caller kept.
    pub fn restore(&mut self, saved: &[u8]) -> Result<(), RestoreError> {
        if !self.usable {
            return Err(RestoreError::Unusable);
        }
        if !self.fresh {
            return Err(RestoreError::NotAsBuilt);
        }
        let mut take = Take::new(saved);
        self.check_layout(&mut take)?;

        self.usable = false;
        self.fresh = false;
        let part = |part| move |refused| RestoreError::Refused { part, refused };
        self.front.restore(&mut take).map_err(|e| match e {
            aec_beams_pipeline::PipelineError::Restore { part, refused } => RestoreError::Refused {
                part: Part::Front(part),
                refused,
            },
            _ => unreachable!("a front end as built is usable: {e}"),
        })?;
        self.scoring.restore(&mut take).map_err(|e| match e {
            wake_scoring_pipeline::ScoringError::Restore(refused) => RestoreError::Refused {
                part: Part::Scoring,
                refused,
            },
            e => unreachable!("a scoring as built is usable: {e}"),
        })?;
        self.deciding
            .pending
            .restore(&mut take)
            .map_err(part(Part::Policy))?;
        let beams = self.front.beams().channels();
        let turn = &mut self.turn;
        turn.listening
            .restore(&mut take, beams)
            .map_err(|(part, refused)| RestoreError::Refused { part, refused })?;
        turn.requests
            .restore(&mut take)
            .map_err(part(Part::Requests))?;
        if turn
            .requests
            .outstanding()
            .any(|request| request.address.stream != turn.beams)
        {
            return Err(RestoreError::Refused {
                part: Part::Requests,
                refused: Refused::Value {
                    what: "utterance's stream",
                },
            });
        }
        let beams_key = turn.beams;
        turn.barge
            .restore(&mut take, Owner::restore, |take| {
                let ear = Ear::restore(take)?;
                on_beams(
                    (ear.stream, ear.channel),
                    (beams_key, beams),
                    ("ear's stream", "ear's channel"),
                )?;
                Ok(ear)
            })
            .map_err(part(Part::Barge))?;
        turn.ledger.restore(&mut take).map_err(part(Part::Ledger))?;
        turn.announcements
            .restore(&mut take)
            .map_err(part(Part::Announcements))?;
        if let Some(place) = turn.announcements.place() {
            on_beams(
                (place.stream, place.channel),
                (turn.beams, beams),
                ("place's stream", "place's channel"),
            )
            .map_err(part(Part::Announcements))?;
        }
        turn.volume.restore(&mut take).map_err(part(Part::Volume))?;
        turn.meter.restore(&mut take).map_err(part(Part::Meter))?;
        turn.metered = take
            .option("meter's position", |take| take.u64())
            .map_err(part(Part::Meter))?;
        turn.room.restore(&mut take).map_err(part(Part::Room))?;
        turn.link.restore(&mut take).map_err(part(Part::Link))?;
        turn.epochs.restore(&mut take).map_err(part(Part::Clocks))?;
        turn.shown = take
            .option("beams' position", |take| take.span())
            .map_err(part(Part::Clocks))?;
        if take.left() > 0 {
            return Err(RestoreError::LeftOver { bytes: take.left() });
        }
        self.usable = true;
        Ok(())
    }

    /// Reads the saved layout from `take` and compares each list with this
    /// pipeline's, changing nothing.
    fn check_layout(&self, take: &mut Take<'_>) -> Result<(), RestoreError> {
        let own = |refused| RestoreError::Refused {
            part: Part::Pipeline,
            refused,
        };
        take.mark(MARK).map_err(own)?;
        let words = self.deciding.words.iter().map(|w| &*w.word);
        if !same_names(take, words).map_err(own)? {
            return Err(RestoreError::Layout(Layout::Words));
        }
        if !same_names(take, self.turn.barge.words()).map_err(own)? {
            return Err(RestoreError::Layout(Layout::BargeWords));
        }
        let routes = self.turn.link.routes();
        if take.usize("count of routes").map_err(own)? != routes.iter().count() {
            return Err(RestoreError::Layout(Layout::Routes));
        }
        for (name, channels) in routes.iter() {
            let saved = (
                take.str("route").map_err(own)?,
                take.bool("announcements channel").map_err(own)?,
                take.bool("contract channel").map_err(own)?,
            );
            let mine = (
                name,
                channels.announcements.is_some(),
                channels.contract.is_some(),
            );
            if saved != mine {
                return Err(RestoreError::Layout(Layout::Routes));
            }
        }
        for stream in self.streams() {
            if take.stream().map_err(own)? != stream {
                return Err(RestoreError::Layout(Layout::Streams));
            }
        }
        if take.u32().map_err(own)? != self.capture_clock().0 {
            return Err(RestoreError::Layout(Layout::Clock));
        }
        if take.usize("microphone scored alone").map_err(own)? != self.scoring.mic() {
            return Err(RestoreError::Layout(Layout::Mic));
        }
        if take.usize("room's microphone").map_err(own)? != self.turn.room_mic {
            return Err(RestoreError::Layout(Layout::RoomMic));
        }
        Ok(())
    }

    /// The identity of the capture's clock, as the pipeline's table of
    /// clocks holds it. The three tables of epochs are keyed by it.
    pub(crate) fn capture_clock(&self) -> ClockId {
        self.turn
            .clocks
            .shared(&[self.turn.captured])
            .expect("the capture's stream is registered")
            .id
    }

    /// The keys of the capture's stream, the cancelled microphones' and the
    /// beams', in that order, as the pipeline was built with them. Saved
    /// state holds the keys by value in the addresses of claims, windows and
    /// utterances.
    fn streams(&self) -> [StreamKey; 3] {
        [
            self.turn.captured,
            self.front.cancelled().stream(),
            self.turn.beams,
        ]
    }
}

/// Refuses a restored place, `(stream, channel)`, off the beams, `(key,
/// channels)`: a stream not the beams', named by `what.0`, or a channel the
/// beams do not have, named by `what.1`. On no clock.
fn on_beams(
    (stream, channel): (StreamKey, usize),
    (key, channels): (StreamKey, usize),
    what: (&'static str, &'static str),
) -> Result<(), Refused> {
    if stream != key {
        Err(Refused::Value { what: what.0 })
    } else if channel >= channels {
        Err(Refused::Value { what: what.1 })
    } else {
        Ok(())
    }
}

/// Appends `names` behind their count.
fn save_names(put: &mut Put<'_>, names: &[&str]) {
    put.usize(names.len());
    for name in names {
        put.str(name);
    }
}

/// Reads a list [`save_names`] wrote and says whether it is `names`, in
/// count, each name and order. Stops reading at the first difference.
fn same_names<'n>(
    take: &mut Take<'_>,
    names: impl ExactSizeIterator<Item = &'n str>,
) -> Result<bool, Refused> {
    if take.usize("count of names")? != names.len() {
        return Ok(false);
    }
    for name in names {
        if take.str("name")? != name {
            return Ok(false);
        }
    }
    Ok(true)
}
