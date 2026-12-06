use std::io::{Cursor, Write};
use std::sync::mpsc::{Sender, channel};

use super::*;

const WAIT: Duration = Duration::from_secs(10);

/// Every item until `Ended` or `Failed`, that one included, as text.
fn all(tap: &Tap) -> Vec<String> {
    let mut items = Vec::new();
    loop {
        let taken = tap.take(WAIT).expect("an item before the wait ends");
        let last = matches!(taken, Taken::Ended | Taken::Failed(_));
        items.push(said(taken));
        if last {
            return items;
        }
    }
}

fn said(taken: Taken) -> String {
    match taken {
        Taken::Line(line) => format!("line {line}"),
        Taken::Dropped { lines } => format!("dropped {lines}"),
        Taken::Ended => "ended".to_owned(),
        Taken::Failed(e) => format!("failed {e}"),
    }
}

/// A reader fed by the test a chunk at a time, which says on `starved` each
/// time it is asked for more than it was given, and ends when its feed is
/// dropped.
struct Feed {
    chunks: Receiver<Vec<u8>>,
    starved: Sender<()>,
    held: Cursor<Vec<u8>>,
}

impl Read for Feed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let n = self.held.read(buf)?;
            if n > 0 {
                return Ok(n);
            }
            let _ = self.starved.send(());
            match self.chunks.recv() {
                Ok(chunk) => self.held = Cursor::new(chunk),
                Err(_) => return Ok(0),
            }
        }
    }
}

/// A [`Feed`], the sender of its chunks, and the receiver of its asks.
fn feed() -> (Feed, Sender<Vec<u8>>, Receiver<()>) {
    let (to_feed, chunks) = channel();
    let (starved, asks) = channel();
    let feed = Feed {
        chunks,
        starved,
        held: Cursor::new(Vec::new()),
    };
    (feed, to_feed, asks)
}

#[test]
fn lines_come_in_order_and_ended_last() {
    let tap = Tap::start(Cursor::new(b"a\nb\n\nc\n".to_vec()), 16, 64);
    assert_eq!(all(&tap), ["line a", "line b", "line ", "line c", "ended"]);
    assert!(tap.take(Duration::ZERO).is_none());
}

#[test]
fn a_last_line_with_no_newline_is_handed() {
    let tap = Tap::start(Cursor::new(b"a\nb".to_vec()), 16, 64);
    assert_eq!(all(&tap), ["line a", "line b", "ended"]);
}

#[test]
fn bytes_that_are_not_utf8_are_replaced() {
    let tap = Tap::start(Cursor::new(b"a\xffb\n".to_vec()), 16, 64);
    assert_eq!(all(&tap), ["line a\u{fffd}b", "ended"]);
}

#[test]
fn a_line_over_the_bound_is_dropped_and_counted_and_the_next_is_whole() {
    let mut input = b"a\n".to_vec();
    input.extend(b"x".repeat(100));
    input.extend(b"\n0123456789\n");
    input.extend(b"y".repeat(11));
    let tap = Tap::start(Cursor::new(input), 16, 10);
    assert_eq!(
        all(&tap),
        [
            "line a",
            "dropped 1",
            "line 0123456789",
            "dropped 1",
            "ended"
        ]
    );
}

#[test]
fn what_a_full_channel_drops_is_counted_before_the_next_line_that_fits() {
    let (input, to_feed, asks) = feed();
    let tap = Tap::start(input, 4, 64);
    asks.recv().unwrap();
    to_feed.send(b"0\n1\n2\n3\n4\n5\n".to_vec()).unwrap();
    // The thread asks for more once it has handed or dropped all six.
    asks.recv().unwrap();
    for n in 0..4 {
        assert_eq!(said(tap.take(WAIT).unwrap()), format!("line {n}"));
    }
    assert!(tap.take(Duration::from_millis(10)).is_none());
    to_feed.send(b"6\n".to_vec()).unwrap();
    asks.recv().unwrap();
    drop(to_feed);
    assert_eq!(all(&tap), ["dropped 2", "line 6", "ended"]);
}

#[test]
fn what_is_dropped_before_the_end_is_counted_before_ended() {
    let (input, to_feed, asks) = feed();
    let tap = Tap::start(input, 1, 64);
    asks.recv().unwrap();
    to_feed.send(b"0\n1\n2\n3\n".to_vec()).unwrap();
    asks.recv().unwrap();
    drop(to_feed);
    // One line fit; the thread waits for room only for the count and the
    // end, which arrive in that order as the holder takes.
    assert_eq!(all(&tap), ["line 0", "dropped 3", "ended"]);
}

