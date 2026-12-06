//! `turn_watch`: shows a person what a running `flex_assistant`, or a run
//! that has ended, is doing, from its event lines: its stdout and its turn
//! record, each line told as a sentence or shown plain, and the health of
//! the run kept from them.
//!
//! ```text
//! turn_watch --stdin <yes|no> --past <show|skip> --then <follow|exit>
//!            [--record-dir <DIR>] [--run <N>]
//! ```
//!
//! Every word is a flag or a flag's value, each flag at most once, in any
//! order, and nothing has a default. `--record-dir` names the directory of a
//! turn record, the assistant's `recording.dir`: the newest run's record is
//! followed, and each later run's once it opens; with `--run`, that run's
//! only. `--stdin yes` reads event lines from standard input as well: the
//! assistant's stdout through a pipe, or any file of event lines. A file
//! that is standard input itself (`< <file>`) is read whole, to the end it
//! has when the reading gets there, and is not followed; lines that come
//! through a pipe, a file's among them (`cat`, `tail`), are held 4 096 at a
//! time, and what a burst leaves no room for is dropped and said. `--past`
//! says what is done with the record's lines already there at the start,
//! and under `--then exit` with standard input's too: `show` shows them,
//! `skip` reads them into the health and shows none. `--then follow` shows,
//! after the past and the health block, every line as it comes, until the
//! end, then the health block again; `--then exit` exits after the past and
//! the block.
//!
//! **In order.** The command line is read. With `--stdin yes`, standard
//! input's reader is chosen by what standard input is. A regular file is
//! read by the watch itself, every line, a line over 1 MiB said as not
//! shown. Anything else is read by a thread that holds at most 4 096 lines
//! of at most 1 MiB each and never holds the input's writer up: what it
//! cannot hold is dropped and said as lines not shown. One take of standard
//! input is at most 4 096 lines, and what was shown is written after each.
//! With `--record-dir`, the record
//! at the start is found: run `--run`'s, which must have a file, or the
//! newest run's, which under `--then follow` may not be there yet and is
//! then waited for. The past is read: the record to its last whole line,
//! and under `--then exit` standard input to its end. The health block
//! follows, after a line naming the record's file the past was read from.
//! Under `--then follow`, every line standard input holds and then every
//! line the record has is shown, and where neither had one, the watch waits
//! 100 ms, so a record line is shown at most that late; a file on standard
//! input is never waited for.
//!
//! **The end.** With `--stdin yes`, the end of standard input ends the
//! watch: under `assistant | turn_watch`, one stop signal reaches both, and
//! the assistant's last lines come after it. The first stop signal is said
//! on stderr and does not end the watch; a second ends it with standard
//! input still open. With `--stdin no`, the first stop signal ends it. At
//! the end, what standard input still holds and what the record has are
//! shown, then the health block.
//!
//! **Exit status.** 0 at the end above. 2, with the usage line, for a
//! command line this does not understand, `--stdin no` with no
//! `--record-dir`, and `--run` with no `--record-dir`. 1, with the reason on
//! stderr, for a run named that has no file in the directory at the start,
//! no record at all under `--then exit`, a directory or a record file that
//! cannot be read (two record ids under one run among them), a standard
//! input whose kind cannot be told (before anything is read) or that cannot
//! be read (after the health block), and a standard output that cannot be
//! written.
//!
//! **Clocks.** Every time shown is a line's own `ts_ms`, the wall clock of
//! the host that wrote it, as `//sansio/operator_view` states; lines are
//! shown in the order read, standard input's and the record's interleaved
//! as they come, and none is ordered by its time. The 100 ms wait is
//! measured on the host's monotonic clock and compared with nothing. The
//! process reads no other clock.

mod cli;

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use line_series::{Follow, FollowError, Polled};
use line_tap::{LineReader, Next, Taken, Tap};
use operator_view::{Note, Shown, View};
use turn_lines::RECORD_KIND;

