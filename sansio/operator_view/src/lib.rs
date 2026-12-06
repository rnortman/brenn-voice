//! The operator's view: event lines turned into lines a person reads, and a
//! summary of the run's health kept from them.
//!
//! A [`View`] is handed event lines, `{"ts_ms":…,"event":…,…}` one at a
//! time, from any number of writers: a process's stdout and its turn record
//! alike. It appends to a caller's `String` what it shows of each, keeps the
//! health of the run, one [`Item`] at a time, and says when an item's state
//! changes. It reads no clock and no file: every time it shows is a line's.
//!
//! Every event name is of one of three classes. A told name is shown as a
//! sentence read from named fields. A quiet name is read into the health
//! and not shown. Every other name is plain: shown as `<event> key=value …`,
//! every field but `ts_ms` and `event` in the order of the keys' bytes, the
//! four address keys together as `@<stream_key>:<start_frame>..<end_frame>`.
//! A length of capture frames is shown in seconds at the run's nominal rate,
//! from the first of `turn_record_started`, `turn_pipeline_started` and
//! `capture_started` to name one, and in frames, marked `fr`, before; a
//! play's frames at the playback device's granted rate.
//!
//! A line the view cannot read is never hidden. Text that is not an event
//! line is shown as such. A line whose rule finds a field it reads absent or
//! of another type is shown plain and flagged, and the health is not moved
//! by it. Either puts the `view` item in trouble.
//!
//! **Clocks:** `ts_ms` is the wall clock of whichever host wrote the line,
//! read when the line was written, and may step; the view shows it, in UTC,
//! and orders nothing by it. A span or an index it shows is of the stream
//! the line names, in the epoch the line names; a length in seconds is that
//! many frames at the stream's nominal rate, and no actual time. Nothing of
//! one stream is compared with another's, and the view is told no clock's
//! relation to any other. Lines are taken in the order handed, from any
//! number of writers; what a line means for the health does not depend on
//! which writer wrote it.

mod health;
mod read;
mod rules;
mod text;
mod told;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod told_tests;

use health::Health;
use read::Ev;
use rules::{FAMILY_WIDTH, Outcome};

/// Whether [`View::line`] shows a line or only reads it into the health.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    /// Shown, with the `health:` line after it where a state changed.
    Yes,
    /// Read into the health; nothing is written.
    HealthOnly,
}

/// A fact of the reader's own, not of any event line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Note<'a> {
    /// Lines the reader dropped unread.
    NotShown { lines: u64 },
    /// Files of a series between `after_seq` and `first_seq` were gone.
    Skipped { after_seq: u32, first_seq: u32 },
    /// The file `seq` ended mid-line and a later file followed it.
    Torn { seq: u32 },
    /// The reader moved to the next run's record, `record_id`.
    NextRun { run: u32, record_id: &'a str },
    /// There is no record to read yet.
    NoRecordYet,
    /// The reader's input ended.
    InputEnded,
}

/// One item of the health, in the order the health is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    Run,
    Capture,
    Bus,
    Channels,
    Wakes,
    Transcription,
    Turns,
    Brain,
    Synthesis,
    Playback,
    Announcements,
    Record,
    Alerts,
    Stop,
    View,
}

impl Item {
    /// Every item, in the order the health is shown.
    pub const ALL: [Item; 15] = [
        Item::Run,
        Item::Capture,
        Item::Bus,
        Item::Channels,
        Item::Wakes,
        Item::Transcription,
        Item::Turns,
        Item::Brain,
        Item::Synthesis,
        Item::Playback,
        Item::Announcements,
        Item::Record,
        Item::Alerts,
        Item::Stop,
        Item::View,
    ];

