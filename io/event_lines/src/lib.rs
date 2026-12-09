//! JSON event lines: `{"ts_ms", "event", ...fields}`, one event per line.
//!
//! One owner of the envelope, so every process that narrates itself in event
//! lines speaks one dialect, and a consumer reads any of them off the same two
//! keys. [`Lines`] writes them; [`note`] writes a line of prose to stderr.
//!
//! An I/O library: it reads the wall clock and writes.
//!
//! `ts_ms` is the wall clock of the host that wrote the line, in
//! milliseconds: a diagnostic stamp on no stream's clock, which may step.

use std::fmt;
use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use brenn_stage::{Address, EpochId};
use serde::{Serialize, Serializer};

/// The wire envelope: `ts_ms` and `event` first, then the caller's fields
/// flattened in. `fields` must serialize to a JSON object.
#[derive(Serialize)]
struct Envelope<'a, T: Serialize> {
    ts_ms: u64,
    event: &'a str,
    #[serde(flatten)]
    fields: T,
}

/// Serialize one event into the envelope at a caller-supplied `ts_ms`.
///
/// The stamp is the caller's: a caller teeing one event to two sinks stamps once
/// and hands both the same reading, and a caller with a clock domain of its own
/// stamps from that rather than from this crate's wall clock. Callers with
/// neither concern use [`now_ms`].
///
/// A serialization failure — including a `fields` that is not a JSON object, and
/// so cannot be flattened — yields a self-describing `jsonl_encode_error` line
/// naming the event that produced it, so the miss is visible rather than silent.
/// The fallback is built through serde too: interpolating a serde error into a
/// hand-written literal could itself emit malformed JSON.
pub fn format_line_at<T: Serialize>(ts_ms: u64, event: &str, fields: &T) -> String {
    match serde_json::to_string(&Envelope {
        ts_ms,
        event,
        fields,
    }) {
        Ok(line) => line,
        Err(err) => serde_json::json!({
            "ts_ms": ts_ms,
            "event": "jsonl_encode_error",
            "target": event,
            "detail": err.to_string(),
        })
        .to_string(),
    }
}

/// Milliseconds since the UNIX epoch, or 0 on a clock reading before it — a
/// stamp is a diagnostic aid, never a reason to refuse a line. This host's
/// wall clock, on no stream's clock.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_millis() as u64)
        .unwrap_or(0)
}

/// Writes event lines. A writer the reader has closed does not stop the caller:
/// the first failed write is noted on stderr and kept, and later lines are not
/// attempted.
pub struct Lines<W: Write> {
    program: &'static str,
    w: W,
    /// The text of the error the first failed write met.
    broken: Option<String>,
}

impl<W: Write> Lines<W> {
    /// Lines on `w`, named `program` in its notes: the program, and which of
    /// its writers where it has more than one.
    pub fn new(program: &'static str, w: W) -> Self {
        Lines {
            program,
            w,
            broken: None,
        }
    }

    /// Write one line, stamped with [`now_ms`], and flush it.
    pub fn emit<T: Serialize>(&mut self, event: &str, fields: &T) {
        if self.broken.is_some() {
            return;
        }
        let line = format_line_at(now_ms(), event, fields);
        let written = writeln!(self.w, "{line}").and_then(|()| self.w.flush());
        if let Err(e) = written {
            self.broken = Some(e.to_string());
            note(
                self.program,
                format_args!(
                    "writing event lines failed ({e}); no further lines are written, and the \
                     program goes on"
                ),
            );
        }
    }

    /// The text of the error the first failed write met, or `None` while
    /// every write has succeeded. No line after that write was written.
    pub fn failure(&self) -> Option<&str> {
        self.broken.as_deref()
    }

    pub fn into_inner(self) -> W {
        self.w
    }
}

/// Serializes an epoch's identity as an event line's `epoch_id`: 16
/// lowercase hex digits, the form a frame log's header gives it, so a line
/// and a record name one epoch alike. For
/// `#[serde(serialize_with = "event_lines::epoch_id")]`.
pub fn epoch_id<S: Serializer>(epoch: &EpochId, s: S) -> Result<S::Ok, S::Error> {
    s.collect_str(&epoch_text(*epoch))
}