const PROGRAM: &str = "turn_watch";
/// The lines the tap on standard input holds for the watch.
const HELD_LINES: usize = 4096;
/// The longest line kept from standard input, its newline not counted.
const LINE_BYTES: usize = 1 << 20;
/// The most items one take of standard input hands the view before what
/// was shown is written.
const TAKE: usize = 4096;
/// How long the watch waits where neither source had a line.
const POLL: Duration = Duration::from_millis(100);

const EXIT_OK: u8 = 0;
const EXIT_FAILED: u8 = 1;
const EXIT_USAGE: u8 = 2;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let stop = stop_signal::install();
    let stdin = io::stdin();
    let is = stdin_is(stdin.as_fd());
    let code = main_with(
        &args,
        stdin,
        is,
        io::stdout(),
        &mut io::stderr().lock(),
        stop,
    );
    ExitCode::from(code)
}

/// What standard input is, which decides how it is read.
#[derive(Debug, PartialEq, Eq)]
enum StdinIs {
    /// A regular file: no writer a wait could hold up.
    File,
    /// A pipe, a terminal, a device: a writer may be behind it.
    Stream,
}

/// What the open file `fd` is.
fn stdin_is(fd: BorrowedFd<'_>) -> io::Result<StdinIs> {
    let file = File::from(fd.try_clone_to_owned()?);
    Ok(if file.metadata()?.file_type().is_file() {
        StdinIs::File
    } else {
        StdinIs::Stream
    })
}

/// The whole process: `args` without the program name, standard input as
/// `stdin` and what it is as `is`, what is shown on `out`, prose on `err`,
/// and `stop` set by a stop signal. Returns the exit status.
fn main_with<R, W>(
    args: &[OsString],
    stdin: R,
    is: io::Result<StdinIs>,
    out: W,
    err: &mut impl Write,
    stop: &AtomicBool,
) -> u8
where
    R: Read + Send + 'static,
    W: Write,
{
    // Nothing is left to report a failed write to `err` on.
    let args = match cli::parse(args) {
        Ok(args) => args,
        Err(why) => {
            let _ = writeln!(err, "{PROGRAM}: {why}\n{}", cli::usage());
            return EXIT_USAGE;
        }
    };
    let input = if args.stdin {
        match is {
            Ok(StdinIs::File) => Some(Input::File(LineReader::new(stdin, LINE_BYTES))),
            Ok(StdinIs::Stream) => Some(Input::Tap(Tap::start(stdin, HELD_LINES, LINE_BYTES))),
            Err(e) => {
                let _ = writeln!(err, "{PROGRAM}: standard input: {e}");
                return EXIT_FAILED;
            }
        }
    } else {
        None
    };
    let mut watch = Watch {
        view: View::new(),
        shown: String::new(),
        out,
        input,
        follow: None,
        first_file: None,
        input_failed: None,
    };
    if let Some(dir) = &args.record_dir {
        match start(dir, args.run, args.follow) {
            Ok(Start::Found(follow)) => watch.follow = Some(follow),
            Ok(Start::NotYet(follow)) => {
                watch.view.note(Note::NoRecordYet, &mut watch.shown);
                watch.follow = Some(follow);
            }
            Err(why) => {
                let _ = writeln!(err, "{PROGRAM}: {why}");
                return EXIT_FAILED;
            }
        }
    }
    let mut stopping = Stopping {
        stdin: args.stdin,
        warned: false,
    };
    let ran = watch.run(&args, &mut stopping, err, stop);
    let why = match ran {
        Ok(()) => return EXIT_OK,
        Err(Failed::Follow(e)) => {
            // What was read before the failure is shown where it can be.
            let _ = watch.write();
            e.to_string()
        }
        Err(Failed::Input(e)) => format!("standard input: {e}"),
        Err(Failed::Out(e)) => format!("standard output: {e}"),
    };
    let _ = writeln!(err, "{PROGRAM}: {why}");
    EXIT_FAILED
}

