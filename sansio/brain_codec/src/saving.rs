//! Saving and restoring the values other states hold: [`TurnRef`],
//! [`Interrupted`], [`Level`], [`BargeSpeech`], [`Reply`] with its marks, and
//! [`Origin`], in `brenn_stage`'s saved layout.
//!
//! Each value's `save` appends it to a [`saved::Put`]; its `restore` is an
//! associated function that reads one back and gives it, or refuses,
//! consuming nothing, bytes that end early or hold a value its constructor or
//! [`read_reply`](crate::read_reply) would never give.
//!
//! Clocks: none of these values is on a frame clock or carries a frame index.
//! [`Interrupted`]'s durations and [`Ambient::age_ms`] are written as held;
//! [`Placed::at`] is a byte offset into text. [`Origin`]'s two readings of
//! the server's wall clock are written as held and compared with nothing.

use brenn_stage::saved;

use crate::{
    Ambient, BargeMark, BargeSpeech, Cue, CueKind, Interrupted, Level, LevelSource, Mark, Origin,
    Placed, Reply, RoomSurvey, TurnRef, VolumeMark,
};

/// Reads an optional `f32`, refusing one present that is not finite as
/// `what`.
fn restore_option_f32(
    take: &mut saved::Take<'_>,
    what: &'static str,
) -> Result<Option<f32>, saved::Refused> {
    take.option(what, |take| {
        let value = take.f32()?;
        match value.is_finite() {
            true => Ok(value),
            false => Err(saved::Refused::Value { what }),
        }
    })
}

impl TurnRef {
    /// Appends the token to `put`, after its length. On no clock.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        put.str(self.as_str());
    }

    /// Reads a token [`TurnRef::save`] wrote. Refuses, consuming nothing, a
    /// token [`TurnRef::new`] refuses, and bytes that end early.
    pub fn restore(take: &mut saved::Take<'_>) -> Result<TurnRef, saved::Refused> {
        let mut ahead = take.clone();
        let token = TurnRef::new(ahead.str("turn token")?)
            .map_err(|_| saved::Refused::Value { what: "turn token" })?;
        *take = ahead;
        Ok(token)
    }
}

impl Interrupted {
    /// Appends the estimate to `put`: the turn, the two durations in
    /// milliseconds as held, and the words heard.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        self.turn.save(put);
        put.u64(self.heard_ms);
        put.u64(self.total_ms);
        put.option(self.heard_text.as_deref(), saved::Put::str);
    }

    /// Reads an estimate [`Interrupted::save`] wrote. Refuses, consuming
    /// nothing, a token [`TurnRef::new`] refuses, text that is not UTF-8, and
    /// bytes that end early.
    pub fn restore(take: &mut saved::Take<'_>) -> Result<Interrupted, saved::Refused> {
        let mut ahead = take.clone();
        let turn = TurnRef::restore(&mut ahead)?;
        let heard_ms = ahead.u64()?;
        let total_ms = ahead.u64()?;
        let heard_text = ahead.option("heard text", |take| {
            take.str("heard text").map(str::to_owned)
        })?;
        *take = ahead;
        Ok(Interrupted {
            turn,
            heard_ms,
            total_ms,
            heard_text,
        })
    }
}

