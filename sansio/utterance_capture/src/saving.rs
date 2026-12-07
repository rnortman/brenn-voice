//! Saving and restoring [`Capture`], and the value types other states hold:
//! [`Route`], [`Opening`], [`Utterance`] and [`Ear`].
//!
//! Clocks: every index written here is a frame of the clock of the stream
//! listened on, in its epoch, or of the claim's stream for a grant's
//! envelope, which glue holds is the same clock; stream keys are written as
//! held. Nothing is read from a clock and no index is moved.

use brenn_stage::saved;
use wake_policy::{restore_direction, save_direction};

use crate::{
    Capture, Ear, End, Endpointer, Heard, Opening, Route, Sounding, Spent, Utterance, Window,
};

/// [`Capture`]'s mark in saved bytes.
const CAPTURE_MARK: u32 = u32::from_le_bytes(*b"cap1");

/// [`Ear`]'s mark in saved bytes.
const EAR_MARK: u32 = u32::from_le_bytes(*b"ear1");

impl Route {
    /// Appends the route's name to `put`, after its length. On no clock.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        put.str(self.as_str());
    }

    /// Reads a route [`Route::save`] wrote. Refuses, consuming nothing, a
    /// name that is not UTF-8 or that [`Route::new`] refuses, and bytes that
    /// end early.
    pub fn restore(take: &mut saved::Take<'_>) -> Result<Route, saved::Refused> {
        let mut ahead = take.clone();
        let route =
            Route::new(ahead.str("route")?).map_err(|_| saved::Refused::Value { what: "route" })?;
        *take = ahead;
        Ok(route)
    }
}

impl Opening {
    /// Appends what opened a window to `put`: a tag, and for a grant its
    /// envelope and `wake_end`, as held.
    ///
    /// Clocks: a grant's span and `wake_end` are frames of the claim's
    /// stream's clock in its epoch, which is the clock of the stream
    /// listened on.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        match *self {
            Opening::Grant {
                stream,
                span,
                wake_end,
            } => {
                put.u8(0);
                put.stream(stream);
                put.span(span);
                put.u64(wake_end);
            }
            Opening::Listen => put.u8(1),
            Opening::Barge => put.u8(2),
        }
    }

    /// Reads an opening [`Opening::save`] wrote. Refuses, consuming nothing,
    /// a tag no opening has, a span that ends before it starts, and bytes
    /// that end early.
    pub fn restore(take: &mut saved::Take<'_>) -> Result<Opening, saved::Refused> {
        let mut ahead = take.clone();
        let opening = match ahead.u8()? {
            0 => Opening::Grant {
                stream: ahead.stream()?,
                span: ahead.span()?,
                wake_end: ahead.u64()?,
            },
            1 => Opening::Listen,
            2 => Opening::Barge,
            _ => return Err(saved::Refused::Value { what: "opening" }),
        };
        *take = ahead;
        Ok(opening)
    }
}

impl Utterance {
    /// Appends the utterance's body to `put`: its channel, direction, route,
    /// opening, why its speech ended and whether playback played over it.
    /// Its envelope is its holder's to write.
    ///
    /// Clocks: as [`Opening::save`]; the rest is on no clock.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        put.usize(self.channel);
        save_direction(put, self.direction);
        self.route.save(put);
        self.opening.save(put);
        put.u8(match self.end {
            End::Speech => 0,
            End::Capped => 1,
        });
        put.u8(match self.over_playback {
            None => 0,
            Some(false) => 1,
            Some(true) => 2,
        });
    }

    /// Reads an utterance's body [`Utterance::save`] wrote. Refuses,
    /// consuming nothing, a direction, route or opening its reader refuses,
    /// a tag no end or playback answer has, and bytes that end early.
    pub fn restore(take: &mut saved::Take<'_>) -> Result<Utterance, saved::Refused> {
        let mut ahead = take.clone();
        let channel = ahead.usize("utterance's channel")?;
        let direction = restore_direction(&mut ahead)?;
        let route = Route::restore(&mut ahead)?;
        let opening = Opening::restore(&mut ahead)?;
        let end = match ahead.u8()? {
            0 => End::Speech,
            1 => End::Capped,
            _ => {
                return Err(saved::Refused::Value {
                    what: "utterance's end",
                });
            }
        };
        let over_playback = match ahead.u8()? {
            0 => None,
            1 => Some(false),
            2 => Some(true),
            _ => {
                return Err(saved::Refused::Value {
                    what: "utterance's playback",
                });
            }
        };
        *take = ahead;
        Ok(Utterance {
            channel,
            direction,
            route,
            opening,
            end,
            over_playback,
        })
    }
}

