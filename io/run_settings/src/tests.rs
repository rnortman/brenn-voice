use std::fs;
use std::io;
use std::path::Path;

use super::{KIND, LoadError, Name, load, save};

const ID: &str = "0123456789abcdef0123456789abcdef";
const OTHER: &str = "fedcba9876543210fedcba9876543210";

fn copy_name(run: u32, record_id: &str) -> String {
    Name::first(KIND, run, record_id)
        .expect("the test's name parts")
        .to_string()
}

/// A recording file of run `run`, `seq` 0, as the recorder names it.
fn recording(dir: &Path, run: u32, record_id: &str) -> String {
    let name = format!("{run:010}-{record_id}-0000000000.flog");
    fs::write(dir.join(&name), b"frames").expect("the fixture writes");
    name
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("the directory lists")
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn a_copy_is_named_for_its_run_and_loaded_back_byte_for_byte() {
    let dir = tempfile::tempdir().unwrap();
    recording(dir.path(), 3, ID);
    let text = "# the run's statement\n[turn]\nlisten_wait_frames = 128000  # kept\n\n";
    save(dir.path(), 3, ID, text).unwrap();
    let name = format!("0000000003-{ID}-0000000000.settings.toml");
    assert_eq!(copy_name(3, ID), name);
    assert_eq!(fs::read_to_string(dir.path().join(&name)).unwrap(), text);
    let loaded = load(dir.path(), 3, ID).unwrap().expect("the copy is there");
    assert_eq!(loaded.path, dir.path().join(&name));
    assert_eq!(loaded.text, text);
}

#[test]
fn a_run_with_no_copy_loads_as_none() {
    let dir = tempfile::tempdir().unwrap();
    recording(dir.path(), 3, ID);
    assert!(load(dir.path(), 3, ID).unwrap().is_none());
    save(dir.path(), 3, ID, "a").unwrap();
    assert!(load(dir.path(), 3, OTHER).unwrap().is_none());
    assert!(load(dir.path(), 4, ID).unwrap().is_none());
}

#[test]
fn a_copy_that_is_not_utf8_is_refused_naming_its_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(copy_name(3, ID));
    fs::write(&path, b"[turn]\nname = \"\xff\"\n").unwrap();
    let refusal = load(dir.path(), 3, ID).unwrap_err();
    assert!(
        matches!(&refusal, LoadError::NotUtf8(p) if *p == path),
        "{refusal:?}"
    );
    assert_eq!(
        refusal.to_string(),
        format!("{} is not UTF-8", path.display())
    );
}

#[test]
fn a_copy_that_cannot_be_read_is_refused_naming_its_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(copy_name(3, ID));
    fs::create_dir(&path).unwrap();
    let refusal = load(dir.path(), 3, ID).unwrap_err();
    assert!(
        matches!(&refusal, LoadError::Io { path: p, .. } if *p == path),
        "{refusal:?}"
    );
    assert!(
        refusal
            .to_string()
            .starts_with(&format!("{}: ", path.display())),
        "{refusal}"
    );
}

#[test]
fn a_copy_already_there_is_refused_and_left_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    recording(dir.path(), 3, ID);
    save(dir.path(), 3, ID, "first").unwrap();
    let refusal = save(dir.path(), 3, ID, "second").unwrap_err();
    assert_eq!(refusal.kind(), io::ErrorKind::AlreadyExists);
    let path = dir.path().join(copy_name(3, ID));
    assert_eq!(
        refusal.to_string(),
        format!("{} already exists", path.display())
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), "first");
}

