use std::fs;
use std::io;
use std::path::Path;

use frame_log::capture_stream::{Extension, KindName};

use super::{LoadError, Loaded};

const ID: &str = "0123456789abcdef0123456789abcdef";
const OTHER: &str = "fedcba9876543210fedcba9876543210";
const KIND: &str = "note";

/// The test's own extension.
struct Txt;

impl Extension for Txt {
    const EXTENSION: &'static str = ".txt";
}

fn save(dir: &Path, run: u32, record_id: &str, text: &str) -> io::Result<()> {
    super::save::<Txt>(dir, KIND, run, record_id, text.as_bytes())
}

fn load(dir: &Path, run: u32, record_id: &str) -> Result<Option<Loaded>, LoadError> {
    super::load::<Txt>(dir, KIND, run, record_id)
}

fn file_name(run: u32, record_id: &str) -> String {
    KindName::<Txt>::first(KIND, run, record_id)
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
fn a_file_is_named_for_its_run_and_kind_and_loaded_back_byte_for_byte() {
    let dir = tempfile::tempdir().unwrap();
    recording(dir.path(), 3, ID);
    let bytes = b"\x00\xff the run's note\n";
    super::save::<Txt>(dir.path(), KIND, 3, ID, bytes).unwrap();
    let name = format!("0000000003-{ID}-0000000000.note.txt");
    assert_eq!(file_name(3, ID), name);
    assert_eq!(fs::read(dir.path().join(&name)).unwrap(), bytes);
    let loaded = load(dir.path(), 3, ID).unwrap().expect("the file is there");
    assert_eq!(loaded.path, dir.path().join(&name));
    assert_eq!(loaded.bytes, bytes);
}

#[test]
fn a_run_with_no_file_loads_as_none() {
    let dir = tempfile::tempdir().unwrap();
    recording(dir.path(), 3, ID);
    assert!(load(dir.path(), 3, ID).unwrap().is_none());
    save(dir.path(), 3, ID, "a").unwrap();
    assert!(load(dir.path(), 3, OTHER).unwrap().is_none());
    assert!(load(dir.path(), 4, ID).unwrap().is_none());
}

#[test]
fn a_file_that_cannot_be_read_is_refused_naming_its_path() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(file_name(3, ID));
    fs::create_dir(&path).unwrap();
    let refusal = load(dir.path(), 3, ID).unwrap_err();
    assert_eq!(refusal.path, path);
    assert!(
        refusal
            .to_string()
            .starts_with(&format!("{}: ", path.display())),
        "{refusal}"
    );
}

#[test]
fn a_file_already_there_is_refused_and_left_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    recording(dir.path(), 3, ID);
    save(dir.path(), 3, ID, "first").unwrap();
    let refusal = save(dir.path(), 3, ID, "second").unwrap_err();
    assert_eq!(refusal.kind(), io::ErrorKind::AlreadyExists);
    let path = dir.path().join(file_name(3, ID));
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
            file_name(3, ID)
        )
    );
    assert!(names(d).is_empty());
    let flog_4 = recording(d, 4, ID);
    let flog_3_other = recording(d, 3, OTHER);
    let file_2 = file_name(2, ID);
    fs::write(d.join(&file_2), "left as it was").unwrap();
    let refusal = save(d, 3, ID, "run 3").unwrap_err();
    assert_eq!(refusal.kind(), io::ErrorKind::NotFound);
    let mut want = vec![flog_4, flog_3_other, file_2];
    want.sort();
    assert_eq!(names(d), want);
}

