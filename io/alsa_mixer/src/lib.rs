//! The playback elements of one sound card's simple mixer: found by name,
//! checked, set and read back.
//!
//! [`plan`] decides, with no I/O, what a request comes to on the elements a
//! card has; [`set`] opens the card's mixer, plans, writes, and reads back
//! through a mixer opened anew after the last write, so that what is compared
//! is what the card holds. No type of the `alsa` crate is part of this
//! library's interface.
//!
//! A figure is an element's own integer, in the range the element reports,
//! and not a level in decibels.
//!
//! **Clocks.** Nothing here passes frames or time: no assumption to state.

use std::fmt;

use alsa::mixer::{Mixer, Selem, SelemChannelId};

/// One element as found: its index among the elements of its name, its
/// playback volume if it has one, and its playback switch if it has one.
///
/// `switch` holds one value per playback channel, `true` for on, in the
/// order of [`Volume::values`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub index: u32,
    pub volume: Option<Volume>,
    pub switch: Option<Vec<bool>>,
}

/// An element's playback volume: its range, and the value of each playback
/// channel it has, in the simple mixer's channel order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    pub min: i64,
    pub max: i64,
    pub values: Vec<i64>,
}

/// What is to be written: `figures[i]` to every playback channel of the i-th
/// element named `name`, in index order, and every playback switch of those
/// elements on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Asked<'a> {
    pub name: &'a str,
    pub figures: &'a [i64],
}

/// One element's writes: `figure` to every playback channel of the element
/// at `index`, and its playback switch on where `switch` is `true`; an
/// element with no playback switch has `switch` `false`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Write {
    pub index: u32,
    pub figure: i64,
    pub switch: bool,
}

/// One element written: what was found before the write, and what a mixer
/// opened after the last write read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Set {
    pub found: Found,
    pub set: Found,
}

/// Why a request cannot be done on the elements a card has. Nothing has been
/// written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The count of figures is not the count of elements of the name; none
    /// found is a count of 0.
    Count { figures: usize, elements: usize },
    /// The element at `index` has no playback volume.
    NoVolume { index: u32 },
    /// `figure` is outside the range of the element at `index`.
    OutOfRange {
        index: u32,
        figure: i64,
        min: i64,
        max: i64,
    },
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Count { figures, elements } => write!(
                f,
                "{figures} figures for {elements} elements of the name; one figure per element is required"
            ),
            Self::NoVolume { index } => write!(f, "element {index} has no playback volume"),
            Self::OutOfRange {
                index,
                figure,
                min,
                max,
            } => write!(
                f,
                "{figure} is outside element {index}'s range, {min} to {max}"
            ),
        }
    }
}

/// Why [`set`] failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MixerError {
    /// The mixer of `device` would not open, or its elements could not be
    /// read, before any write.
    Open { device: String, detail: String },
    /// The request was refused before any write, on the elements `found`.
    Refused {
        name: String,
        why: Refusal,
        found: Vec<Found>,
    },
    /// The card refused a write to the element at `index`: its switch, its
    /// volume written already, when `volume_written`, else its volume.
    /// Elements before it in index order stay as written.
    Write {
        name: String,
        index: u32,
        volume_written: bool,
        detail: String,
    },
    /// Every element was written, and the mixer of `device` would not open
    /// anew, or its elements could not be read, to read them back. The
    /// elements stay as written.
    ReadBackOpen { device: String, detail: String },
    /// What was read back is not what was written: `wrote` is the write and
    /// `read` the element as a mixer opened after the last write found it,
    /// `None` where that mixer did not find it.
    ReadBack {
        name: String,
        wrote: Write,
        read: Option<Found>,
    },
}