/// An epoch's identity as an event line's `epoch_id` states it, as text:
/// what [`epoch_id`] writes.
pub fn epoch_text(epoch: EpochId) -> String {
    format!("{:016x}", epoch.0)
}

/// The epoch whose identity `text` states as [`epoch_id`] writes it: exactly
/// 16 lowercase hex digits; `None` for any other text.
pub fn parse_epoch_id(text: &str) -> Option<EpochId> {
    if text.len() != 16
        || !text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    u64::from_str_radix(text, 16).ok().map(EpochId)
}

/// A frame address as an event line's fields: `stream_key`, `epoch_id` (as
/// [`epoch_id`] prints it), `start_frame` and `end_frame`, in that order, so
/// every line about a span of frames names it alike. For
/// `#[serde(flatten)]` in a line's fields.
///
/// **Clocks:** the frames are of the address's stream's clock in its epoch;
/// nothing is re-stamped.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct AddressLine {
    stream_key: u32,
    #[serde(serialize_with = "epoch_id")]
    epoch_id: EpochId,
    start_frame: u64,
    end_frame: u64,
}

impl AddressLine {
    pub fn of(address: &Address) -> AddressLine {
        AddressLine {
            stream_key: address.stream.0,
            epoch_id: address.epoch,
            start_frame: address.span.start(),
            end_frame: address.span.end(),
        }
    }
}

