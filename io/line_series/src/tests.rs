use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use super::*;

const RECORD: &str = "0123456789abcdef0123456789abcdef";
const OTHER_RECORD: &str = "fedcba9876543210fedcba9876543210";

fn name(kind: &str, run: u32, seq: u32) -> String {
    format!("{run:010}-{RECORD}-{seq:010}.{kind}.jsonl")
}

/// The regular files in `dir`, by name, with their contents.
fn files(dir: &Path) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = fs::read_dir(dir)
        .unwrap()
        .map(|e| {
            let e = e.unwrap();
            (
                e.file_name().into_string().unwrap(),
                fs::read_to_string(e.path()).unwrap(),
            )
        })
        .collect();
    found.sort();
    found
}

/// The total length of the files of `kind` in `dir`.
fn kind_bytes(dir: &Path, kind: &str) -> u64 {
    fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| Name::parse(e.file_name().to_str().unwrap()).is_some_and(|n| n.kind() == kind))
        .map(|e| e.metadata().unwrap().len())
        .sum()
}

/// Write `line` and a newline, then flush.
fn line(series: &mut LineSeries, line: &str) -> io::Result<()> {
    writeln!(series, "{line}").and_then(|()| series.flush())
}

fn open(dir: &Path, kind: &str, run: u32, file_bytes: u64, budget_bytes: u64) -> LineSeries {
    LineSeries::open(
        dir,
        Name::first(kind, run, RECORD).unwrap(),
        Limits::new(file_bytes, budget_bytes).unwrap(),
        |_: &Name, _| {},
    )
    .unwrap()
}

/// The deletions a series reported, each as its file's name and length.
type Deletions = std::sync::Arc<std::sync::Mutex<Vec<(String, u64)>>>;

/// [`open`], every deletion reported into the [`Deletions`] returned.
fn open_reporting(
    dir: &Path,
    kind: &str,
    run: u32,
    file_bytes: u64,
    budget_bytes: u64,
) -> (LineSeries, Deletions) {
    let deletions = Deletions::default();
    let into = deletions.clone();
    let series = LineSeries::open(
        dir,
        Name::first(kind, run, RECORD).unwrap(),
        Limits::new(file_bytes, budget_bytes).unwrap(),
        move |name: &Name, bytes| into.lock().unwrap().push((name.to_string(), bytes)),
    )
    .unwrap();
    (series, deletions)
}

#[test]
fn each_deletion_at_the_open_and_at_a_roll_reaches_the_caller_with_its_length() {
    let dir = tempfile::tempdir().unwrap();
    // Two files of an earlier run, 8 bytes each, and a file of another kind
    // over the budget alone, which is not the series' to delete or report.
    fs::write(dir.path().join(name("turn", 1, 0)), "a".repeat(8)).unwrap();
    fs::write(dir.path().join(name("turn", 1, 1)), "b".repeat(8)).unwrap();
    fs::write(dir.path().join(name("other", 1, 0)), "c".repeat(100)).unwrap();

    // At the open, 16 bytes and a whole file of 10 exceed 20: the oldest
    // goes, and 8 and 10 fit.
    let (mut series, deletions) = open_reporting(dir.path(), "turn", 2, 10, 20);
    assert_eq!(*deletions.lock().unwrap(), [(name("turn", 1, 0), 8)]);

    // A roll closes 10 bytes: 8, 10 and a whole file of 10 exceed 20, so the
    // other file of run 1 goes.
    line(&mut series, "123456789").unwrap();
    line(&mut series, "123456789").unwrap();
    assert_eq!(series.current().seq(), 1);
    assert_eq!(
        *deletions.lock().unwrap(),
        [(name("turn", 1, 0), 8), (name("turn", 1, 1), 8)]
    );
    assert!(
        files(dir.path())
            .iter()
            .any(|(n, _)| n == &name("other", 1, 0))
    );
}

#[test]
fn a_name_reads_back_as_written() {
    let first = Name::first("turn", 7, RECORD).unwrap();
    assert_eq!(first.to_string(), name("turn", 7, 0));
    let next = first.next().unwrap();
    assert_eq!(Name::parse(&next.to_string()), Some(next.clone()));
    assert_eq!(
        (next.run(), next.record_id(), next.seq(), next.kind()),
        (7, RECORD, 1, "turn")
    );
    assert_eq!(
        Name::parse(&name("front_end", 1, 2)).unwrap().kind(),
        "front_end"
    );
}