impl fmt::Display for MixerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open { device, detail } => {
                write!(f, "the mixer of {device} could not be read: {detail}")
            }
            Self::Refused { name, why, found } => {
                write!(f, "the {name:?} elements: {why}; found ")?;
                if found.is_empty() {
                    return f.write_str("none");
                }
                for (i, element) in found.iter().enumerate() {
                    if i > 0 {
                        f.write_str("; ")?;
                    }
                    write!(f, "{element}")?;
                }
                Ok(())
            }
            Self::Write {
                name,
                index,
                volume_written: false,
                detail,
            } => write!(
                f,
                "the {name:?} element {index} refused its volume write: {detail}"
            ),
            Self::Write {
                name,
                index,
                volume_written: true,
                detail,
            } => write!(
                f,
                "the {name:?} element {index} took its volume and refused its switch write: \
                 {detail}"
            ),
            Self::ReadBackOpen { device, detail } => write!(
                f,
                "every element was written; the mixer of {device} could not be reopened \
                 to read them back: {detail}"
            ),
            Self::ReadBack { name, wrote, read } => {
                write!(
                    f,
                    "the {name:?} element {} was written {}{} and reads back ",
                    wrote.index,
                    wrote.figure,
                    if wrote.switch {
                        " with its switch on"
                    } else {
                        ""
                    },
                )?;
                match read {
                    Some(read) => write!(f, "{read}"),
                    None => f.write_str("absent"),
                }
            }
        }
    }
}

impl std::error::Error for MixerError {}

impl fmt::Display for Found {
    /// `index 0: volume 0 to 60 at [40, 40], switch [on, on]`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "index {}: ", self.index)?;
        match &self.volume {
            Some(v) => write!(f, "volume {} to {} at {:?}", v.min, v.max, v.values)?,
            None => f.write_str("no volume")?,
        }
        match &self.switch {
            Some(s) => {
                f.write_str(", switch [")?;
                for (i, on) in s.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    f.write_str(if *on { "on" } else { "off" })?;
                }
                f.write_str("]")
            }
            None => f.write_str(", no switch"),
        }
    }
}

/// The writes `asked` comes to on a card whose elements of that name are
/// `found`, in index order, or why it cannot be done. No I/O.
///
/// Refused, in this order: a count of figures other than the count of
/// elements (none found included); an element with no playback volume; a
/// figure outside its element's range. An element with no playback switch
/// gets its volume written and no switch write.
pub fn plan(asked: &Asked<'_>, found: &[Found]) -> Result<Vec<Write>, Refusal> {
    if asked.figures.len() != found.len() {
        return Err(Refusal::Count {
            figures: asked.figures.len(),
            elements: found.len(),
        });
    }
    let mut ordered: Vec<&Found> = found.iter().collect();
    ordered.sort_by_key(|element| element.index);
    let mut writes = Vec::with_capacity(ordered.len());
    for (element, &figure) in ordered.iter().zip(asked.figures) {
        let Some(volume) = &element.volume else {
            return Err(Refusal::NoVolume {
                index: element.index,
            });
        };
        if figure < volume.min || figure > volume.max {
            return Err(Refusal::OutOfRange {
                index: element.index,
                figure,
                min: volume.min,
                max: volume.max,
            });
        }
        writes.push(Write {
            index: element.index,
            figure,
            switch: element.switch.is_some(),
        });
    }
    Ok(writes)
}

/// Whether `read` holds what `write` wrote: every playback channel at the
/// figure, and every switch on where one was switched.
fn holds(write: &Write, read: &Found) -> bool {
    let volume = read
        .volume
        .as_ref()
        .is_some_and(|v| v.values.iter().all(|&value| value == write.figure));
    let switch = !write.switch || read.switch.as_ref().is_some_and(|s| s.iter().all(|&on| on));
    volume && switch
}