impl Ear {
    /// Appends the ear to `put`, after a mark of its own: its stream as held,
    /// channel, direction and route. On no clock.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        put.mark(EAR_MARK);
        save_heard(
            put,
            &Heard {
                stream: self.stream,
                channel: self.channel,
                direction: self.direction,
            },
        );
        self.route.save(put);
    }

    /// Reads an ear [`Ear::save`] wrote. Refuses, consuming nothing, another
    /// mark, a direction or route its reader refuses, and bytes that end
    /// early.
    pub fn restore(take: &mut saved::Take<'_>) -> Result<Ear, saved::Refused> {
        let mut ahead = take.clone();
        ahead.mark(EAR_MARK)?;
        let Heard {
            stream,
            channel,
            direction,
        } = restore_heard(&mut ahead)?;
        let ear = Ear {
            stream,
            channel,
            direction,
            route: Route::restore(&mut ahead)?,
        };
        *take = ahead;
        Ok(ear)
    }
}

fn save_heard(put: &mut saved::Put<'_>, on: &Heard) {
    put.stream(on.stream);
    put.usize(on.channel);
    save_direction(put, on.direction);
}

fn restore_heard(take: &mut saved::Take<'_>) -> Result<Heard, saved::Refused> {
    Ok(Heard {
        stream: take.stream()?,
        channel: take.usize("channel listened on")?,
        direction: restore_direction(take)?,
    })
}

impl Window {
    fn save(&self, put: &mut saved::Put<'_>) {
        save_heard(
            put,
            &Heard {
                stream: self.stream,
                channel: self.channel,
                direction: self.direction,
            },
        );
        self.route.save(put);
        self.opening.save(put);
        put.u64(self.from);
        put.u64(self.deadline);
        put.u64(self.read);
        put.option(self.first_run, saved::Put::u64);
        put.option(self.unsettled, saved::Put::span);
        put.option(self.restores, saved::Put::span);
        self.endpointer.save(put);
    }

    fn restore(take: &mut saved::Take<'_>) -> Result<Window, saved::Refused> {
        let on = restore_heard(take)?;
        let route = Route::restore(take)?;
        let opening = Opening::restore(take)?;
        let from = take.u64()?;
        let deadline = take.u64()?;
        let read = take.u64()?;
        if read < from || deadline < from {
            return Err(saved::Refused::Value { what: "window" });
        }
        let first_run = take.option("window's first run", saved::Take::u64)?;
        let unsettled = take.option("window's utterance", saved::Take::span)?;
        let restores = take.option("window's restored utterance", saved::Take::span)?;
        let mut endpointer = Endpointer::new();
        endpointer.restore(take)?;
        Ok(Window {
            stream: on.stream,
            channel: on.channel,
            direction: on.direction,
            route,
            opening,
            from,
            deadline,
            read,
            first_run,
            unsettled,
            restores,
            endpointer,
        })
    }
}

impl Spent {
    fn save(&self, put: &mut saved::Put<'_>) {
        save_heard(put, &self.on);
        self.route.save(put);
        self.opening.save(put);
        put.span(self.utterance);
        put.u64(self.read);
        put.u64(self.deadline);
    }

    fn restore(take: &mut saved::Take<'_>) -> Result<Spent, saved::Refused> {
        Ok(Spent {
            on: restore_heard(take)?,
            route: Route::restore(take)?,
            opening: Opening::restore(take)?,
            utterance: take.span()?,
            read: take.u64()?,
            deadline: take.u64()?,
        })
    }
}

impl Capture {
    /// Appends the state to `put`: the window open, if any, with its
    /// endpointer; the wait spent, if any; and the playback statement kept.
    /// It allocates nothing where `put`'s vector has room.
    ///
    /// Clocks: the indices saved are frames of the clock of every stream a
    /// window is opened on, in its one epoch, and the playback statement's
    /// are of the same clock; stream keys are saved as held.
    pub fn save(&self, put: &mut saved::Put<'_>) {
        put.mark(CAPTURE_MARK);
        put.option(self.window.as_ref(), |put, window| window.save(put));
        put.option(self.spent.as_ref(), |put, spent| spent.save(put));
        self.sounding.save(put);
    }

    /// Restores a state [`Capture::save`] saved. Refuses, changing nothing,
    /// another mark, a window whose last probability read or deadline is
    /// before its `from`, a value its type's reader refuses, and bytes that
    /// end early. The rule is configuration and is handed in again.
    ///
    /// Clocks: its caller answers for handing it next probabilities, blocks
    /// and requests of the same streams in the same epoch, each continuing
    /// where the saved state stood, or for stating a discontinuity first.
    pub fn restore(&mut self, take: &mut saved::Take<'_>) -> Result<(), saved::Refused> {
        let mut ahead = take.clone();
        ahead.mark(CAPTURE_MARK)?;
        let window = ahead.option("window", Window::restore)?;
        let spent = ahead.option("spent wait", Spent::restore)?;
        let mut sounding = Sounding::new();
        sounding.restore(&mut ahead)?;
        *take = ahead;
        *self = Capture {
            window,
            spent,
            sounding,
        };
        Ok(())
    }
}
