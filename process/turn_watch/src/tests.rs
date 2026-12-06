use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use line_series::{Limits, LineSeries, Name};

use super::*;

const RECORD: &str = "0123456789abcdef0123456789abcdef";
const LATER: &str = "fedcba9876543210fedcba9876543210";

/// A writer the test reads while `main_with` still writes to it.
#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Vec<u8>>>);

impl Write for Shared {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Shared {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }

    /// Waits until the text holds `part`; panics after ten seconds.
    fn wait_for(&self, part: &str) {
        let start = Instant::now();
        while !self.text().contains(part) {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "no {part:?} in:\n{}",
                self.text()
            );
            thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Waits until `stop` has been cleared by the watch.
fn cleared(stop: &AtomicBool) {
    let start = Instant::now();
    while stop.load(Ordering::SeqCst) {
        assert!(start.elapsed() < Duration::from_secs(10), "never cleared");
        thread::sleep(Duration::from_millis(5));
    }
}

fn words(line: &str) -> Vec<OsString> {
    line.split_whitespace().map(OsString::from).collect()
}

/// The command line `line` with `--record-dir <dir>` after it.
fn at(line: &str, dir: &Path) -> Vec<OsString> {
    let mut words = words(line);
    words.extend([OsString::from("--record-dir"), dir.as_os_str().to_owned()]);
    words
}

/// An event line no rule knows, shown plain as `probe n=<n>`.
fn probe(n: u32) -> String {
    format!("{{\"ts_ms\":1700000000{n:03},\"event\":\"probe\",\"n\":{n}}}")
}

/// Lines of `text` ending in `probe n=<n>`.
fn shown(text: &str, n: u32) -> usize {
    let end = format!(" probe n={n}");
    text.lines().filter(|l| l.ends_with(&end)).count()
}

/// Where in `text` the `view` line saying `what` starts, its padding
/// aside.
fn view_says(text: &str, what: &str) -> Option<usize> {
    let wanted = format!("view {what}");
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        if line.split_whitespace().collect::<Vec<_>>().join(" ") == wanted {
            return Some(at);
        }
        at += line.len();
    }
    None
}

/// Run `run` of the record in `dir`, rolling after every `file_bytes`.
fn series(dir: &Path, run: u32, record_id: &str, file_bytes: u64) -> LineSeries {
    LineSeries::open(
        dir,
        Name::first(RECORD_KIND, run, record_id).unwrap(),
        Limits::new(file_bytes, 1 << 30).unwrap(),
        |_: &Name, _| {},
    )
    .unwrap()
}

fn put(series: &mut LineSeries, lines: impl IntoIterator<Item = u32>) {
    for n in lines {
        writeln!(series, "{}", probe(n)).unwrap();
    }
    series.flush().unwrap();
}

/// `main_with` over `stdin`, told it is a stream, and a stop flag never
/// set: the exit status, what it showed and what it said on stderr.
fn ran(args: &[OsString], stdin: impl Read + Send + 'static) -> (u8, String, String) {
    ran_as(args, stdin, Ok(StdinIs::Stream))
}

/// [`ran`], told standard input is a regular file.
fn ran_file(args: &[OsString], stdin: impl Read + Send + 'static) -> (u8, String, String) {
    ran_as(args, stdin, Ok(StdinIs::File))
}

fn ran_as(
    args: &[OsString],
    stdin: impl Read + Send + 'static,
    is: io::Result<StdinIs>,
) -> (u8, String, String) {
    let (out, mut err) = (Shared::default(), Shared::default());
    let code = main_with(
        args,
        stdin,
        is,
        out.clone(),
        &mut err,
        &AtomicBool::new(false),
    );
    (code, out.text(), err.text())
}

/// The `n` of every `probe n=<n>` line of `text`, in order.
fn probes(text: &str) -> Vec<u32> {
    text.lines()
        .filter_map(|l| l.rsplit_once(" probe n=").map(|(_, n)| n.parse().unwrap()))
        .collect()
}

/// The text after the last health heading: one line an item, and nothing
/// after them.
fn last_block(text: &str) -> &str {
    let at = text.rfind("-- health").expect("a health block");
    let block = &text[at..];
    assert_eq!(block.lines().count(), 16, "{text}");
    assert!(block.lines().skip(1).all(|l| l.starts_with("  ")), "{text}");
    block
}

/// The row of `item` in `block`.
fn row<'b>(block: &'b str, item: &str) -> &'b str {
    block
        .lines()
        .find(|l| l.trim_start().starts_with(&format!("{item} ")))
        .unwrap_or_else(|| panic!("no {item} in {block}"))
}