/// The card's mixer opened, `asked` planned, every write made and read back.
/// What was found and what was set, in index order, or the first failure.
///
/// The mixer is that of `hw:<card_index>`. The elements named `asked.name`
/// are taken in index order and [`plan`]ned; nothing is written when the
/// plan is refused. Each element's figure is written to all its playback
/// channels and its playback switch put on, element by element; a write the
/// card refuses ends the call, the elements before it written and the
/// failing element's volume too when only its switch was refused. Then a
/// mixer opened anew reads every element back; one that will not open or
/// read is [`MixerError::ReadBackOpen`], and an element that does not hold
/// its write fails the call.
pub fn set(card_index: u32, asked: &Asked<'_>) -> Result<Vec<Set>, MixerError> {
    let device = format!("hw:{card_index}");
    let open_error = |e: alsa::Error| MixerError::Open {
        device: device.clone(),
        detail: e.to_string(),
    };
    let (found, writes) = {
        let mixer = Mixer::new(&device, false).map_err(open_error)?;
        let found = elements(&mixer, asked.name).map_err(open_error)?;
        let writes = plan(asked, &found).map_err(|why| MixerError::Refused {
            name: asked.name.to_owned(),
            why,
            found: found.clone(),
        })?;
        for write in &writes {
            written(&mixer, asked.name, write).map_err(|(volume_written, e)| {
                MixerError::Write {
                    name: asked.name.to_owned(),
                    index: write.index,
                    volume_written,
                    detail: e.to_string(),
                }
            })?;
        }
        (found, writes)
    };
    let reopen_error = |e: alsa::Error| MixerError::ReadBackOpen {
        device: device.clone(),
        detail: e.to_string(),
    };
    let mixer = Mixer::new(&device, false).map_err(reopen_error)?;
    let read = elements(&mixer, asked.name).map_err(reopen_error)?;
    let mut sets = Vec::with_capacity(writes.len());
    for write in writes {
        let back = read.iter().find(|r| r.index == write.index);
        match back {
            Some(back) if holds(&write, back) => sets.push(Set {
                found: found
                    .iter()
                    .find(|f| f.index == write.index)
                    .expect("each write is of an element found")
                    .clone(),
                set: back.clone(),
            }),
            _ => {
                return Err(MixerError::ReadBack {
                    name: asked.name.to_owned(),
                    wrote: write,
                    read: back.cloned(),
                });
            }
        }
    }
    Ok(sets)
}

/// The playback channels the simple mixer names, in its order.
const CHANNELS: [SelemChannelId; 9] = [
    SelemChannelId::FrontLeft,
    SelemChannelId::FrontRight,
    SelemChannelId::RearLeft,
    SelemChannelId::RearRight,
    SelemChannelId::FrontCenter,
    SelemChannelId::Woofer,
    SelemChannelId::SideLeft,
    SelemChannelId::SideRight,
    SelemChannelId::RearCenter,
];

/// The simple elements of `mixer` named `name`, as found, in index order.
fn elements(mixer: &Mixer, name: &str) -> Result<Vec<Found>, alsa::Error> {
    let mut found = Vec::new();
    for selem in mixer.iter().filter_map(Selem::new) {
        let id = selem.get_id();
        if id.get_name()? != name {
            continue;
        }
        let channels: Vec<SelemChannelId> = CHANNELS
            .into_iter()
            .filter(|&c| selem.has_playback_channel(c))
            .collect();
        let volume = if selem.has_playback_volume() {
            let (min, max) = selem.get_playback_volume_range();
            let values = channels
                .iter()
                .map(|&c| selem.get_playback_volume(c))
                .collect::<Result<_, _>>()?;
            Some(Volume { min, max, values })
        } else {
            None
        };
        let switch = if selem.has_playback_switch() {
            let values = channels
                .iter()
                .map(|&c| selem.get_playback_switch(c).map(|v| v != 0))
                .collect::<Result<_, _>>()?;
            Some(values)
        } else {
            None
        };
        found.push(Found {
            index: id.get_index(),
            volume,
            switch,
        });
    }
    found.sort_by_key(|element| element.index);
    Ok(found)
}

/// `write` made on the element of `mixer` named `name` at its index. A
/// failure carries whether the element's volume was written before it.
fn written(mixer: &Mixer, name: &str, write: &Write) -> Result<(), (bool, alsa::Error)> {
    for selem in mixer.iter().filter_map(Selem::new) {
        let id = selem.get_id();
        if id.get_name().map_err(|e| (false, e))? != name || id.get_index() != write.index {
            continue;
        }
        selem
            .set_playback_volume_all(write.figure)
            .map_err(|e| (false, e))?;
        if write.switch {
            selem.set_playback_switch_all(1).map_err(|e| (true, e))?;
        }
        return Ok(());
    }
    unreachable!("each write is of an element found on this mixer")
}

#[cfg(test)]
mod tests;