#[test]
fn the_writer_of_a_pipe_nobody_takes_from_is_never_blocked() {
    let (reader, mut writer) = io::pipe().unwrap();
    let tap = Tap::start(reader, 4, 64);
    // Far more than a pipe's buffer: a writer the tap held up would never
    // finish.
    let lines = 100_000;
    for n in 0..lines {
        writeln!(writer, "line number {n:08}").unwrap();
    }
    drop(writer);
    // The first four fit. What follows depends on how far the thread had
    // read when the holder began to take, but every line is handed or
    // counted, in order, and the end comes last.
    let mut items = all(&tap);
    assert_eq!(items.pop().unwrap(), "ended");
    for (n, item) in items.iter().take(4).enumerate() {
        assert_eq!(item, &format!("line line number {n:08}"));
    }
    let mut next = 0;
    for item in &items {
        if let Some(n) = item.strip_prefix("line line number ") {
            let n: u64 = n.parse().unwrap();
            assert_eq!(n, next, "{item}");
            next = n + 1;
        } else {
            let n: u64 = item.strip_prefix("dropped ").unwrap().parse().unwrap();
            next += n;
        }
    }
    assert_eq!(next, lines);
}

/// A reader that yields `then` and fails after it.
struct FailsAfter {
    then: Cursor<Vec<u8>>,
}

impl Read for FailsAfter {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.then.read(buf)? {
            0 => Err(io::Error::other("the input broke")),
            n => Ok(n),
        }
    }
}

#[test]
fn a_read_error_is_failed_and_last() {
    let tap = Tap::start(
        FailsAfter {
            then: Cursor::new(b"a\n".to_vec()),
        },
        16,
        64,
    );
    assert_eq!(all(&tap), ["line a", "failed the input broke"]);
    assert!(tap.take(Duration::ZERO).is_none());
}

/// Every item of `reader` until `End` or an `Err`, that one included, as
/// text.
fn read_all(mut reader: LineReader<impl Read>) -> Vec<String> {
    let mut items = Vec::new();
    loop {
        match reader.next() {
            Ok(Next::Line(line)) => items.push(format!("line {line}")),
            Ok(Next::TooLong) => items.push("too long".to_owned()),
            Ok(Next::End) => {
                items.push("end".to_owned());
                return items;
            }
            Err(e) => {
                items.push(format!("failed {e}"));
                return items;
            }
        }
    }
}

#[test]
fn a_reader_hands_lines_in_order_and_then_the_end() {
    let reader = LineReader::new(Cursor::new(b"a\nb\n\nc\n".to_vec()), 64);
    assert_eq!(
        read_all(reader),
        ["line a", "line b", "line ", "line c", "end"]
    );
}

#[test]
fn a_reader_hands_a_line_over_the_bound_as_too_long_and_the_next_whole() {
    let mut input = b"a\n".to_vec();
    input.extend(b"x".repeat(100));
    input.extend(b"\n0123456789\n");
    input.extend(b"y".repeat(11));
    let reader = LineReader::new(Cursor::new(input), 10);
    assert_eq!(
        read_all(reader),
        ["line a", "too long", "line 0123456789", "too long", "end"]
    );
}

#[test]
fn a_reader_hands_a_last_line_with_no_newline() {
    let reader = LineReader::new(Cursor::new(b"a\nb".to_vec()), 64);
    assert_eq!(read_all(reader), ["line a", "line b", "end"]);
}

#[test]
fn a_reader_replaces_bytes_that_are_not_utf8() {
    let reader = LineReader::new(Cursor::new(b"a\xffb\n".to_vec()), 64);
    assert_eq!(read_all(reader), ["line a\u{fffd}b", "end"]);
}

#[test]
fn a_reader_s_read_error_is_its_err() {
    let reader = LineReader::new(
        FailsAfter {
            then: Cursor::new(b"a\n".to_vec()),
        },
        64,
    );
    assert_eq!(read_all(reader), ["line a", "failed the input broke"]);
}

#[test]
fn take_returns_none_after_its_wait() {
    let (input, to_feed, asks) = feed();
    let tap = Tap::start(input, 4, 64);
    asks.recv().unwrap();
    assert!(tap.take(Duration::from_millis(20)).is_none());
    drop(to_feed);
    assert_eq!(all(&tap), ["ended"]);
}
