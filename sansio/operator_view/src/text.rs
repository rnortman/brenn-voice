//! Text helpers: times from a stamp, terminal-safe text, plain rendering and
//! counts by name.

use std::collections::BTreeMap;
use std::fmt;

use serde_json::{Map, Value};

const DAY_MS: u64 = 86_400_000;

/// The UTC day a stamp in milliseconds since the Unix epoch falls on.
pub(crate) fn day_number(ts_ms: u64) -> u64 {
    ts_ms / DAY_MS
}

/// `HH:MM:SS.mmm` of a stamp in milliseconds since the Unix epoch, in UTC.
pub(crate) fn clock(ts_ms: u64) -> String {
    let ms = ts_ms % DAY_MS;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

/// `YYYY-MM-DD` of a UTC day counted from 1970-01-01, by the proleptic
/// Gregorian calendar.
pub(crate) fn date(day: u64) -> String {
    let z = day as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// `text` with every control character, C0, DEL and C1, written as its
/// JSON escape, so nothing shown can move a terminal's cursor.
pub(crate) fn term_safe(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let n = u32::from(c);
        if n < 0x20 || (0x7f..=0x9f).contains(&n) {
            out.push_str(&format!("\\u{n:04x}"));
        } else {
            out.push(c);
        }
    }
    out
}

/// The first `n` characters of `text`.
pub(crate) fn first_chars(text: &str, n: usize) -> &str {
    match text.char_indices().nth(n) {
        Some((at, _)) => &text[..at],
        None => text,
    }
}

const ADDRESS: [&str; 4] = ["stream_key", "epoch_id", "start_frame", "end_frame"];

/// A line rendered plain: `<event> key=value …`, every field but `ts_ms`
/// and `event` in the order of the keys' bytes, each value as compact JSON,
/// and the four address keys, where all four are there, as
/// `@<stream_key>:<start_frame>..<end_frame>` first.
pub(crate) fn plain(event: &str, fields: &Map<String, Value>) -> String {
    let mut out = String::from(event);
    let address = ADDRESS.iter().all(|k| fields.contains_key(*k));
    if address {
        out.push_str(&format!(
            " @{}:{}..{}",
            fields["stream_key"], fields["start_frame"], fields["end_frame"]
        ));
    }
    for (key, value) in fields {
        if key == "ts_ms" || key == "event" || (address && ADDRESS.contains(&key.as_str())) {
            continue;
        }
        out.push_str(&format!(" {key}={value}"));
    }
    out
}

/// Counts by name, shown in the order of the names.
#[derive(Clone, Debug, Default)]
pub(crate) struct Tally(BTreeMap<String, u64>);

impl Tally {
    pub(crate) fn add(&mut self, name: &str) {
        *self.0.entry(name.to_owned()).or_default() += 1;
    }
}

impl fmt::Display for Tally {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            return f.write_str("none");
        }
        for (i, (name, n)) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            write!(f, "{name} {n}")?;
        }
        Ok(())
    }
}