#[test]
fn a_command_line_not_understood_is_refused_with_the_usage() {
    for line in [
        "",
        "--stdin yes --past show",
        "--stdin maybe --past show --then exit",
        "--stdin no --past show --then exit",
        "--stdin yes --past show --then exit --run 1",
        "--stdin yes --past show --then exit --stray 1",
    ] {
        let (code, out, err) = ran(&words(line), io::empty());
        assert_eq!(code, EXIT_USAGE, "{line}");
        assert_eq!(out, "");
        assert!(err.starts_with("turn_watch: "), "{err}");
        assert!(err.ends_with(&format!("{}\n", cli::usage())), "{err}");
    }
}

#[test]
fn then_exit_shows_or_skips_the_record_s_past_and_writes_the_health() {
    let dir = tempfile::tempdir().unwrap();
    let mut record = series(dir.path(), 1, RECORD, 1 << 20);
    put(&mut record, 0..3);
    let (code, out, err) = ran(
        &at("--stdin no --past show --then exit", dir.path()),
        io::empty(),
    );
    assert_eq!((code, err.as_str()), (EXIT_OK, ""));
    for n in 0..3 {
        assert_eq!(shown(&out, n), 1, "{out}");
    }
    let past_at = out.find(" probe n=2").unwrap();
    let named = format!("-- the record's past read from {} --", record.current());
    assert!(out.find(&named).unwrap() > past_at, "{out}");
    let block = last_block(&out);
    assert!(row(block, "view").contains(" ok "), "{block}");
    assert!(
        row(block, "bus").contains(" unseen  · - · losses 0"),
        "{block}"
    );

    let (code, skipped, _) = ran(
        &at("--stdin no --past skip --then exit", dir.path()),
        io::empty(),
    );
    assert_eq!(code, EXIT_OK);
    assert_eq!(shown(&skipped, 0), 0, "{skipped}");
    assert!(skipped.starts_with(&named), "{skipped}");
    assert_eq!(last_block(&skipped), block);
}

#[test]
fn then_exit_reads_standard_input_to_its_end_under_the_past_s_choice() {
    let text: String = (0..3).map(|n| probe(n) + "\n").collect();
    let line = "--stdin yes --past show --then exit";
    let (code, out, _) = ran(&words(line), io::Cursor::new(text.clone()));
    assert_eq!(code, EXIT_OK);
    assert!((0..3).all(|n| shown(&out, n) == 1), "{out}");
    assert!(view_says(&out, "input ended").is_some(), "{out}");
    last_block(&out);
    let line = "--stdin yes --past skip --then exit";
    let (code, out, _) = ran(&words(line), io::Cursor::new(text));
    assert_eq!(code, EXIT_OK);
    assert_eq!(shown(&out, 0), 0, "{out}");
    assert!(row(last_block(&out), "view").contains(" ok "), "{out}");
}

#[test]
fn no_record_under_then_exit_and_a_run_with_no_file_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let shown_dir = dir.path().display();
    let (code, out, err) = ran(
        &at("--stdin no --past show --then exit", dir.path()),
        io::empty(),
    );
    assert_eq!((code, out.as_str()), (EXIT_FAILED, ""));
    assert_eq!(err, format!("turn_watch: no turn record in {shown_dir}\n"));

    let mut record = series(dir.path(), 1, RECORD, 1 << 20);
    put(&mut record, [0]);
    for then in ["exit", "follow"] {
        let mut args = at(&format!("--stdin no --past show --then {then}"), dir.path());
        args.extend(words("--run 2"));
        let (code, out, err) = ran(&args, io::empty());
        assert_eq!((code, out.as_str()), (EXIT_FAILED, ""), "{then}");
        assert_eq!(
            err,
            format!("turn_watch: no turn record of run 2 in {shown_dir}\n")
        );
    }
}