impl Level {
    /// Appends the level to `put`: the speech's level, the room's, the
    /// source and the survey, its counts as `u32`. On no clock.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        put.option(self.speech_dbfs, saved::Put::f32);
        put.option(self.ambient.as_ref(), |put, ambient| {
            put.f32(ambient.dbfs);
            put.u32(u32::from(ambient.blocks));
            put.u32(ambient.age_ms);
            put.bool(ambient.carried);
        });
        put.u8(match self.source {
            LevelSource::RawMic => 0,
            LevelSource::Beam => 1,
        });
        put.u32(u32::from(self.room.held));
        put.u32(u32::from(self.room.playing));
        put.u32(u32::from(self.room.addressed));
        put.u32(u32::from(self.room.dead));
    }

    /// Reads a level [`Level::save`] wrote. Refuses, consuming nothing, a
    /// number that is not finite, a count past a `u16`, a source past the
    /// last, and bytes that end early.
    pub fn restore(take: &mut saved::Take<'_>) -> Result<Level, saved::Refused> {
        const WHAT: &str = "level";
        let refused = || saved::Refused::Value { what: WHAT };
        let count = |take: &mut saved::Take<'_>| u16::try_from(take.u32()?).map_err(|_| refused());
        let mut ahead = take.clone();
        let speech_dbfs = ahead.option(WHAT, saved::Take::f32)?;
        let ambient = ahead.option(WHAT, |take| {
            Ok(Ambient {
                dbfs: take.f32()?,
                blocks: count(take)?,
                age_ms: take.u32()?,
                carried: take.bool(WHAT)?,
            })
        })?;
        let source = match ahead.u8()? {
            0 => LevelSource::RawMic,
            1 => LevelSource::Beam,
            _ => return Err(refused()),
        };
        let level = Level {
            speech_dbfs,
            ambient,
            source,
            room: RoomSurvey {
                held: count(&mut ahead)?,
                playing: count(&mut ahead)?,
                addressed: count(&mut ahead)?,
                dead: count(&mut ahead)?,
            },
        };
        level.check().map_err(|_| refused())?;
        *take = ahead;
        Ok(level)
    }
}

impl VolumeMark {
    fn save(&self, put: &mut saved::Put<'_>) {
        put.option(self.db, saved::Put::f32);
        put.option(self.hold_db, saved::Put::f32);
        put.u8(match self.auto {
            None => 0,
            Some(false) => 1,
            Some(true) => 2,
        });
        put.option(self.k_ambient, saved::Put::f32);
        put.option(self.ambient_ref_dbfs, saved::Put::f32);
        put.option(self.auto_min_db, saved::Put::f32);
        put.option(self.auto_max_db, saved::Put::f32);
    }

    fn restore(take: &mut saved::Take<'_>) -> Result<VolumeMark, saved::Refused> {
        const WHAT: &str = "volume mark";
        let db = restore_option_f32(take, WHAT)?;
        let hold_db = restore_option_f32(take, WHAT)?;
        let auto = match take.u8()? {
            0 => None,
            1 => Some(false),
            2 => Some(true),
            _ => return Err(saved::Refused::Value { what: WHAT }),
        };
        let mark = VolumeMark {
            db,
            hold_db,
            auto,
            k_ambient: restore_option_f32(take, WHAT)?,
            ambient_ref_dbfs: restore_option_f32(take, WHAT)?,
            auto_min_db: restore_option_f32(take, WHAT)?,
            auto_max_db: restore_option_f32(take, WHAT)?,
        };
        if mark == VolumeMark::default() {
            return Err(saved::Refused::Value { what: WHAT });
        }
        Ok(mark)
    }
}

impl BargeSpeech {
    /// Appends the value to `put`, one byte. On no clock.
    pub fn save(self, put: &mut saved::Put<'_>) {
        put.u8(match self {
            BargeSpeech::Off => 0,
            BargeSpeech::Cut => 1,
        });
    }

    /// Reads a value [`BargeSpeech::save`] wrote. Refuses, consuming nothing,
    /// a byte past the last value, and bytes that end early.
    pub fn restore(take: &mut saved::Take<'_>) -> Result<BargeSpeech, saved::Refused> {
        let mut ahead = take.clone();
        let speech = match ahead.u8()? {
            0 => BargeSpeech::Off,
            1 => BargeSpeech::Cut,
            _ => {
                return Err(saved::Refused::Value {
                    what: "barge speech",
                });
            }
        };
        *take = ahead;
        Ok(speech)
    }
}

impl Mark {
    fn save(&self, put: &mut saved::Put<'_>) {
        match self {
            Mark::Reply { to } => {
                put.u8(0);
                put.option(to.as_ref(), |put, turn| turn.save(put));
            }
            Mark::Continued => put.u8(1),
            Mark::Listen => put.u8(2),
            Mark::Cue(cue) => {
                put.u8(3);
                put.u8(match cue.kind {
                    CueKind::Pose => 0,
                    CueKind::Motion => 1,
                });
                put.str(&cue.name);
                put.option(cue.speed, saved::Put::f64);
            }
            Mark::Volume(volume) => {
                put.u8(4);
                volume.save(put);
            }
            Mark::Unknown { raw } => {
                put.u8(5);
                put.str(raw);
            }
            Mark::Barge(barge) => {
                put.u8(6);
                barge.speech.save(put);
            }
            Mark::Lifetime { s } => {
                put.u8(7);
                put.u32(*s);
            }
        }
    }