/// How the record is followed from the start.
enum Start {
    /// The record has a file.
    Found(Follow),
    /// No run has a file yet; the follower waits for the first.
    NotYet(Follow),
}

/// The follower of the record in `dir`: of run `run`, which must have a
/// file now, or of the newest run, which may have none yet only where the
/// watch follows. `Err` is the reason, for stderr.
fn start(dir: &Path, run: Option<u32>, follow: bool) -> Result<Start, String> {
    match run {
        Some(run) => match line_series::find(dir, RECORD_KIND, run) {
            Ok(Some(_)) => Ok(Start::Found(Follow::run(dir, RECORD_KIND, run))),
            Ok(None) => Err(format!("no turn record of run {run} in {}", dir.display())),
            Err(e) => Err(e.to_string()),
        },
        None => match line_series::newest(dir, RECORD_KIND) {
            Ok(Some(_)) => Ok(Start::Found(Follow::newest(dir, RECORD_KIND))),
            Ok(None) if follow => Ok(Start::NotYet(Follow::newest(dir, RECORD_KIND))),
            Ok(None) => Err(format!("no turn record in {}", dir.display())),
            Err(e) => Err(e.to_string()),
        },
    }
}

/// Why a watch ended with exit status 1.
enum Failed {
    /// The record could not be read; nothing more is.
    Follow(FollowError),
    /// Standard input could not be read; the health block is written.
    Input(io::Error),
    /// `out` could not be written.
    Out(io::Error),
}

impl From<io::Error> for Failed {
    fn from(e: io::Error) -> Failed {
        Failed::Out(e)
    }
}

impl From<FollowError> for Failed {
    fn from(e: FollowError) -> Failed {
        Failed::Follow(e)
    }
}

/// What a stop signal does: with standard input read, the first is said and
/// cleared and the second ends the watch; without, the first ends it.
struct Stopping {
    stdin: bool,
    warned: bool,
}

impl Stopping {
    /// Whether `stop` ends the watch now.
    fn ends(&mut self, stop: &AtomicBool, err: &mut impl Write) -> bool {
        if !stop.load(Ordering::SeqCst) {
            return false;
        }
        if self.stdin && !self.warned {
            stop.store(false, Ordering::SeqCst);
            self.warned = true;
            let _ = writeln!(
                err,
                "{PROGRAM}: waiting for standard input to end; a second signal ends the watch now"
            );
            return false;
        }
        true
    }
}

/// Standard input's reader.
enum Input<R> {
    /// A file's: every line, on the watch's thread.
    File(LineReader<R>),
    /// A stream's: what the tap's thread held.
    Tap(Tap),
}

/// One watch: the view, what it has shown and not yet written, and its two
/// sources.
struct Watch<R, W: Write> {
    view: View,
    shown: String,
    out: W,
    /// Standard input's reader, until its end or its failure.
    input: Option<Input<R>>,
    follow: Option<Follow>,
    /// The first record file read.
    first_file: Option<PathBuf>,
    input_failed: Option<io::Error>,
}

impl<R: Read, W: Write> Watch<R, W> {
    fn run(
        &mut self,
        args: &cli::Args,
        stopping: &mut Stopping,
        err: &mut impl Write,
        stop: &AtomicBool,
    ) -> Result<(), Failed> {
        let past = if args.show_past {
            Shown::Yes
        } else {
            Shown::HealthOnly
        };
        self.record(past)?;
        if !args.follow {
            while self.input.is_some() {
                self.input(past);
                self.write()?;
                if self.input.is_none() || stopping.ends(stop, err) {
                    break;
                }
                self.wait(past);
            }
        }
        if let Some(file) = &self.first_file {
            let name = file.file_name().unwrap_or(file.as_os_str());
            self.shown.push_str(&format!(
                "-- the record's past read from {} --\n",
                Path::new(name).display()
            ));
        }
        self.view.health(&mut self.shown);
        self.write()?;
        if args.follow {
            loop {
                let came = self.input(Shown::Yes) | self.record(Shown::Yes)?;
                self.write()?;
                if (args.stdin && self.input.is_none()) || stopping.ends(stop, err) {
                    break;
                }
                if !came {
                    self.wait(Shown::Yes);
                }
            }
            // What the tap still holds; a file's lines not yet read are not
            // held, and a watch ended before them leaves them unread.
            if matches!(self.input, Some(Input::Tap(_))) {
                self.input(Shown::Yes);
            }
            self.record(Shown::Yes)?;
            self.view.health(&mut self.shown);
            self.write()?;
        }
        match self.input_failed.take() {
            Some(e) => Err(Failed::Input(e)),
            None => Ok(()),
        }
    }