#[test]
fn two_record_ids_under_one_run_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    for record_id in [RECORD, LATER] {
        let name = Name::first(RECORD_KIND, 1, record_id).unwrap();
        std::fs::write(dir.path().join(name.to_string()), probe(0) + "\n").unwrap();
    }
    let (code, _, err) = ran(
        &at("--stdin no --past show --then exit", dir.path()),
        io::empty(),
    );
    assert_eq!(code, EXIT_FAILED);
    assert!(err.contains("under two record ids"), "{err}");
}

#[test]
fn a_follow_with_no_record_yet_says_so_once_and_follows_the_run_that_opens() {
    let dir = tempfile::tempdir().unwrap();
    let (out, mut err) = (Shared::default(), Shared::default());
    let stop = AtomicBool::new(false);
    let args = at("--stdin no --past show --then follow", dir.path());
    let code = thread::scope(|s| {
        let watch = s.spawn(|| {
            main_with(
                &args,
                io::empty(),
                Ok(StdinIs::Stream),
                out.clone(),
                &mut err,
                &stop,
            )
        });
        out.wait_for("-- health");
        let mut first = series(dir.path(), 1, RECORD, 1 << 20);
        put(&mut first, [0]);
        out.wait_for(" probe n=0");
        let mut later = series(dir.path(), 2, LATER, 1 << 20);
        put(&mut later, [1]);
        out.wait_for(" probe n=1");
        stop.store(true, Ordering::SeqCst);
        watch.join().unwrap()
    });
    let text = out.text();
    assert_eq!((code, err.text().as_str()), (EXIT_OK, ""));
    assert_eq!(text.matches("no record yet").count(), 1, "{text}");
    assert!(
        view_says(&text, "no record yet; waiting for one").is_some(),
        "{text}"
    );
    let opened = format!("run 2 opened, record {LATER}; following it");
    assert!(view_says(&text, &opened).is_some(), "{text}");
    assert!(row(last_block(&text), "view").contains(" ok "), "{text}");
}

#[test]
fn a_follow_shows_every_line_once_through_rolls_until_the_stop() {
    let dir = tempfile::tempdir().unwrap();
    let mut record = series(dir.path(), 1, RECORD, 200);
    put(&mut record, 0..5);
    let (out, mut err) = (Shared::default(), Shared::default());
    let stop = AtomicBool::new(false);
    let args = at("--stdin no --past skip --then follow", dir.path());
    let code = thread::scope(|s| {
        let watch = s.spawn(|| {
            main_with(
                &args,
                io::empty(),
                Ok(StdinIs::Stream),
                out.clone(),
                &mut err,
                &stop,
            )
        });
        out.wait_for("-- health");
        s.spawn(move || {
            for n in 5..60 {
                put(&mut record, [n]);
            }
        })
        .join()
        .unwrap();
        out.wait_for(" probe n=59");
        stop.store(true, Ordering::SeqCst);
        watch.join().unwrap()
    });
    let text = out.text();
    assert_eq!(code, EXIT_OK);
    assert!((0..5).all(|n| shown(&text, n) == 0), "{text}");
    assert!((5..60).all(|n| shown(&text, n) == 1), "{text}");
    assert_eq!(text.matches("-- health").count(), 2, "{text}");
    assert!(row(last_block(&text), "view").contains(" ok "), "{text}");
}