    fn restore(take: &mut saved::Take<'_>) -> Result<Mark, saved::Refused> {
        Ok(match take.u8()? {
            0 => Mark::Reply {
                to: take.option("reply mark", TurnRef::restore)?,
            },
            1 => Mark::Continued,
            2 => Mark::Listen,
            3 => {
                const WHAT: &str = "cue";
                let kind = match take.u8()? {
                    0 => CueKind::Pose,
                    1 => CueKind::Motion,
                    _ => return Err(saved::Refused::Value { what: WHAT }),
                };
                let name = take.str(WHAT)?.to_owned();
                let speed = take.option(WHAT, saved::Take::f64)?;
                if name.trim().is_empty() || speed.is_some_and(|speed| !speed.is_finite()) {
                    return Err(saved::Refused::Value { what: WHAT });
                }
                Mark::Cue(Cue { kind, name, speed })
            }
            4 => Mark::Volume(VolumeMark::restore(take)?),
            5 => Mark::Unknown {
                raw: take.str("unknown mark")?.to_owned(),
            },
            6 => Mark::Barge(BargeMark {
                speech: BargeSpeech::restore(take)?,
            }),
            7 => match take.u32()? {
                0 => return Err(saved::Refused::Value { what: "lifetime" }),
                s => Mark::Lifetime { s },
            },
            _ => return Err(saved::Refused::Value { what: "mark" }),
        })
    }
}

impl Reply {
    /// Appends the reply to `put`: its speech, then each mark with the byte
    /// offset it stood at, in order. On no clock.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        put.str(&self.speech);
        put.usize(self.marks.len());
        for placed in &self.marks {
            put.usize(placed.at);
            placed.mark.save(put);
        }
    }

    /// Reads a reply [`Reply::save`] wrote. Refuses, consuming nothing, text
    /// that is not UTF-8, a mark's offset that is no character boundary of
    /// the speech, a mark [`read_reply`](crate::read_reply) never gives (a
    /// cue with no name or a speed that is not finite, a volume mark with no
    /// attribute or a number that is not finite, a token [`TurnRef::new`]
    /// refuses, a lifetime of zero seconds), and bytes that end early.
    pub fn restore(take: &mut saved::Take<'_>) -> Result<Reply, saved::Refused> {
        let mut ahead = take.clone();
        let speech = ahead.str("reply's speech")?.to_owned();
        let count = ahead.usize("reply's marks")?;
        // Each mark takes at least nine bytes, so a count beyond that is
        // refused before anything is reserved for it.
        if count > ahead.left() / 9 {
            return Err(saved::Refused::Value {
                what: "reply's marks",
            });
        }
        let mut marks = Vec::with_capacity(count);
        for _ in 0..count {
            let at = ahead.usize("mark's offset")?;
            if !speech.is_char_boundary(at) {
                return Err(saved::Refused::Value {
                    what: "mark's offset",
                });
            }
            marks.push(Placed {
                mark: Mark::restore(&mut ahead)?,
                at,
            });
        }
        *take = ahead;
        Ok(Reply { speech, marks })
    }
}

impl Origin {
    /// Appends the origin to `put`: its channel, its id, its two readings of
    /// the server's wall clock as held, and its body.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        put.str(&self.channel);
        put.str(&self.message_id);
        put.i64(self.published_unix_ms);
        put.option(self.released_unix_ms, saved::Put::i64);
        put.str(&self.body);
    }

    /// Reads an origin [`Origin::save`] wrote. Refuses, consuming nothing,
    /// text that is not UTF-8 and bytes that end early.
    pub fn restore(take: &mut saved::Take<'_>) -> Result<Origin, saved::Refused> {
        const WHAT: &str = "origin";
        let mut ahead = take.clone();
        let origin = Origin {
            channel: ahead.str(WHAT)?.to_owned(),
            message_id: ahead.str(WHAT)?.to_owned(),
            published_unix_ms: ahead.i64()?,
            released_unix_ms: ahead.option(WHAT, saved::Take::i64)?,
            body: ahead.str(WHAT)?.to_owned(),
        };
        *take = ahead;
        Ok(origin)
    }
}