    /// The item's word in the health.
    pub fn name(self) -> &'static str {
        match self {
            Item::Run => "run",
            Item::Capture => "capture",
            Item::Bus => "bus",
            Item::Channels => "channels",
            Item::Wakes => "wakes",
            Item::Transcription => "transcription",
            Item::Turns => "turns",
            Item::Brain => "brain",
            Item::Synthesis => "synthesis",
            Item::Playback => "playback",
            Item::Announcements => "announcements",
            Item::Record => "record",
            Item::Alerts => "alerts",
            Item::Stop => "stop",
            Item::View => "view",
        }
    }
}

/// An item's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// No line of the item's own has arrived.
    Unseen,
    Ok,
    Trouble,
}

impl State {
    fn word(self) -> &'static str {
        match self {
            State::Unseen => "unseen",
            State::Ok => "ok",
            State::Trouble => "TROUBLE",
        }
    }
}

/// What the view counts of its own reading: the `view` item.
#[derive(Clone, Debug, Default)]
struct Reading {
    lines: u64,
    not_event: u64,
    unreadable: u64,
    not_shown: u64,
    skipped: u64,
    torn: u64,
}

/// The rendering and the health of one run, kept from the event lines
/// handed to it. See the crate's documentation for its clocks.
#[derive(Debug, Default)]
pub struct View {
    health: Health,
    reading: Reading,
    noted: bool,
    last_ts: Option<u64>,
    last_day: Option<u64>,
}

const TIME_WIDTH: usize = 12;

impl View {
    pub fn new() -> View {
        View::default()
    }

    /// One event line's text, without its newline, from any writer. Appends
    /// what it shows to `out`, each line ending in a newline: a day line
    /// where the line's UTC day is not the last shown line's, the line, and
    /// after it the `health:` line where an item's state changed. Nothing
    /// under [`Shown::HealthOnly`].
    pub fn line(&mut self, text: &str, shown: Shown, out: &mut String) {
        let before = self.words();
        self.reading.lines += 1;
        let Some(ev) = Ev::parse(text) else {
            self.reading.not_event += 1;
            if shown == Shown::Yes {
                view_line(
                    &format!("not an event line: {}", text::first_chars(text, 120)),
                    out,
                );
                self.changed(&before, out);
            }
            return;
        };
        self.last_ts = Some(ev.ts_ms);
        // A rule that misses leaves the health as it was; a sentence that
        // misses after its rule moved the health puts back this copy. A
        // quiet name has no sentence and needs none.
        let saved = (!rules::is_quiet(&ev.name)).then(|| self.health.clone());
        let mut starts_over = Vec::new();
        // The sentence is built under `HealthOnly` too: its reads decide
        // whether the line is readable, whether or not it is shown.
        let read = rules::apply(&mut self.health, &ev, &mut starts_over).and_then(|outcome| {
            Ok(match outcome {
                Outcome::Quiet => None,
                Outcome::Shown => Some(match told::sentence(&ev, &self.health)? {
                    Some(sentence) => sentence,
                    None => text::plain(&ev.name, &ev.fields),
                }),
            })
        });
        let (shown_text, flag) = match read {
            Ok(shown_text) => (shown_text, None),
            Err(miss) => {
                if let Some(saved) = saved {
                    self.health = saved;
                }
                starts_over.clear();
                self.reading.unreadable += 1;
                let flag = format!("{}: no {} as expected", ev.name, miss.0);
                (Some(text::plain(&ev.name, &ev.fields)), Some(flag))
            }
        };
        self.health.first_ts.get_or_insert(ev.ts_ms);
        self.health.last_ts = Some(ev.ts_ms);
        if shown == Shown::HealthOnly {
            return;
        }
        for s in &starts_over {
            view_line(s, out);
        }
        if let Some(shown_text) = shown_text {
            let day = text::day_number(ev.ts_ms);
            if self.last_day != Some(day) {
                self.last_day = Some(day);
                out.push_str(&format!("-- {} UTC --\n", text::date(day)));
            }
            out.push_str(&format!(
                "{} {:FAMILY_WIDTH$} {}\n",
                text::clock(ev.ts_ms),
                rules::family(&ev),
                text::term_safe(&shown_text)
            ));
        }
        if let Some(flag) = flag {
            view_line(&flag, out);
        }
        self.changed(&before, out);
    }