#[test]
fn on_standard_input_the_first_stop_waits_for_its_end_and_the_second_ends_the_watch() {
    let (reader, mut writer) = io::pipe().unwrap();
    let (out, mut err) = (Shared::default(), Shared::default());
    let stop = AtomicBool::new(false);
    let args = words("--stdin yes --past show --then follow");
    let code = thread::scope(|s| {
        let watch = s.spawn(|| {
            main_with(
                &args,
                reader,
                Ok(StdinIs::Stream),
                out.clone(),
                &mut err,
                &stop,
            )
        });
        writeln!(writer, "{}", probe(0)).unwrap();
        out.wait_for(" probe n=0");
        stop.store(true, Ordering::SeqCst);
        cleared(&stop);
        writeln!(writer, "{}", probe(1)).unwrap();
        drop(writer);
        watch.join().unwrap()
    });
    let text = out.text();
    assert_eq!(code, EXIT_OK);
    assert_eq!(
        err.text(),
        "turn_watch: waiting for standard input to end; a second signal ends the watch now\n"
    );
    assert_eq!(shown(&text, 1), 1, "{text}");
    assert!(
        view_says(&text, "input ended").unwrap() > text.find(" probe n=1").unwrap(),
        "{text}"
    );
    last_block(&text);

    let (reader, mut writer) = io::pipe().unwrap();
    let (out, mut err) = (Shared::default(), Shared::default());
    let code = thread::scope(|s| {
        let watch = s.spawn(|| {
            main_with(
                &args,
                reader,
                Ok(StdinIs::Stream),
                out.clone(),
                &mut err,
                &stop,
            )
        });
        writeln!(writer, "{}", probe(2)).unwrap();
        out.wait_for(" probe n=2");
        stop.store(true, Ordering::SeqCst);
        cleared(&stop);
        stop.store(true, Ordering::SeqCst);
        watch.join().unwrap()
    });
    // The input is still open: the watch ended without its end.
    drop(writer);
    let text = out.text();
    assert_eq!(code, EXIT_OK);
    assert!(!text.contains("input ended"), "{text}");
    last_block(&text);
}

#[test]
fn lines_standard_input_s_reader_drops_reach_the_view_item() {
    let mut text = probe(0) + "\n";
    text.push_str(&"x".repeat(LINE_BYTES + 1));
    text.push('\n');
    text.push_str(&(probe(1) + "\n"));
    for is in [StdinIs::Stream, StdinIs::File] {
        let (code, out, _) = ran_as(
            &words("--stdin yes --past show --then exit"),
            io::Cursor::new(text.clone()),
            Ok(is),
        );
        assert_eq!(code, EXIT_OK);
        assert!(view_says(&out, "1 lines not shown").is_some(), "{out}");
        assert_eq!(shown(&out, 1), 1, "{out}");
        assert!(row(last_block(&out), "view").contains("TROUBLE"), "{out}");
    }
}

/// A reader that hands one line and then fails.
struct Failing(bool);

impl Read for Failing {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if std::mem::replace(&mut self.0, true) {
            return Err(io::Error::other("the input broke"));
        }
        let line = probe(0) + "\n";
        buf[..line.len()].copy_from_slice(line.as_bytes());
        Ok(line.len())
    }
}

#[test]
fn a_standard_input_that_fails_is_said_after_the_health() {
    for is in [StdinIs::Stream, StdinIs::File] {
        let (code, out, err) = ran_as(
            &words("--stdin yes --past show --then follow"),
            Failing(false),
            Ok(is),
        );
        assert_eq!(code, EXIT_FAILED);
        assert_eq!(shown(&out, 0), 1, "{out}");
        last_block(&out);
        assert_eq!(err, "turn_watch: standard input: the input broke\n");
    }
}

/// `count` probe lines, numbered from `from`, each with its newline.
fn probe_lines(from: u32, count: u32) -> String {
    (from..from + count).map(|n| probe(n) + "\n").collect()
}

/// More lines than three takes and three times what the tap holds.
const MANY: u32 = 3 * 4096 + 100;

#[test]
fn a_file_on_standard_input_is_read_whole_under_each_past_and_then() {
    let text = probe_lines(0, MANY);
    let every: Vec<u32> = (0..MANY).collect();
    let read = format!("lines read {MANY} ");
    for line in [
        "--stdin yes --past show --then exit",
        "--stdin yes --past skip --then exit",
        "--stdin yes --past show --then follow",
    ] {
        let (code, out, err) = ran_file(&words(line), io::Cursor::new(text.clone()));
        assert_eq!((code, err.as_str()), (EXIT_OK, ""), "{line}");
        let shown_probes = probes(&out);
        if line.contains("skip") {
            assert!(shown_probes.is_empty(), "{line}");
        } else {
            assert_eq!(shown_probes, every, "{line}");
        }
        assert!(view_says(&out, "input ended").is_some(), "{line}");
        let view = row(last_block(&out), "view");
        assert!(view.contains(" ok "), "{line}: {view}");
        assert!(view.contains(&read), "{line}: {view}");
    }
}