#[test]
fn a_name_that_is_not_a_series_name_is_none() {
    for bad in [
        format!("0000000001-{RECORD}-0000000000.flog"),
        format!("0000000001-{RECORD}-0000000000.turn.json"),
        format!("0000000001-{RECORD}-0000000000..jsonl"),
        format!("0000000001-{RECORD}-0000000000.Turn.jsonl"),
        format!("0000000001-{RECORD}-000000000.turn.jsonl"),
        format!("000000000x-{RECORD}-0000000000.turn.jsonl"),
        format!("9999999999-{RECORD}-0000000000.turn.jsonl"),
        "0000000001-0123456789ABCDEF0123456789ABCDEF-0000000000.turn.jsonl".to_owned(),
    ] {
        assert_eq!(Name::parse(&bad), None, "{bad}");
    }
    assert_eq!(
        Name::first("", 1, RECORD),
        Err(NameError::Kind(String::new()))
    );
    assert_eq!(
        Name::first("turn-1", 1, RECORD),
        Err(NameError::Kind("turn-1".to_owned()))
    );
    assert_eq!(
        Name::first("turn", 1, "abc"),
        Err(NameError::RecordId("abc".to_owned()))
    );
    let last = Name::parse(&name("turn", 1, u32::MAX)).unwrap();
    assert_eq!(last.next(), None);
}

#[test]
fn limits_refuse_an_empty_file_and_a_budget_under_two_files() {
    assert_eq!(
        Limits::new(0, 100),
        Err(LimitsError::FileEmpty { budget_bytes: 100 })
    );
    assert_eq!(
        Limits::new(10, 19),
        Err(LimitsError::BudgetTooSmall {
            file_bytes: 10,
            budget_bytes: 19
        })
    );
    assert_eq!(
        Limits::new(u64::MAX, u64::MAX),
        Err(LimitsError::BudgetTooSmall {
            file_bytes: u64::MAX,
            budget_bytes: u64::MAX
        })
    );
    let limits = Limits::new(10, 20).unwrap();
    assert_eq!((limits.file_bytes(), limits.budget_bytes()), (10, 20));
}

#[test]
fn a_line_that_would_pass_the_file_size_starts_the_next_file_and_no_line_is_split() {
    let dir = tempfile::tempdir().unwrap();
    let mut series = open(dir.path(), "turn", 1, 10, 1000);
    // 5 bytes with the newline: under the size.
    line(&mut series, "aaaa").unwrap();
    assert_eq!(series.current().seq(), 0);
    // 10 bytes in all: at the size, still the first file.
    line(&mut series, "bbbb").unwrap();
    assert_eq!(series.current().seq(), 0);
    // One line past the size by itself: a file of its own, whole.
    line(&mut series, "cccccccccccccccccccc").unwrap();
    assert_eq!(series.current().seq(), 1);
    line(&mut series, "d").unwrap();
    assert_eq!(series.current().seq(), 2);
    assert_eq!(
        files(dir.path()),
        vec![
            (name("turn", 1, 0), "aaaa\nbbbb\n".to_owned()),
            (name("turn", 1, 1), "cccccccccccccccccccc\n".to_owned()),
            (name("turn", 1, 2), "d\n".to_owned()),
        ]
    );
}

#[test]
fn a_write_is_held_until_a_flush_lands_it_whole() {
    let dir = tempfile::tempdir().unwrap();
    let mut series = open(dir.path(), "turn", 1, 4, 1000);
    line(&mut series, "a").unwrap();
    series.write_all(b"bbb").unwrap();
    series.write_all(b"bbbbb\n").unwrap();
    assert_eq!(series.current().seq(), 0);
    assert_eq!(
        files(dir.path()),
        vec![(name("turn", 1, 0), "a\n".to_owned())]
    );
    series.flush().unwrap();
    assert_eq!(series.current().seq(), 1);
    assert_eq!(
        files(dir.path()),
        vec![
            (name("turn", 1, 0), "a\n".to_owned()),
            (name("turn", 1, 1), "bbbbbbbb\n".to_owned()),
        ]
    );
}

