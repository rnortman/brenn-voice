//! The health of one run: what each item has seen, its figures, and whether
//! it is in trouble.

use std::collections::BTreeMap;

use crate::text::{Tally, clock};
use crate::{Item, State};

/// Everything the health holds of one run. A start-over replaces it whole.
#[derive(Clone, Debug, Default)]
pub(crate) struct Health {
    /// The run's record id, from the first source that named one.
    pub(crate) record_id: Option<String>,
    /// A `capture_started` has been read in this run.
    pub(crate) capture_started: bool,
    pub(crate) first_ts: Option<u64>,
    pub(crate) last_ts: Option<u64>,
    /// The capture's nominal rate, from the first line of the run that
    /// names one.
    pub(crate) rate_hz: Option<u64>,
    /// The playback device's granted rate, from the last play started.
    pub(crate) play_rate_hz: Option<u64>,
    pub(crate) run: Run,
    pub(crate) capture: Capture,
    pub(crate) bus: Bus,
    pub(crate) channels: BTreeMap<String, Channel>,
    pub(crate) wakes: Wakes,
    pub(crate) transcription: Transcription,
    pub(crate) turns: Turns,
    pub(crate) brain: Brain,
    pub(crate) synthesis: Synthesis,
    pub(crate) playback: Playback,
    pub(crate) announcements: Announcements,
    pub(crate) record: Record,
    pub(crate) alerts: Alerts,
    pub(crate) stop: Stop,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Run {
    pub(crate) seen: bool,
    pub(crate) pod: Option<String>,
    pub(crate) room: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Capture {
    /// A stdout line of the capture's has been read.
    pub(crate) seen: bool,
    pub(crate) failed: bool,
    pub(crate) stopped: bool,
    pub(crate) frames: Option<u64>,
    pub(crate) level_ts: Option<u64>,
    pub(crate) levels: Vec<(String, Option<f64>)>,
    pub(crate) gaps: u64,
    pub(crate) late: u64,
    pub(crate) last_gap_cause: Option<String>,
    pub(crate) discontinuities: u64,
    pub(crate) blocks_dropped_queue_full: u64,
    pub(crate) blocks_dropped_catching_up: u64,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Bus {
    pub(crate) seen: bool,
    pub(crate) attached: bool,
    pub(crate) since_ts: u64,
    pub(crate) losses: u64,
    pub(crate) alert_granted: Option<bool>,
    pub(crate) ended: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Channel {
    Listening,
    Unavailable,
    Unknown,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Wakes {
    pub(crate) seen: bool,
    pub(crate) claims: u64,
    pub(crate) requests: u64,
    pub(crate) grants: u64,
    pub(crate) refusals: u64,
    pub(crate) drops: Tally,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Transcription {
    pub(crate) seen: bool,
    pub(crate) asked: u64,
    pub(crate) forgone: u64,
    pub(crate) heard: u64,
    pub(crate) failed: Tally,
    pub(crate) declined: Tally,
    pub(crate) last_failed: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Turns {
    pub(crate) seen: bool,
    pub(crate) started: u64,
    pub(crate) answered: Tally,
    pub(crate) open: Option<String>,
    pub(crate) replies_dropped: u64,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Brain {
    pub(crate) seen: bool,
    pub(crate) sent: u64,
    pub(crate) replies: u64,
    pub(crate) announcements: u64,
    /// Deliveries dropped and messages refused, under their reasons.
    pub(crate) dropped: Tally,
    pub(crate) failed: Tally,
    pub(crate) commands: u64,
    pub(crate) last_utterance_failed: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Synthesis {
    pub(crate) seen: bool,
    pub(crate) made: u64,
    pub(crate) failed: Tally,
    pub(crate) clipped: u64,
    pub(crate) last_failed: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Playback {
    pub(crate) seen: bool,
    pub(crate) started: u64,
    pub(crate) ended: Tally,
    pub(crate) underruns: u64,
    pub(crate) rejected: u64,
    pub(crate) evicted: u64,
    pub(crate) failed: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Announcements {
    pub(crate) seen: bool,
    pub(crate) taken: u64,
    pub(crate) dropped: u64,
    pub(crate) ended: Tally,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Record {
    /// A stdout line of the record's has been read.
    pub(crate) seen: bool,
    pub(crate) in_record: u64,
    pub(crate) turn_pruned: u64,
    pub(crate) capture_pruned: u64,
    pub(crate) checkpoints_pruned: u64,
    pub(crate) written: u64,
    pub(crate) last_file: Option<String>,
    pub(crate) failed: u64,
    pub(crate) last_failed: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Alerts {
    pub(crate) seen: bool,
    pub(crate) handed: u64,
    pub(crate) not_handed: u64,
    pub(crate) not_raised: u64,
    pub(crate) last: Option<(String, String)>,
    pub(crate) last_failed: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Stop {
    pub(crate) seen: bool,
    pub(crate) trouble: bool,
    pub(crate) reason: Option<String>,
}

fn word(seen: bool, trouble: bool) -> State {
    match (seen, trouble) {
        (false, _) => State::Unseen,
        (true, false) => State::Ok,
        (true, true) => State::Trouble,
    }
}

fn opt<T: std::fmt::Display>(v: &Option<T>) -> String {
    v.as_ref()
        .map_or_else(|| "-".to_owned(), ToString::to_string)
}

impl Health {
    /// A record id named by `capture_started`, `turn_record_started` or a
    /// reader's next run. The first gives the health its run; another than
    /// the one held starts the health over, and the text saying so is
    /// returned.
    pub(crate) fn adopt(&mut self, id: &str) -> Option<String> {
        match &self.record_id {
            None => {
                self.record_id = Some(id.to_owned());
                None
            }
            Some(held) if held == id => None,
            Some(_) => {
                *self = Health::default();
                self.record_id = Some(id.to_owned());
                Some(format!("another run, record {id}: the health starts over"))
            }
        }
    }

    /// A `capture_started` with no record id: the health starts over where
    /// it has already read a `capture_started`.
    pub(crate) fn capture_without_id(&mut self) -> Option<String> {
        if !self.capture_started {
            return None;
        }
        *self = Health::default();
        Some("another capture, with no record id: the health starts over".to_owned())
    }

    /// The state of every item but `view`, which is the reader's.
    pub(crate) fn state(&self, item: Item) -> State {
        match item {
            Item::Run => word(self.run.seen, false),
            Item::Capture => word(self.capture.seen, self.capture.failed),
            Item::Bus => word(
                self.bus.seen,
                !self.bus.attached || self.bus.ended.is_some(),
            ),
            Item::Channels => word(
                !self.channels.is_empty(),
                self.channels.values().any(|c| *c == Channel::Unavailable),
            ),
            Item::Wakes => word(self.wakes.seen, false),
            Item::Transcription => word(self.transcription.seen, self.transcription.last_failed),
            Item::Turns => word(self.turns.seen, false),
            Item::Brain => word(self.brain.seen, self.brain.last_utterance_failed),
            Item::Synthesis => word(self.synthesis.seen, self.synthesis.last_failed),
            Item::Playback => word(self.playback.seen, self.playback.failed.is_some()),
            Item::Announcements => word(self.announcements.seen, false),
            Item::Record => word(self.record.seen, self.record.last_failed),
            Item::Alerts => word(self.alerts.seen, self.alerts.last_failed),
            Item::Stop => word(self.stop.seen, self.stop.trouble),
            Item::View => unreachable!("the view item is the reader's"),
        }
    }

    /// The figures of every item but `view`, as shown in the block; for
    /// `capture` and `record` while unseen, the count of their record lines.
    pub(crate) fn figures(&self, item: Item) -> String {
        match item {
            Item::Run => format!(
                "record {} · pod {} · room {} · first {} · last {}",
                opt(&self.record_id),
                opt(&self.run.pod),
                opt(&self.run.room),
                opt(&self.first_ts.map(clock)),
                opt(&self.last_ts.map(clock)),
            ),
            Item::Capture if !self.capture.seen => {
                format!("{} discontinuities", self.capture.discontinuities)
            }
            Item::Capture => {
                let c = &self.capture;
                let mut s = format!("frames {}", opt(&c.frames));
                if c.stopped {
                    s.push_str(" · stopped");
                }
                if let Some(ts) = c.level_ts {
                    s.push_str(&format!(" · level at {}", clock(ts)));
                    for (role, rms) in &c.levels {
                        match rms {
                            Some(db) => s.push_str(&format!(" {role} {db:.1} dBFS")),
                            None => s.push_str(&format!(" {role} -")),
                        }
                    }
                }
                s.push_str(&format!(
                    " · gaps {} · late {} · last gap {} · discontinuities {} · blocks dropped \
                     queue full {} · blocks dropped catching up {}",
                    c.gaps,
                    c.late,
                    opt(&c.last_gap_cause),
                    c.discontinuities,
                    c.blocks_dropped_queue_full,
                    c.blocks_dropped_catching_up
                ));
                s
            }
            Item::Bus => {
                let b = &self.bus;
                let now = match (&b.ended, b.attached) {
                    _ if !b.seen => "-".to_owned(),
                    (Some(cause), _) => format!("ended ({cause}) since {}", clock(b.since_ts)),
                    (None, true) => format!("attached since {}", clock(b.since_ts)),
                    (None, false) => format!("detached since {}", clock(b.since_ts)),
                };
                format!(
                    "{now} · losses {} · alert granted {}",
                    b.losses,
                    opt(&b.alert_granted)
                )
            }
            Item::Channels => {
                let each: Vec<String> = self
                    .channels
                    .iter()
                    .map(|(name, c)| {
                        let how = match c {
                            Channel::Listening => "listening",
                            Channel::Unavailable => "unavailable",
                            Channel::Unknown => "unknown",
                        };
                        format!("{name} {how}")
                    })
                    .collect();
                each.join(", ")
            }
            Item::Wakes => {
                let w = &self.wakes;
                format!(
                    "claims {} · requests {} · grants {} · refusals {} · drops {}",
                    w.claims, w.requests, w.grants, w.refusals, w.drops
                )
            }
            Item::Transcription => {
                let t = &self.transcription;
                format!(
                    "asked {} · forgone {} · heard {} · failed {} · declined {}",
                    t.asked, t.forgone, t.heard, t.failed, t.declined
                )
            }
            Item::Turns => {
                let t = &self.turns;
                format!(
                    "started {} · answered {} · open {} · replies dropped {}",
                    t.started,
                    t.answered,
                    opt(&t.open),
                    t.replies_dropped
                )
            }
            Item::Brain => {
                let b = &self.brain;
                format!(
                    "utterances sent {} · replies read {} · announcements read {} · deliveries dropped or refused {} · publishes failed {} · commands {}",
                    b.sent, b.replies, b.announcements, b.dropped, b.failed, b.commands
                )
            }
            Item::Synthesis => {
                let s = &self.synthesis;
                format!(
                    "made {} · failed {} · clipped samples {}",
                    s.made, s.failed, s.clipped
                )
            }
            Item::Playback => {
                let p = &self.playback;
                let mut s = format!(
                    "started {} · ended {} · underruns {} · rejected {} · evicted {}",
                    p.started, p.ended, p.underruns, p.rejected, p.evicted
                );
                if let Some(reason) = &p.failed {
                    s.push_str(&format!(" · failed ({reason})"));
                }
                s
            }
            Item::Announcements => {
                let a = &self.announcements;
                format!(
                    "taken {} · dropped {} · ended {}",
                    a.taken, a.dropped, a.ended
                )
            }
            Item::Record if !self.record.seen => {
                format!("{} checkpoints", self.record.in_record)
            }
            Item::Record => {
                let r = &self.record;
                format!(
                    "record files deleted {} · capture files deleted {} · checkpoints in the record {} · checkpoints written {} (last {}) · deleted {} · failed {}",
                    r.turn_pruned,
                    r.capture_pruned,
                    r.in_record,
                    r.written,
                    opt(&r.last_file),
                    r.checkpoints_pruned,
                    r.failed
                )
            }
            Item::Alerts => {
                let a = &self.alerts;
                let last = match &a.last {
                    Some((severity, title)) => {
                        format!("{severity} {}", serde_json::Value::from(title.as_str()))
                    }
                    None => "-".to_owned(),
                };
                format!(
                    "handed off {} · not handed off {} · not raised {} · last {last}",
                    a.handed, a.not_handed, a.not_raised
                )
            }
            Item::Stop => opt(&self.stop.reason),
            Item::View => unreachable!("the view item is the reader's"),
        }
    }
}
