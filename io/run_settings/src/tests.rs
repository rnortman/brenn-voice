use std::fs;
use std::path::Path;

use super::{KIND, LoadError, Name, load, save};

const ID: &str = "0123456789abcdef0123456789abcdef";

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

#[test]
fn a_copy_is_named_for_its_run_and_loaded_back_byte_for_byte() {
    let dir = tempfile::tempdir().unwrap();
    recording(dir.path(), 3, ID);
    assert!(load(dir.path(), 3, ID).unwrap().is_none());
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