#[test]
fn at_the_least_budget_the_file_just_closed_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let mut series = open(dir.path(), "turn", 1, 10, 20);
    // Lines of 6 bytes: each file holds one, and no file passes the size.
    for i in 0..3 {
        line(&mut series, "abcde").unwrap();
        assert_eq!(series.current().seq(), i);
    }
    // Each roll kept the file it closed and deleted only older ones.
    assert_eq!(
        files(dir.path()),
        vec![
            (name("turn", 1, 1), "abcde\n".to_owned()),
            (name("turn", 1, 2), "abcde\n".to_owned()),
        ]
    );

    // A run's first file kept at its first roll, where it holds the file
    // size or less, as a replay of the run needs.
    let mut series = open(dir.path(), "turn", 2, 10, 20);
    line(&mut series, "abcd").unwrap();
    line(&mut series, "abcd").unwrap();
    line(&mut series, "x").unwrap();
    assert_eq!(series.current().seq(), 1);
    assert!(files(dir.path()).contains(&(name("turn", 2, 0), "abcd\nabcd\n".to_owned())));

    // A single line longer than the budget less the file size goes at the
    // roll after it.
    let mut series = open(dir.path(), "turn", 3, 10, 20);
    line(&mut series, "0123456789").unwrap();
    line(&mut series, "x").unwrap();
    assert_eq!(series.current().seq(), 1);
    assert!(
        files(dir.path())
            .iter()
            .all(|(n, _)| n != &name("turn", 3, 0))
    );
}

#[test]
fn the_oldest_files_go_first_across_runs_and_the_kind_stays_within_the_budget() {
    let dir = tempfile::tempdir().unwrap();
    let (file_bytes, budget_bytes) = (10, 30);
    // An earlier run: two files of 10 bytes.
    let mut earlier = open(dir.path(), "turn", 1, file_bytes, budget_bytes);
    for _ in 0..2 {
        line(&mut earlier, "012345678").unwrap();
    }
    drop(earlier);
    assert_eq!(kind_bytes(dir.path(), "turn"), 20);

    // Opening run 2 keeps 20 bytes of closed files and a whole file more
    // within the budget of 30.
    let mut series = open(dir.path(), "turn", 2, file_bytes, budget_bytes);
    assert_eq!(
        files(dir.path())
            .into_iter()
            .map(|(n, _)| n)
            .collect::<Vec<_>>(),
        vec![name("turn", 1, 0), name("turn", 1, 1), name("turn", 2, 0)]
    );
    let mut longest = 0u64;
    for i in 0..40 {
        let text = "x".repeat(i % 13);
        longest = longest.max(text.len() as u64 + 1);
        line(&mut series, &text).unwrap();
        assert!(
            kind_bytes(dir.path(), "turn") <= budget_bytes + text.len() as u64 + 1,
            "after line {i}: {:?}",
            files(dir.path())
        );
    }
    let left: Vec<String> = files(dir.path()).into_iter().map(|(n, _)| n).collect();
    // The earlier run's files went first, and what is left is the newest of
    // run 2, consecutive up to the file being written.
    assert!(
        left.iter().all(|n| n.starts_with("0000000002-")),
        "{left:?}"
    );
    let seqs: Vec<u32> = left.iter().map(|n| Name::parse(n).unwrap().seq()).collect();
    assert_eq!(*seqs.last().unwrap(), series.current().seq());
    assert!(seqs.windows(2).all(|p| p[1] == p[0] + 1), "{seqs:?}");
    assert!(longest > file_bytes);
}

#[test]
fn other_kinds_and_recordings_are_neither_counted_nor_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let flog = format!("0000000001-{RECORD}-0000000000.flog");
    let other = name("other", 1, 0);
    let stray = "notes.jsonl";
    let big = "y".repeat(1000);
    for kept in [&flog, &other, &stray.to_owned()] {
        fs::write(dir.path().join(kept), &big).unwrap();
    }
    let mut series = open(dir.path(), "turn", 1, 10, 20);
    for _ in 0..10 {
        line(&mut series, "012345678").unwrap();
    }
    let found = files(dir.path());
    for kept in [&flog, &other, &stray.to_owned()] {
        assert!(
            found.iter().any(|(n, c)| n == kept && *c == big),
            "{kept} {found:?}"
        );
    }
    assert!(kind_bytes(dir.path(), "turn") <= 20);
    assert_eq!(series.current().seq(), 9);
}

