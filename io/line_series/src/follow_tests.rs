use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::thread;

use super::*;

const RECORD: &str = "0123456789abcdef0123456789abcdef";
const OTHER_RECORD: &str = "fedcba9876543210fedcba9876543210";

fn name(run: u32, record_id: &str, seq: u32) -> String {
    format!("{run:010}-{record_id}-{seq:010}.turn.jsonl")
}

/// Append `text` to file `seq` of run `run` of the kind `turn` in `dir`,
/// creating it where it is not there.
fn put(dir: &Path, run: u32, record_id: &str, seq: u32, text: &str) {
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(name(run, record_id, seq)))
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
}

fn gone(dir: &Path, run: u32, seq: u32) {
    fs::remove_file(dir.join(name(run, RECORD, seq))).unwrap();
}

fn line(text: &str) -> Polled {
    Polled::Line(text.to_owned())
}

/// Every poll until the first `Nothing`, which is left out.
fn drain(follow: &mut Follow) -> Vec<Polled> {
    let mut polled = Vec::new();
    loop {
        match follow.poll().unwrap() {
            Polled::Nothing => return polled,
            other => polled.push(other),
        }
    }
}

#[test]
fn a_growing_file_is_read_line_by_line_with_nothing_between() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), 1, RECORD, 0, "a\n");
    let mut follow = Follow::newest(dir.path(), "turn");
    assert_eq!(follow.poll().unwrap(), line("a"));
    assert_eq!(follow.poll().unwrap(), Polled::Nothing);
    assert_eq!(follow.poll().unwrap(), Polled::Nothing);
    put(dir.path(), 1, RECORD, 0, "b\nc\n");
    assert_eq!(drain(&mut follow), [line("b"), line("c")]);
}

#[test]
fn a_tail_with_no_newline_waits_for_its_newline() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), 1, RECORD, 0, "a\n{\"half\":");
    let mut follow = Follow::newest(dir.path(), "turn");
    assert_eq!(drain(&mut follow), [line("a")]);
    assert_eq!(follow.poll().unwrap(), Polled::Nothing);
    put(dir.path(), 1, RECORD, 0, "1}\n");
    assert_eq!(drain(&mut follow), [line("{\"half\":1}")]);
}

#[test]
fn a_roll_loses_no_line_and_reads_none_twice() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), 1, RECORD, 0, "a\n");
    let mut follow = Follow::newest(dir.path(), "turn");
    assert_eq!(drain(&mut follow), [line("a")]);
    // The writer finishes file 0 and rolls before the follower looks again.
    put(dir.path(), 1, RECORD, 0, "b\n");
    put(dir.path(), 1, RECORD, 1, "c\n");
    assert_eq!(drain(&mut follow), [line("b"), line("c")]);
}

#[test]
fn a_writer_rolling_at_every_line_beside_the_follower_loses_none() {
    let dir = tempfile::tempdir().unwrap();
    let written: Vec<String> = (0..500).map(|i| format!("{{\"n\":{i:04}}}")).collect();
    // Every line fills a file, so each one after the first rolls; the budget
    // keeps every file, so nothing is skipped.
    let mut series = LineSeries::open(
        dir.path(),
        Name::first("turn", 1, RECORD).unwrap(),
        Limits::new(10, 1 << 30).unwrap(),
        |_: &Name, _| {},
    )
    .unwrap();
    let lines = written.clone();
    let writer = thread::spawn(move || {
        for l in &lines {
            writeln!(series, "{l}").unwrap();
            series.flush().unwrap();
        }
    });
    let mut follow = Follow::run(dir.path(), "turn", 1);
    let mut read = Vec::new();
    while read.len() < written.len() {
        match follow.poll().unwrap() {
            Polled::Line(l) => read.push(l),
            Polled::Nothing => thread::yield_now(),
            other => panic!("{other:?}"),
        }
    }
    writer.join().unwrap();
    assert_eq!(read, written);
    assert_eq!(follow.poll().unwrap(), Polled::Nothing);
}

#[test]
fn a_file_deleted_while_open_is_read_to_its_end() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), 1, RECORD, 0, "a\nb\n");
    let mut follow = Follow::newest(dir.path(), "turn");
    assert_eq!(follow.poll().unwrap(), line("a"));
    gone(dir.path(), 1, 0);
    put(dir.path(), 1, RECORD, 1, "c\n");
    assert_eq!(drain(&mut follow), [line("b"), line("c")]);
}

#[test]
fn files_deleted_ahead_are_skipped_and_said() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), 1, RECORD, 0, "a\n");
    let mut follow = Follow::newest(dir.path(), "turn");
    assert_eq!(drain(&mut follow), [line("a")]);
    put(dir.path(), 1, RECORD, 1, "b\n");
    put(dir.path(), 1, RECORD, 2, "c\n");
    put(dir.path(), 1, RECORD, 3, "d\n");
    gone(dir.path(), 1, 1);
    gone(dir.path(), 1, 2);
    assert_eq!(
        drain(&mut follow),
        [
            Polled::Skipped {
                after_seq: 0,
                first_seq: 3
            },
            line("d")
        ]
    );
}

#[test]
fn a_follow_starts_at_the_first_file_present() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), 1, RECORD, 4, "e\n");
    put(dir.path(), 1, RECORD, 5, "f\n");
    let mut follow = Follow::run(dir.path(), "turn", 1);
    assert_eq!(follow.file(), None);
    assert_eq!(follow.poll().unwrap(), line("e"));
    assert_eq!(
        follow.file(),
        Some(dir.path().join(name(1, RECORD, 4)).as_path())
    );
    assert_eq!(drain(&mut follow), [line("f")]);
    assert_eq!(
        follow.file(),
        Some(dir.path().join(name(1, RECORD, 5)).as_path())
    );
}

