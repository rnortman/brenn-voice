use std::fs;
use std::sync::{Arc, Mutex};

use super::*;

const RECORD: &str = "0123456789abcdef0123456789abcdef";
const OTHER_RECORD: &str = "fedcba9876543210fedcba9876543210";

fn name(kind: &str, run: u32, seq: u32) -> Name {
    let mut n = Name::first(kind, run, RECORD).unwrap();
    for _ in 0..seq {
        n = n.next().unwrap();
    }
    n
}

type Deleted = Arc<Mutex<Vec<(String, u64)>>>;

fn open(dir: &Path, run: u32, budget: u64) -> (StateSeries, Deleted) {
    let deleted = Deleted::default();
    let tell = deleted.clone();
    let series = StateSeries::open(dir, "turn", run, budget, move |name, bytes| {
        tell.lock().unwrap().push((name.to_string(), bytes))
    })
    .unwrap();
    (series, deleted)
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn a_name_is_a_state_name_and_no_other() {
    let first = Name::first("turn", 3, RECORD).unwrap();
    assert_eq!(
        first.to_string(),
        format!("0000000003-{RECORD}-0000000000.turn.state")
    );
    assert_eq!(Name::parse(&first.to_string()), Some(first));
    for other in [
        format!("0000000003-{RECORD}-0000000000.turn.jsonl"),
        format!("0000000003-{RECORD}-0000000000.flog"),
    ] {
        assert_eq!(Name::parse(&other), None, "{other}");
    }
}

#[test]
fn a_write_is_whole_under_its_name_and_reads_back() {
    let dir = tempfile::tempdir().unwrap();
    let (mut series, deleted) = open(dir.path(), 1, 100);
    let bytes: Vec<u8> = (0..40).collect();
    series.write(&name("turn", 1, 0), &bytes).unwrap();
    assert_eq!(names_in(dir.path()), [name("turn", 1, 0).to_string()]);
    let found = list(dir.path(), "turn", 1, RECORD).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name, name("turn", 1, 0));
    assert_eq!(found[0].bytes, 40);
    assert_eq!(read(&found[0].path).unwrap(), bytes);
    assert!(deleted.lock().unwrap().is_empty());
}

#[test]
fn the_oldest_are_deleted_to_fit_earlier_runs_first() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(name("turn", 1, 0).to_string()), [0; 30]).unwrap();
    fs::write(dir.path().join(name("turn", 1, 1).to_string()), [0; 20]).unwrap();
    fs::write(dir.path().join(name("other", 1, 0).to_string()), [0; 90]).unwrap();
    fs::write(dir.path().join("notes.txt"), [0; 90]).unwrap();
    let (mut series, deleted) = open(dir.path(), 2, 100);
    series.write(&name("turn", 2, 0), &[1; 40]).unwrap();
    assert!(deleted.lock().unwrap().is_empty());
    // 30 + 20 + 40 + 40 is over 100: run 1's first goes, and that fits.
    series.write(&name("turn", 2, 1), &[1; 40]).unwrap();
    assert_eq!(
        *deleted.lock().unwrap(),
        [(name("turn", 1, 0).to_string(), 30)]
    );
    // 20 + 40 + 40 + 60 is over 100 by 60: run 1's last and run 2's first go.
    series.write(&name("turn", 2, 2), &[1; 60]).unwrap();
    assert_eq!(
        *deleted.lock().unwrap(),
        [
            (name("turn", 1, 0).to_string(), 30),
            (name("turn", 1, 1).to_string(), 20),
            (name("turn", 2, 0).to_string(), 40),
        ]
    );
    let mut left = vec![
        name("other", 1, 0).to_string(),
        name("turn", 2, 1).to_string(),
        name("turn", 2, 2).to_string(),
        "notes.txt".to_owned(),
    ];
    left.sort();
    assert_eq!(names_in(dir.path()), left);
}

#[test]
fn bytes_over_the_budget_another_kind_another_run_and_a_name_present_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (mut series, deleted) = open(dir.path(), 1, 100);
    series.write(&name("turn", 1, 0), &[0; 60]).unwrap();
    let e = series.write(&name("turn", 1, 1), &[0; 101]).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{e}");
    assert!(e.to_string().contains("101 bytes"), "{e}");
    let e = series.write(&name("other", 1, 1), &[0; 1]).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{e}");
    let e = series.write(&name("turn", 2, 0), &[0; 1]).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{e}");
    assert!(e.to_string().contains("run, 1"), "{e}");
    let e = series.write(&name("turn", 1, 0), &[0; 1]).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::AlreadyExists, "{e}");
    assert!(deleted.lock().unwrap().is_empty());
    assert_eq!(names_in(dir.path()), [name("turn", 1, 0).to_string()]);
    // A file of exactly the budget is taken, and leaves nothing else.
    series.write(&name("turn", 1, 1), &[0; 100]).unwrap();
    assert_eq!(names_in(dir.path()), [name("turn", 1, 1).to_string()]);
}