    /// A fact of the reader's own, shown as a `view` line and counted in
    /// the `view` item where it is a loss: lines not shown, files skipped,
    /// a torn file. [`Note::NextRun`] names a record id, which starts the
    /// health over where it is not the one held. The `health:` line follows
    /// where an item's state changed.
    pub fn note(&mut self, note: Note<'_>, out: &mut String) {
        let before = self.words();
        self.noted = true;
        let text = match note {
            Note::NotShown { lines } => {
                self.reading.not_shown += lines;
                format!("{lines} lines not shown")
            }
            Note::Skipped {
                after_seq,
                first_seq,
            } => {
                self.reading.skipped +=
                    u64::from(first_seq.saturating_sub(after_seq.saturating_add(1)));
                format!(
                    "files after {after_seq} and before {first_seq} were gone unread; reading goes on at {first_seq}"
                )
            }
            Note::Torn { seq } => {
                self.reading.torn += 1;
                format!("file {seq} ends mid-line; its tail is left out")
            }
            Note::NextRun { run, record_id } => {
                let text = format!("run {run} opened, record {record_id}; following it");
                view_line(&text, out);
                if let Some(s) = self.health.adopt(record_id) {
                    view_line(&s, out);
                }
                self.changed(&before, out);
                return;
            }
            Note::NoRecordYet => "no record yet; waiting for one".to_owned(),
            Note::InputEnded => "input ended".to_owned(),
        };
        view_line(&text, out);
        self.changed(&before, out);
    }

    /// The whole health: a heading with the time of the last line read,
    /// then one line an item, each with its state word and figures.
    pub fn health(&self, out: &mut String) {
        match self.last_ts {
            Some(ts) => out.push_str(&format!(
                "-- health at {} UTC, the last line read --\n",
                text::clock(ts)
            )),
            None => out.push_str("-- health: no line read --\n"),
        }
        for (item, state) in self.states() {
            out.push_str(&format!(
                "  {:13} {:7} · {}\n",
                item.name(),
                state.word(),
                text::term_safe(&self.figures(item))
            ));
        }
    }

    /// Every item with its state, in [`Item::ALL`]'s order.
    pub fn states(&self) -> impl Iterator<Item = (Item, State)> + '_ {
        Item::ALL.into_iter().map(|item| (item, self.state(item)))
    }

    /// The state of `item`.
    pub fn state(&self, item: Item) -> State {
        if item != Item::View {
            return self.health.state(item);
        }
        let r = &self.reading;
        if r.lines == 0 && !self.noted {
            State::Unseen
        } else if r.not_event + r.unreadable + r.not_shown + r.skipped + r.torn > 0 {
            State::Trouble
        } else {
            State::Ok
        }
    }

    fn figures(&self, item: Item) -> String {
        if item != Item::View {
            return self.health.figures(item);
        }
        let r = &self.reading;
        format!(
            "lines read {} · not event lines {} · could not read {} · not shown {} · files skipped {} · torn files {}",
            r.lines, r.not_event, r.unreadable, r.not_shown, r.skipped, r.torn
        )
    }

    fn words(&self) -> [State; 15] {
        Item::ALL.map(|item| self.state(item))
    }

    /// The `health:` line, where any item's state differs from `before`.
    fn changed(&self, before: &[State; 15], out: &mut String) {
        if self.words() == *before {
            return;
        }
        let seen: Vec<String> = self
            .states()
            .filter(|(_, s)| *s != State::Unseen)
            .map(|(item, s)| format!("{} {}", item.name(), s.word()))
            .collect();
        out.push_str(&format!("health: {}\n", seen.join(" · ")));
    }
}

fn view_line(text: &str, out: &mut String) {
    out.push_str(&format!(
        "{:TIME_WIDTH$} {:FAMILY_WIDTH$} {}\n",
        "",
        "view",
        text::term_safe(text)
    ));
}