    /// Every line the record has now, each handed to the view under
    /// `shown`, and what else the follower tells as a note. Whether anything
    /// came.
    fn record(&mut self, shown: Shown) -> Result<bool, FollowError> {
        let Some(follow) = &mut self.follow else {
            return Ok(false);
        };
        let mut came = false;
        loop {
            let polled = follow.poll()?;
            if self.first_file.is_none() {
                self.first_file = follow.file().map(Path::to_owned);
            }
            match polled {
                Polled::Nothing => return Ok(came),
                Polled::Line(line) => self.view.line(&line, shown, &mut self.shown),
                Polled::Skipped {
                    after_seq,
                    first_seq,
                } => self.view.note(
                    Note::Skipped {
                        after_seq,
                        first_seq,
                    },
                    &mut self.shown,
                ),
                Polled::Torn { seq } => self.view.note(Note::Torn { seq }, &mut self.shown),
                Polled::NextRun { run, record_id } => self.view.note(
                    Note::NextRun {
                        run,
                        record_id: &record_id,
                    },
                    &mut self.shown,
                ),
            }
            came = true;
        }
    }

    /// One take of standard input, under `shown`: at most [`TAKE`] items, of
    /// what the tap holds now or read from the file. Whether anything came.
    fn input(&mut self, shown: Shown) -> bool {
        let mut came = false;
        for _ in 0..TAKE {
            let taken = match &mut self.input {
                None => break,
                Some(Input::Tap(tap)) => match tap.take(Duration::ZERO) {
                    Some(taken) => taken,
                    None => break,
                },
                Some(Input::File(reader)) => match reader.next() {
                    Ok(Next::Line(line)) => Taken::Line(line),
                    Ok(Next::TooLong) => Taken::Dropped { lines: 1 },
                    Ok(Next::End) => Taken::Ended,
                    Err(e) => Taken::Failed(e),
                },
            };
            self.taken(taken, shown);
            came = true;
        }
        came
    }

    /// Waits up to [`POLL`] for the tap, or sleeps that long without
    /// standard input. A file is not waited for.
    fn wait(&mut self, shown: Shown) {
        match &self.input {
            Some(Input::Tap(tap)) => {
                if let Some(taken) = tap.take(POLL) {
                    self.taken(taken, shown);
                }
            }
            Some(Input::File(_)) => {}
            None => thread::sleep(POLL),
        }
    }

    /// One item of standard input's reader handed to the view. Its end and
    /// its failure drop the reader.
    fn taken(&mut self, taken: Taken, shown: Shown) {
        match taken {
            Taken::Line(line) => self.view.line(&line, shown, &mut self.shown),
            Taken::Dropped { lines } => self.view.note(Note::NotShown { lines }, &mut self.shown),
            Taken::Ended => {
                self.view.note(Note::InputEnded, &mut self.shown);
                self.input = None;
            }
            Taken::Failed(e) => {
                self.input_failed = Some(e);
                self.input = None;
            }
        }
    }

    /// What was shown, written and flushed.
    fn write(&mut self) -> io::Result<()> {
        if !self.shown.is_empty() {
            self.out.write_all(self.shown.as_bytes())?;
            self.shown.clear();
        }
        self.out.flush()
    }
}

#[cfg(test)]
mod tests;
