//! Lines from an input, read in one of two ways.
//!
//! [`Tap`] is for a pipe whose writer must never be held up. A pipe nobody
//! reads fills, and its writer then waits. [`Tap::start`] starts one thread
//! that reads its input line by line and hands each line down a channel of
//! a fixed number of lines. The thread never waits on the channel's holder:
//! a line that does not fit is read, dropped and counted, and the count is
//! handed as [`Taken::Dropped`] before the next line that fits. A slow or
//! paused holder therefore loses lines, and the writer keeps writing.
//!
//! [`LineReader`] is for an input with no writer to hold up, such as a
//! regular file. It starts no thread and drops nothing for want of room:
//! [`LineReader::next`] waits where its input waits and hands every line.
//! The tap's thread reads through one, so the two share the rules for a
//! line.
//!
//! The rules for a line: a line longer than its bound is read to its
//! newline without being kept; the tap drops and counts it, and the reader
//! hands [`Next::TooLong`]. A line that is not UTF-8 is handed with each bad
//! sequence replaced by U+FFFD. A last line with no newline before the end
//! of the input is handed as a line.
//!
//! The tap never drops the end of the input, [`Taken::Ended`], or a failed
//! read, [`Taken::Failed`]: having nothing left to read, its thread waits
//! for room for them, after the count of what it dropped before them.
//! Dropping a [`Tap`] does not stop its thread while the input stays open
//! and silent: the thread ends at the end of the input, at a failed read,
//! or at its first hand-over after the `Tap` is gone.
//!
//! **Clocks:** a line is on no clock, and neither the tap nor the reader
//! stamps anything. The wait of [`Tap::take`] is a bound on a wait,
//! measured on the host's monotonic clock and compared with nothing.
//! [`LineReader`] reads no clock.

use std::io::{self, BufRead, BufReader, Read};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::thread;
use std::time::Duration;

#[cfg(test)]
mod tests;

/// One item a [`Tap`] hands over.
#[derive(Debug)]
pub enum Taken {
    /// One line, without its newline.
    Line(String),
    /// Lines read and thrown away since the last item: the channel was full,
    /// or the line was longer than its bound.
    Dropped { lines: u64 },
    /// The end of the input; nothing follows.
    Ended,
    /// The input could not be read; nothing follows.
    Failed(io::Error),
}

/// The receiving end of a thread that reads lines from one input.
#[derive(Debug)]
pub struct Tap {
    taken: Receiver<Taken>,
}

impl Tap {
    /// Starts one thread that reads `input` line by line, holding at most
    /// `held_lines` items for [`Tap::take`] and keeping no line longer than
    /// `line_bytes`, its newline not counted.
    ///
    /// # Panics
    ///
    /// Where `held_lines` is 0, which would hold nothing, or the thread
    /// cannot be started.
    pub fn start<R: Read + Send + 'static>(input: R, held_lines: usize, line_bytes: usize) -> Tap {
        assert!(
            held_lines > 0,
            "a tap that holds no line hands nothing over"
        );
        let (to_holder, taken) = mpsc::sync_channel(held_lines);
        thread::Builder::new()
            .name("line_tap".to_owned())
            .spawn(move || read(LineReader::new(input, line_bytes), &to_holder))
            .expect("the line tap's thread starts");
        Tap { taken }
    }

    /// The next item, waiting at most `wait` for one. `None`: nothing came,
    /// and at once once [`Taken::Ended`] or [`Taken::Failed`] has been taken.
    pub fn take(&self, wait: Duration) -> Option<Taken> {
        self.taken.recv_timeout(wait).ok()
    }
}

/// The tap's thread: every line of `input` to `to_holder`, until the end of
/// the input, a failed read, or a holder gone.
fn read(mut input: LineReader<impl Read>, to_holder: &SyncSender<Taken>) {
    let mut dropped: u64 = 0;
    loop {
        let last = match input.next() {
            Ok(Next::Line(line)) => {
                if dropped > 0 {
                    match to_holder.try_send(Taken::Dropped { lines: dropped }) {
                        Ok(()) => dropped = 0,
                        Err(TrySendError::Full(_)) => {
                            dropped += 1;
                            continue;
                        }
                        Err(TrySendError::Disconnected(_)) => return,
                    }
                }
                match to_holder.try_send(Taken::Line(line)) {
                    Ok(()) => {}
                    Err(TrySendError::Full(_)) => dropped += 1,
                    Err(TrySendError::Disconnected(_)) => return,
                }
                continue;
            }
            Ok(Next::TooLong) => {
                dropped += 1;
                continue;
            }
            Ok(Next::End) => Taken::Ended,
            Err(e) => Taken::Failed(e),
        };
        if dropped > 0 && to_holder.send(Taken::Dropped { lines: dropped }).is_err() {
            return;
        }
        let _ = to_holder.send(last);
        return;
    }
}

/// One line as [`LineReader::next`] reads it.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    /// One line, without its newline.
    Line(String),
    /// A line over the bound, read to its newline and not kept.
    TooLong,
    /// The end of the input.
    End,
}

/// The lines of one input, read on the caller's thread, each kept where it
/// is at most a bound long.
#[derive(Debug)]
pub struct LineReader<R> {
    input: BufReader<R>,
    line_bytes: usize,
}

impl<R: Read> LineReader<R> {
    /// A reader of `input` that keeps no line longer than `line_bytes`, its
    /// newline not counted.
    pub fn new(input: R, line_bytes: usize) -> LineReader<R> {
        LineReader {
            input: BufReader::new(input),
            line_bytes,
        }
    }

    /// The next line, waiting as long as the input does.
    // Not an iterator: the end and a failed read are values, and a call
    // after either reads the input again.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> io::Result<Next> {
        let mut line = Vec::new();
        let mut too_long = false;
        let mut any = false;
        loop {
            let buf = match self.input.fill_buf() {
                Ok(buf) => buf,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            if buf.is_empty() {
                return Ok(match (any, too_long) {
                    (false, _) => Next::End,
                    (true, true) => Next::TooLong,
                    (true, false) => Next::Line(decoded(line)),
                });
            }
            any = true;
            let (part, ended) = match buf.iter().position(|&b| b == b'\n') {
                Some(at) => (&buf[..at], Some(at + 1)),
                None => (buf, None),
            };
            if !too_long {
                if line.len() + part.len() > self.line_bytes {
                    too_long = true;
                    line = Vec::new();
                } else {
                    line.extend_from_slice(part);
                }
            }
            let used = ended.unwrap_or(buf.len());
            self.input.consume(used);
            if ended.is_some() {
                return Ok(if too_long {
                    Next::TooLong
                } else {
                    Next::Line(decoded(line))
                });
            }
        }
    }
}

/// `line` as text, each sequence that is not UTF-8 replaced by U+FFFD.
fn decoded(line: Vec<u8>) -> String {
    String::from_utf8(line).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}