#[test]
fn a_torn_file_with_a_later_one_is_said_and_its_tail_left_out() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), 1, RECORD, 0, "a\nb");
    put(dir.path(), 1, RECORD, 1, "c\n");
    let mut follow = Follow::newest(dir.path(), "turn");
    assert_eq!(
        drain(&mut follow),
        [line("a"), Polled::Torn { seq: 0 }, line("c")]
    );
}

#[test]
fn a_later_run_is_followed_under_newest_and_not_under_run() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), 1, RECORD, 0, "a\n");
    let mut newest = Follow::newest(dir.path(), "turn");
    let mut run = Follow::run(dir.path(), "turn", 1);
    assert_eq!(drain(&mut newest), [line("a")]);
    assert_eq!(drain(&mut run), [line("a")]);
    put(dir.path(), 2, OTHER_RECORD, 0, "b\n");
    assert_eq!(
        drain(&mut newest),
        [
            Polled::NextRun {
                run: 2,
                record_id: OTHER_RECORD.to_owned()
            },
            line("b")
        ]
    );
    assert_eq!(drain(&mut run), []);
}

#[test]
fn newest_starts_at_the_highest_run_present() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), 1, RECORD, 0, "a\n");
    put(dir.path(), 2, OTHER_RECORD, 0, "b\n");
    let mut follow = Follow::newest(dir.path(), "turn");
    assert_eq!(drain(&mut follow), [line("b")]);
}

#[test]
fn an_empty_directory_gives_nothing_then_the_run_that_opens() {
    let dir = tempfile::tempdir().unwrap();
    let mut newest = Follow::newest(dir.path(), "turn");
    let mut run = Follow::run(dir.path(), "turn", 2);
    assert_eq!(newest.poll().unwrap(), Polled::Nothing);
    assert_eq!(run.poll().unwrap(), Polled::Nothing);
    // A file of another kind is not followed.
    fs::write(
        dir.path()
            .join(format!("{:010}-{RECORD}-{:010}.other.jsonl", 1, 0)),
        "x\n",
    )
    .unwrap();
    put(dir.path(), 1, RECORD, 0, "a\n");
    assert_eq!(drain(&mut newest), [line("a")]);
    assert_eq!(drain(&mut run), []);
    put(dir.path(), 2, OTHER_RECORD, 0, "b\n");
    assert_eq!(drain(&mut run), [line("b")]);
}

#[test]
fn newest_and_find_name_the_run_or_nothing() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(newest(dir.path(), "turn").unwrap(), None);
    assert_eq!(find(dir.path(), "turn", 1).unwrap(), None);
    put(dir.path(), 1, RECORD, 3, "a\n");
    put(dir.path(), 4, OTHER_RECORD, 0, "b\n");
    assert_eq!(
        newest(dir.path(), "turn").unwrap(),
        Some((4, OTHER_RECORD.to_owned()))
    );
    assert_eq!(
        find(dir.path(), "turn", 1).unwrap(),
        Some(RECORD.to_owned())
    );
    assert_eq!(find(dir.path(), "turn", 2).unwrap(), None);
    assert_eq!(newest(dir.path(), "other").unwrap(), None);
}

#[test]
fn two_record_ids_under_one_run_are_refused_naming_both_files() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), 1, RECORD, 0, "a\n");
    put(dir.path(), 1, OTHER_RECORD, 1, "b\n");
    for e in [
        find(dir.path(), "turn", 1).unwrap_err(),
        newest(dir.path(), "turn").unwrap_err(),
    ] {
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
        let said = e.to_string();
        assert!(said.contains(&name(1, RECORD, 0)), "{said}");
        assert!(said.contains(&name(1, OTHER_RECORD, 1)), "{said}");
    }
    for mut follow in [
        Follow::newest(dir.path(), "turn"),
        Follow::run(dir.path(), "turn", 1),
    ] {
        assert!(matches!(
            follow.poll(),
            Err(FollowError::TwoRecords { run: 1, .. })
        ));
    }
}

#[test]
fn a_line_that_is_not_utf8_is_refused_naming_its_file() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(name(1, RECORD, 0)), b"ok\n\xff\n").unwrap();
    let mut follow = Follow::newest(dir.path(), "turn");
    assert_eq!(follow.poll().unwrap(), line("ok"));
    match follow.poll() {
        Err(FollowError::Io(e)) => {
            assert_eq!(e.kind(), io::ErrorKind::InvalidData);
            let said = e.to_string();
            assert!(said.contains(&name(1, RECORD, 0)), "{said}");
            assert!(said.contains("not UTF-8"), "{said}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_second_record_id_appearing_under_the_followed_run_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    put(dir.path(), 1, RECORD, 0, "a\n");
    let mut follow = Follow::run(dir.path(), "turn", 1);
    assert_eq!(drain(&mut follow), [line("a")]);
    gone(dir.path(), 1, 0);
    put(dir.path(), 1, OTHER_RECORD, 1, "b\n");
    match follow.poll() {
        Err(FollowError::TwoRecords { run, first, second }) => {
            assert_eq!(run, 1);
            assert!(first.ends_with(name(1, RECORD, 0)));
            assert!(second.ends_with(name(1, OTHER_RECORD, 1)));
        }
        other => panic!("{other:?}"),
    }
}