#[test]
fn open_deletes_the_kind_s_temporary_files_and_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    let left_by_a_cut = format!("{}.tmp", name("turn", 1, 2));
    let others = [
        name("turn", 1, 1).to_string(),
        format!("{}.tmp", name("other", 1, 0)),
        "notes.tmp".to_owned(),
    ];
    fs::write(dir.path().join(&left_by_a_cut), [0; 5]).unwrap();
    for other in &others {
        fs::write(dir.path().join(other), [0; 5]).unwrap();
    }
    let (_series, deleted) = open(dir.path(), 2, 100);
    let mut expected = others.to_vec();
    expected.sort();
    assert_eq!(names_in(dir.path()), expected);
    assert!(deleted.lock().unwrap().is_empty());
}

#[test]
fn open_refuses_a_kind_that_is_no_label_and_a_budget_of_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let e = StateSeries::open(dir.path(), "Turn", 1, 100, |_, _| {}).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{e}");
    let e = StateSeries::open(dir.path(), "turn", 1, 0, |_, _| {}).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{e}");
}

#[test]
fn open_refuses_a_run_not_above_every_run_of_the_kind_naming_the_highest() {
    let dir = tempfile::tempdir().unwrap();
    let stale = name("turn", 5, 3).to_string();
    let left_by_a_cut = format!("{}.tmp", name("turn", 5, 4));
    for file in [
        name("turn", 2, 0).to_string(),
        stale.clone(),
        name("other", 9, 0).to_string(),
        left_by_a_cut.clone(),
    ] {
        fs::write(dir.path().join(file), [0; 5]).unwrap();
    }
    let before = names_in(dir.path());
    for run in [1, 5] {
        let e = StateSeries::open(dir.path(), "turn", run, 100, |_, _| {}).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{e}");
        assert!(e.to_string().contains("not above run 5"), "{e}");
        assert!(e.to_string().contains(&stale), "{e}");
    }
    // Refused before anything is deleted, the temporary file included.
    assert_eq!(names_in(dir.path()), before);
    // Another kind's later run is no bar.
    let (_series, _) = open(dir.path(), 6, 100);
    assert!(!names_in(dir.path()).contains(&left_by_a_cut));
}

#[test]
fn list_gives_one_run_s_files_in_seq_order() {
    let dir = tempfile::tempdir().unwrap();
    for (kind, run, seq, len) in [
        ("turn", 2, 3, 3),
        ("turn", 2, 1, 1),
        ("turn", 1, 0, 9),
        ("turn", 3, 0, 9),
        ("other", 2, 0, 9),
    ] {
        fs::write(
            dir.path().join(name(kind, run, seq).to_string()),
            vec![0; len],
        )
        .unwrap();
    }
    fs::write(
        dir.path()
            .join(format!("0000000002-{OTHER_RECORD}-0000000000.turn.state")),
        [0; 9],
    )
    .unwrap();
    fs::write(
        dir.path().join(format!("{}.tmp", name("turn", 2, 4))),
        [0; 9],
    )
    .unwrap();
    let found = list(dir.path(), "turn", 2, RECORD).unwrap();
    let seen: Vec<(u32, u64)> = found.iter().map(|f| (f.name.seq(), f.bytes)).collect();
    assert_eq!(seen, [(1, 1), (3, 3)]);
    assert!(list(dir.path(), "turn", 4, RECORD).unwrap().is_empty());
    let e = list(dir.path(), "turn", 2, "abc").unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{e}");
}

/// An extension other than a state series' own.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Notes;

impl Extension for Notes {
    const EXTENSION: &'static str = ".notes";
}

#[test]
fn a_whole_write_of_another_extension_is_whole_and_refuses_a_name_present() {
    let dir = tempfile::tempdir().unwrap();
    let name = KindName::<Notes>::first("run_notes", 3, RECORD).unwrap();
    write_whole(dir.path(), &name, b"first").unwrap();
    assert_eq!(
        names_in(dir.path()),
        [format!("0000000003-{RECORD}-0000000000.run_notes.notes")]
    );
    let path = dir.path().join(name.to_string());
    let e = write_whole(dir.path(), &name, b"second").unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::AlreadyExists, "{e}");
    assert_eq!(e.to_string(), format!("{} already exists", path.display()));
    assert_eq!(fs::read(&path).unwrap(), b"first");
}

#[test]
fn temporaries_of_one_kind_and_extension_are_deleted_and_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    let notes = |kind: &str, run: u32| KindName::<Notes>::first(kind, run, RECORD).unwrap();
    let left = format!("{}.tmp", notes("run_notes", 1));
    let others = [
        notes("run_notes", 2).to_string(),
        format!("{}.tmp", notes("other", 1)),
        format!("{}.tmp", name("run_notes", 1, 0)),
        "notes.tmp".to_owned(),
    ];
    fs::write(dir.path().join(&left), [0; 5]).unwrap();
    for other in &others {
        fs::write(dir.path().join(other), [0; 5]).unwrap();
    }
    remove_temporaries::<Notes>(dir.path(), "run_notes").unwrap();
    let mut expected = others.to_vec();
    expected.sort();
    assert_eq!(names_in(dir.path()), expected);
    // A temporary file present refuses a write of its name until deleted.
    fs::write(dir.path().join(&left), [0; 5]).unwrap();
    let e = write_whole(dir.path(), &notes("run_notes", 1), b"x").unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::AlreadyExists, "{e}");
    remove_temporaries::<Notes>(dir.path(), "run_notes").unwrap();
    write_whole(dir.path(), &notes("run_notes", 1), b"x").unwrap();
}