#[test]
fn a_record_id_or_kind_that_is_not_one_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    for id in ["", "0123", "0123456789ABCDEF0123456789ABCDEF", "../x"] {
        let refusal = save(dir.path(), 3, id, "a").unwrap_err();
        assert_eq!(refusal.kind(), io::ErrorKind::InvalidInput, "{id:?}");
        let refusal = load(dir.path(), 3, id).unwrap_err();
        assert_eq!(
            refusal.error.kind(),
            io::ErrorKind::InvalidInput,
            "{id:?}: {refusal:?}"
        );
        assert_eq!(refusal.path, dir.path());
    }
    recording(dir.path(), 3, ID);
    for kind in ["", "a.b", "../x"] {
        let refusal = super::save::<Txt>(dir.path(), kind, 3, ID, b"a").unwrap_err();
        assert_eq!(refusal.kind(), io::ErrorKind::InvalidInput, "{kind:?}");
        let refusal = super::load::<Txt>(dir.path(), kind, 3, ID).unwrap_err();
        assert_eq!(
            refusal.error.kind(),
            io::ErrorKind::InvalidInput,
            "{kind:?}"
        );
    }
    assert_eq!(
        names(dir.path()),
        [format!("0000000003-{ID}-0000000000.flog")]
    );
}

#[test]
fn a_save_deletes_the_files_of_runs_with_no_recording_left_and_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let flog_1 = recording(d, 1, ID);
    let flog_3 = recording(d, 3, ID);
    let file_1 = file_name(1, ID);
    let file_2 = file_name(2, ID);
    let file_1_other = file_name(1, OTHER);
    for file in [&file_1, &file_2, &file_1_other] {
        fs::write(d.join(file), "kept until its recording goes").unwrap();
    }
    let others = [
        format!("0000000002-{ID}-0000000000.turn.jsonl"),
        format!("0000000002-{ID}-0000000000.turn.state"),
        format!("0000000002-{ID}-0000000000.note.json"),
        format!("0000000002-{ID}-0000000000.other.txt"),
        "note.txt".to_string(),
        "notes.txt".to_string(),
    ];
    for other in &others {
        fs::write(d.join(other), "not a file of the kind").unwrap();
    }
    save(d, 3, ID, "run 3").unwrap();
    let mut want = vec![flog_1, flog_3, file_1, file_name(3, ID)];
    want.extend(others);
    want.sort();
    assert_eq!(names(d), want);
}

#[test]
fn a_file_of_another_kind_under_the_same_extension_is_neither_deleted_nor_loaded() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    recording(d, 3, ID);
    let other_2 = format!("0000000002-{ID}-0000000000.other.txt");
    let other_3 = format!("0000000003-{ID}-0000000000.other.txt");
    fs::write(d.join(&other_2), "another kind").unwrap();
    fs::write(d.join(&other_3), "another kind").unwrap();
    save(d, 3, ID, "run 3").unwrap();
    assert_eq!(
        fs::read_to_string(d.join(&other_2)).unwrap(),
        "another kind"
    );
    assert_eq!(
        fs::read_to_string(d.join(&other_3)).unwrap(),
        "another kind"
    );
    assert_eq!(load(d, 3, ID).unwrap().expect("ours").bytes, b"run 3");
    assert!(load(d, 2, ID).unwrap().is_none());
}

#[test]
fn a_file_whose_recording_is_not_a_regular_file_is_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    recording(d, 3, ID);
    fs::create_dir(d.join(format!("0000000002-{ID}-0000000000.flog"))).unwrap();
    fs::write(d.join(file_name(2, ID)), "run 2").unwrap();
    save(d, 3, ID, "run 3").unwrap();
    assert!(!d.join(file_name(2, ID)).exists());
}

#[test]
fn a_temporary_file_an_earlier_save_left_is_deleted_and_a_save_leaves_none() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    recording(d, 2, ID);
    recording(d, 3, ID);
    let left = format!("{}.tmp", file_name(2, ID));
    let other_kind = format!("0000000002-{ID}-0000000000.turn.state.tmp");
    fs::write(d.join(&left), "cut short").unwrap();
    fs::write(d.join(&other_kind), "not ours").unwrap();
    save(d, 3, ID, "run 3").unwrap();
    assert!(!d.join(&left).exists());
    assert!(d.join(&other_kind).exists());
    assert!(names(d).iter().all(|n| !n.ends_with(".note.txt.tmp")));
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