/// One line of prose on stderr, prefixed with `program`. A stderr that cannot be
/// written (its reader gone) is ignored: prose never stops the program or costs
/// it a line on stdout.
pub fn note(program: &str, args: fmt::Arguments<'_>) {
    let _ = writeln!(std::io::stderr(), "{program}: {args}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn parsed(line: &str) -> Value {
        serde_json::from_str(line).expect("the envelope is JSON")
    }

    #[test]
    fn the_envelope_carries_the_stamp_the_event_and_the_flattened_fields() {
        let line = parsed(&format_line_at(
            1_700_000_000_123,
            "segment_opened",
            &json!({ "segment_id": 7, "is_resume": false }),
        ));
        assert_eq!(line["ts_ms"], 1_700_000_000_123u64);
        assert_eq!(line["event"], "segment_opened");
        assert_eq!(line["segment_id"], 7);
        assert_eq!(line["is_resume"], false);
    }

    #[test]
    fn after_a_failed_write_no_line_is_attempted_and_it_says_so() {
        struct Fails(usize);
        impl Write for Fails {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                self.0 += 1;
                Err(std::io::Error::other(format!(
                    "closed at attempt {}",
                    self.0
                )))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut lines = Lines::new("test", Fails(0));
        assert_eq!(lines.failure(), None);
        lines.emit("first", &json!({}));
        assert_eq!(lines.failure(), Some("closed at attempt 1"));
        let attempts = lines.w.0;
        lines.emit("second", &json!({}));
        assert_eq!(lines.failure(), Some("closed at attempt 1"));
        assert_eq!(lines.into_inner().0, attempts);

        let mut lines = Lines::new("test", Vec::new());
        lines.emit("written", &json!({}));
        assert_eq!(lines.failure(), None);
    }

    #[test]
    fn a_typed_struct_flattens_like_a_map() {
        #[derive(Serialize)]
        struct Fields<'a> {
            pod_id: &'a str,
        }
        let line = parsed(&format_line_at(
            0,
            "conn_hello",
            &Fields {
                pod_id: "pod-a1b2c3",
            },
        ));
        assert_eq!(line["pod_id"], "pod-a1b2c3");
    }

    #[test]
    fn an_address_flattens_in_its_order_before_the_fields_after_it() {
        #[derive(Serialize)]
        struct Fields {
            #[serde(flatten)]
            at: AddressLine,
            mic: usize,
        }
        let address = brenn_stage::Address {
            stream: brenn_stage::StreamKey(3),
            epoch: EpochId(0xab),
            span: brenn_stage::Span::new(10, 20).unwrap(),
        };
        let line = format_line_at(
            5,
            "e",
            &Fields {
                at: AddressLine::of(&address),
                mic: 1,
            },
        );
        assert_eq!(
            line,
            r#"{"ts_ms":5,"event":"e","stream_key":3,"epoch_id":"00000000000000ab","start_frame":10,"end_frame":20,"mic":1}"#
        );
    }

    #[test]
    fn fields_that_cannot_flatten_yield_a_visible_encode_error() {
        // A bare value has no keys to flatten, so the envelope cannot be built.
        // The line still lands, and it names the event that was lost.
        let line = parsed(&format_line_at(5, "odd", &json!(42)));
        assert_eq!(line["event"], "jsonl_encode_error");
        assert_eq!(line["target"], "odd");
        assert_eq!(line["ts_ms"], 5);
        assert!(line["detail"].is_string(), "{line}");
    }

    #[test]
    fn a_failing_serializer_is_reported_rather_than_panicking() {
        struct AlwaysErr;
        impl Serialize for AlwaysErr {
            fn serialize<S: serde::Serializer>(&self, _s: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("unserializable"))
            }
        }
        let line = parsed(&format_line_at(0, "stt_failed", &AlwaysErr));
        assert_eq!(line["event"], "jsonl_encode_error");
        assert_eq!(line["target"], "stt_failed");
    }

    #[test]
    fn an_epoch_id_is_sixteen_lowercase_hex_digits() {
        #[derive(Serialize)]
        struct Fields {
            #[serde(serialize_with = "epoch_id")]
            epoch_id: EpochId,
        }
        for (id, text) in [
            (0, "0000000000000000"),
            (0xab, "00000000000000ab"),
            (0x0123_4567_89ab_cdef, "0123456789abcdef"),
            (u64::MAX, "ffffffffffffffff"),
        ] {
            let line = parsed(&format_line_at(
                0,
                "e",
                &Fields {
                    epoch_id: EpochId(id),
                },
            ));
            assert_eq!(line["epoch_id"], text);
            assert_eq!(epoch_text(EpochId(id)), text);
            assert_eq!(parse_epoch_id(text), Some(EpochId(id)));
        }
        for bad in [
            "",
            "ab",
            "00000000000000AB",
            "+0000000000000ab",
            "00000000000000ab0",
            "000000000000000g",
            "0000000000000éa",
        ] {
            assert_eq!(parse_epoch_id(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_wall_clock_stamp_is_after_the_epoch() {
        // 2020-01-01, comfortably behind any host that can build this crate and
        // far enough ahead of 0 to catch a stamp that silently fell back.
        assert!(now_ms() > 1_577_836_800_000, "{}", now_ms());
    }

    /// A writer whose reader has gone, counting the writes attempted on it.
    #[derive(Default)]
    struct Closed {
        writes: u32,
    }

    impl Write for Closed {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            self.writes += 1;
            Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[derive(Serialize)]
    struct Late {
        at_frame: u64,
        backlog_frames: u32,
    }

    #[derive(Serialize)]
    struct Stopped {
        frames: u64,
        gaps: u64,
    }

    #[test]
    fn a_line_is_one_envelope_per_event() {
        let mut lines = Lines::new("test", Vec::new());
        lines.emit(
            "capture_late",
            &Late {
                at_frame: 640,
                backlog_frames: 320,
            },
        );
        let out = String::from_utf8(lines.into_inner()).unwrap();
        let v: Value = serde_json::from_str(out.trim_end()).unwrap();
        assert!(out.ends_with('\n'));
        assert_eq!(v["event"], "capture_late");
        assert_eq!(v["at_frame"], 640);
        assert!(v["ts_ms"].is_u64());
    }

    #[test]
    fn a_closed_stdout_is_written_once_and_not_retried() {
        let mut lines = Lines::new("test", Closed::default());
        let fields = Stopped { frames: 0, gaps: 0 };
        lines.emit("capture_stopped", &fields);
        lines.emit("capture_stopped", &fields);
        assert_eq!(lines.into_inner().writes, 1);
    }
}
