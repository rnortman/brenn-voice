//! Saving and restoring the values other states hold: [`TurnRef`],
//! [`Interrupted`] and [`Reply`] with its marks, in `brenn_stage`'s saved
//! layout.
//!
//! Each value's `save` appends it to a [`saved::Put`]; its `restore` is an
//! associated function that reads one back and gives it, or refuses,
//! consuming nothing, bytes that end early or hold a value its constructor or
//! [`read_reply`](crate::read_reply) would never give.
//!
//! Clocks: none of these values is on a frame clock or carries a frame index.
//! [`Interrupted`]'s durations are written as held; [`Placed::at`] is a byte
//! offset into text.

use brenn_stage::saved;

use crate::{Cue, CueKind, Interrupted, Mark, Placed, Reply, TurnRef, VolumeMark};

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
    /// refuses), and bytes that end early.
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