#[test]
fn under_then_exit_the_record_s_past_is_shown_before_a_file_s_first_line() {
    let dir = tempfile::tempdir().unwrap();
    let mut record = series(dir.path(), 1, RECORD, 1 << 20);
    put(&mut record, 0..3);
    let (code, out, err) = ran_file(
        &at("--stdin yes --past show --then exit", dir.path()),
        io::Cursor::new(probe_lines(100, MANY)),
    );
    assert_eq!((code, err.as_str()), (EXIT_OK, ""));
    let mut every: Vec<u32> = (0..3).collect();
    every.extend(100..100 + MANY);
    assert_eq!(probes(&out), every);
    assert!(row(last_block(&out), "view").contains(" ok "), "{out}");
}

#[test]
fn a_file_s_last_line_with_no_newline_is_read_whole_or_flagged_as_a_part() {
    let mut text = probe_lines(0, 2);
    text.push_str(&probe(2));
    let (code, out, _) = ran_file(
        &words("--stdin yes --past show --then exit"),
        io::Cursor::new(text),
    );
    assert_eq!(code, EXIT_OK);
    assert_eq!(probes(&out), [0, 1, 2]);
    assert!(
        view_says(&out, "input ended").unwrap() > out.find(" probe n=2").unwrap(),
        "{out}"
    );
    assert!(row(last_block(&out), "view").contains(" ok "), "{out}");

    let mut text = probe_lines(0, 2);
    let part = &probe(2)[..20];
    text.push_str(part);
    let (code, out, _) = ran_file(
        &words("--stdin yes --past show --then exit"),
        io::Cursor::new(text),
    );
    assert_eq!(code, EXIT_OK);
    assert_eq!(probes(&out), [0, 1]);
    let flagged = view_says(&out, &format!("not an event line: {part}")).expect(&out);
    assert!(view_says(&out, "input ended").unwrap() > flagged, "{out}");
    assert!(row(last_block(&out), "view").contains("TROUBLE"), "{out}");
}

#[test]
fn what_standard_input_is_is_asked_only_under_stdin_yes() {
    let broken = || Err(io::Error::other("no such descriptor"));
    let (code, out, err) = ran_as(
        &words("--stdin yes --past show --then exit"),
        io::Cursor::new(probe_lines(0, 1)),
        broken(),
    );
    assert_eq!((code, out.as_str()), (EXIT_FAILED, ""));
    assert_eq!(err, "turn_watch: standard input: no such descriptor\n");

    let dir = tempfile::tempdir().unwrap();
    let mut record = series(dir.path(), 1, RECORD, 1 << 20);
    put(&mut record, [0]);
    let (code, out, err) = ran_as(
        &at("--stdin no --past show --then exit", dir.path()),
        io::empty(),
        broken(),
    );
    assert_eq!((code, err.as_str()), (EXIT_OK, ""));
    assert_eq!(probes(&out), [0]);
}

#[test]
fn a_regular_file_is_a_file_and_a_pipe_is_a_stream() {
    let file = tempfile::tempfile().unwrap();
    assert_eq!(stdin_is(file.as_fd()).unwrap(), StdinIs::File);
    let (reader, _writer) = io::pipe().unwrap();
    assert_eq!(stdin_is(reader.as_fd()).unwrap(), StdinIs::Stream);
}

/// A writer whose reader is gone.
struct Closed;

impl Write for Closed {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::from(io::ErrorKind::BrokenPipe))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn an_output_that_cannot_be_written_ends_the_watch() {
    let mut err = Shared::default();
    let code = main_with(
        &words("--stdin yes --past show --then exit"),
        io::Cursor::new(probe(0) + "\n"),
        Ok(StdinIs::Stream),
        Closed,
        &mut err,
        &AtomicBool::new(false),
    );
    assert_eq!(code, EXIT_FAILED);
    assert!(
        err.text().starts_with("turn_watch: standard output: "),
        "{}",
        err.text()
    );
}