#[test]
fn open_refuses_an_existing_first_file_and_a_later_one_before_deleting() {
    let dir = tempfile::tempdir().unwrap();
    let old = name("turn", 1, 0);
    fs::write(dir.path().join(&old), "z".repeat(100)).unwrap();
    let limits = Limits::new(10, 20).unwrap();
    let refused = LineSeries::open(
        dir.path(),
        Name::first("turn", 1, RECORD).unwrap(),
        limits,
        |_: &Name, _| {},
    );
    assert!(
        matches!(&refused, Err(SeriesError::Exists(p)) if p == &dir.path().join(&old)),
        "{refused:?}"
    );
    let later = Name::first("turn", 2, RECORD).unwrap().next().unwrap();
    let refused = LineSeries::open(dir.path(), later, limits, |_: &Name, _| {});
    assert!(
        matches!(refused, Err(SeriesError::NotFirst { seq: 1, .. })),
        "{refused:?}"
    );
    // Nothing was deleted, though the old file is over the budget.
    assert_eq!(files(dir.path()).len(), 1);
}

#[test]
fn open_refuses_a_run_not_above_every_run_of_its_kind_before_deleting() {
    let dir = tempfile::tempdir().unwrap();
    let limits = Limits::new(5, 20).unwrap();
    // A later run's file of 15 bytes: a run opened below it would have its
    // own files deleted first at its rolls.
    let later = format!("0000000005-{OTHER_RECORD}-0000000000.turn.jsonl");
    fs::write(dir.path().join(&later), "z".repeat(15)).unwrap();
    for run in [1, 5] {
        let refused = LineSeries::open(
            dir.path(),
            Name::first("turn", run, RECORD).unwrap(),
            limits,
            |_: &Name, _| {},
        );
        assert!(
            matches!(
                &refused,
                Err(SeriesError::NotAfter { kind, run: r, highest: 5 }) if kind == "turn" && *r == run
            ),
            "run {run}: {refused:?}"
        );
    }
    // Another kind's later run is no bar, and the refusals deleted nothing.
    open(dir.path(), "other", 1, 5, 20);
    assert!(files(dir.path()).iter().any(|(n, _)| n == &later));
    let mut series = open(dir.path(), "turn", 6, 5, 20);
    line(&mut series, "abcd").unwrap();
    line(&mut series, "abcd").unwrap();
    assert!(files(dir.path()).contains(&(name("turn", 6, 0), "abcd\n".to_owned())));
}

#[test]
fn a_creation_that_fails_is_an_error_from_flush_and_the_series_writes_nothing_more() {
    let dir = tempfile::tempdir().unwrap();
    let mut series = open(dir.path(), "turn", 1, 5, 1000);
    fs::write(dir.path().join(name("turn", 1, 1)), "in the way\n").unwrap();
    line(&mut series, "abcd").unwrap();
    let failed = line(&mut series, "efgh");
    assert_eq!(
        failed.unwrap_err().kind(),
        io::ErrorKind::AlreadyExists,
        "creating the next file over an existing one"
    );
    assert!(series.write(b"more\n").is_err());
    assert!(series.flush().is_err());
    assert_eq!(
        fs::read_to_string(dir.path().join(name("turn", 1, 0))).unwrap(),
        "abcd\n"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join(name("turn", 1, 1))).unwrap(),
        "in the way\n"
    );
}

#[test]
fn a_deletion_that_fails_is_an_error_from_flush() {
    let dir = tempfile::tempdir().unwrap();
    let mut series = open(dir.path(), "turn", 1, 5, 10);
    line(&mut series, "abcd").unwrap();
    line(&mut series, "efgh").unwrap();
    assert_eq!(series.current().seq(), 1);
    // The next roll must delete file 0, and the directory refuses it.
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();
    let failed = line(&mut series, "ijkl");
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
    let e = failed.unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}");
    assert!(e.to_string().starts_with("deleting "), "{e}");
    assert!(series.flush().is_err());
}