#[test]
fn a_run_with_no_recording_file_is_refused_and_nothing_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let refusal = save(d, 3, ID, "run 3").unwrap_err();
    assert_eq!(refusal.kind(), io::ErrorKind::NotFound);
    assert_eq!(
        refusal.to_string(),
        format!(
            "{}: no recording file of run 3 and record_id {ID}, which {} would describe",
            d.display(),
            copy_name(3, ID)
        )
    );
    assert!(names(d).is_empty());
    let flog_4 = recording(d, 4, ID);
    let flog_3_other = recording(d, 3, OTHER);
    let copy_2 = copy_name(2, ID);
    fs::write(d.join(&copy_2), "left as it was").unwrap();
    let refusal = save(d, 3, ID, "run 3").unwrap_err();
    assert_eq!(refusal.kind(), io::ErrorKind::NotFound);
    let mut want = vec![flog_4, flog_3_other, copy_2];
    want.sort();
    assert_eq!(names(d), want);
}

#[test]
fn a_record_id_that_is_not_one_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    for id in ["", "0123", "0123456789ABCDEF0123456789ABCDEF", "../x"] {
        let refusal = save(dir.path(), 3, id, "a").unwrap_err();
        assert_eq!(refusal.kind(), io::ErrorKind::InvalidInput, "{id:?}");
        let refusal = load(dir.path(), 3, id).unwrap_err();
        assert!(
            matches!(&refusal, LoadError::Io { error, .. } if error.kind() == io::ErrorKind::InvalidInput),
            "{id:?}: {refusal:?}"
        );
    }
    assert!(names(dir.path()).is_empty());
}

#[test]
fn a_save_deletes_the_copies_of_runs_with_no_recording_left_and_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let flog_1 = recording(d, 1, ID);
    let flog_3 = recording(d, 3, ID);
    let copy_1 = copy_name(1, ID);
    let copy_2 = copy_name(2, ID);
    let copy_1_other = copy_name(1, OTHER);
    for copy in [&copy_1, &copy_2, &copy_1_other] {
        fs::write(d.join(copy), "kept until its recording goes").unwrap();
    }
    let others = [
        format!("0000000002-{ID}-0000000000.turn.jsonl"),
        format!("0000000002-{ID}-0000000000.turn.state"),
        format!("0000000002-{ID}-0000000000.settings.json"),
        "settings.toml".to_string(),
        "notes.txt".to_string(),
    ];
    for other in &others {
        fs::write(d.join(other), "not a copy").unwrap();
    }
    save(d, 3, ID, "run 3").unwrap();
    let mut want = vec![flog_1, flog_3, copy_1, copy_name(3, ID)];
    want.extend(others);
    want.sort();
    assert_eq!(names(d), want);
}

#[test]
fn a_copy_whose_recording_is_not_a_regular_file_is_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    recording(d, 3, ID);
    fs::create_dir(d.join(format!("0000000002-{ID}-0000000000.flog"))).unwrap();
    fs::write(d.join(copy_name(2, ID)), "run 2").unwrap();
    save(d, 3, ID, "run 3").unwrap();
    assert!(!d.join(copy_name(2, ID)).exists());
}

#[test]
fn a_temporary_file_an_earlier_save_left_is_deleted_and_a_save_leaves_none() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    recording(d, 2, ID);
    recording(d, 3, ID);
    let left = format!("{}.tmp", copy_name(2, ID));
    let other_kind = format!("0000000002-{ID}-0000000000.turn.state.tmp");
    fs::write(d.join(&left), "cut short").unwrap();
    fs::write(d.join(&other_kind), "not ours").unwrap();
    save(d, 3, ID, "run 3").unwrap();
    assert!(!d.join(&left).exists());
    assert!(d.join(&other_kind).exists());
    assert!(names(d).iter().all(|n| !n.ends_with(".settings.toml.tmp")));
}

#[test]
fn a_directory_that_cannot_be_listed_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let absent = dir.path().join("absent");
    let refusal = save(&absent, 3, ID, "a").unwrap_err();
    assert_eq!(refusal.kind(), io::ErrorKind::NotFound);
    assert!(
        refusal.to_string().contains(&absent.display().to_string()),
        "{refusal}"
    );
}