fn select_names(dir: &Path, run: u32) -> Result<Vec<String>, SelectError> {
    select(dir, "turn", run, RECORD).map(|s| {
        s.files
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap().to_owned())
            .collect()
    })
}

#[test]
fn select_orders_by_seq_and_refuses_a_missing_first_or_between() {
    let dir = tempfile::tempdir().unwrap();
    for seq in [2, 0, 1, 10] {
        fs::write(dir.path().join(name("turn", 3, seq)), "").unwrap();
    }
    fs::write(dir.path().join(name("other", 3, 3)), "").unwrap();
    fs::write(
        dir.path()
            .join(format!("0000000003-{OTHER_RECORD}-0000000003.turn.jsonl")),
        "",
    )
    .unwrap();
    assert!(matches!(
        select_names(dir.path(), 3),
        Err(SelectError::MissingBetween {
            after: 2,
            before: 10
        })
    ));
    fs::remove_file(dir.path().join(name("turn", 3, 10))).unwrap();
    assert_eq!(
        select_names(dir.path(), 3).unwrap(),
        vec![name("turn", 3, 0), name("turn", 3, 1), name("turn", 3, 2)]
    );
    fs::remove_file(dir.path().join(name("turn", 3, 0))).unwrap();
    assert!(matches!(
        select_names(dir.path(), 3),
        Err(SelectError::MissingFirst { seq: 1 })
    ));
    assert!(matches!(
        select_names(dir.path(), 4),
        Err(SelectError::NoFiles { run: 4, .. })
    ));
    assert!(matches!(
        select(dir.path(), "Turn", 3, RECORD),
        Err(SelectError::Name(NameError::Kind(_)))
    ));
}

#[test]
fn lines_reads_every_line_across_files_and_leaves_out_a_torn_tail() {
    let dir = tempfile::tempdir().unwrap();
    let mut series = open(dir.path(), "turn", 1, 12, 1000);
    let written: Vec<String> = (0..9)
        .map(|i| format!("{{\"n\":{i},\"t\":\"é\\\"\"}}"))
        .collect();
    for l in &written {
        line(&mut series, l).unwrap();
    }
    write!(series, "{{\"torn\":").unwrap();
    series.flush().unwrap();
    drop(series);
    let selected = select(dir.path(), "turn", 1, RECORD).unwrap();
    assert!(selected.files.len() > 2);
    let read: Vec<String> = lines(&selected).map(|l| l.unwrap()).collect();
    assert_eq!(read, written);
}

#[test]
fn lines_refuses_a_torn_line_before_a_later_file_and_stops() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(name("turn", 1, 0)), "a\nb").unwrap();
    fs::write(dir.path().join(name("turn", 1, 1)), "c\n").unwrap();
    let selected = select(dir.path(), "turn", 1, RECORD).unwrap();
    let mut read = lines(&selected);
    assert_eq!(read.next().unwrap().unwrap(), "a");
    assert_eq!(
        read.next().unwrap().unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert!(read.next().is_none());
}

#[test]
fn lines_refuses_a_line_that_is_not_utf8_and_a_file_gone_since_selection() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(name("turn", 1, 0)), b"ok\n\xff\n").unwrap();
    fs::write(dir.path().join(name("turn", 1, 1)), "c\n").unwrap();
    let selected = select(dir.path(), "turn", 1, RECORD).unwrap();
    let read: Vec<io::Result<String>> = lines(&selected).collect();
    assert_eq!(read.len(), 2);
    assert_eq!(read[0].as_ref().unwrap(), "ok");
    assert_eq!(
        read[1].as_ref().unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );

    fs::remove_file(dir.path().join(name("turn", 1, 1))).unwrap();
    fs::write(dir.path().join(name("turn", 1, 0)), "ok\n").unwrap();
    let read: Vec<io::Result<String>> = lines(&selected).collect();
    assert_eq!(read.len(), 2);
    assert_eq!(
        read[1].as_ref().unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
}
