use super::load;

/// `contents` written to `name` in a temporary directory.
fn file(name: &str, contents: &[u8]) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("a temp dir");
    let path = dir.path().join(name);
    std::fs::write(&path, contents).expect("the fixture writes");
    (dir, path)
}

#[test]
fn a_file_is_read_and_parsed() {
    let (_dir, path) = file("run.toml", b"# a comment\n[relay]\nqueue_blocks = 8\n");
    let mut statement = load(&path).unwrap();
    let blocks: usize = statement
        .section("relay", |relay| relay.count("queue_blocks"))
        .unwrap();
    assert_eq!(blocks, 8);
    statement.finish().unwrap();
}

#[test]
fn a_missing_file_is_refused_naming_its_path() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let path = dir.path().join("absent.toml");
    let refusal = load(&path).unwrap_err();
    assert!(
        refusal.starts_with(&format!("{}: ", path.display())),
        "{refusal}"
    );
}

#[test]
fn a_file_that_is_not_utf8_is_refused_naming_its_path() {
    let (_dir, path) = file("run.toml", b"[relay]\nname = \"\xff\"\n");
    assert_eq!(
        load(&path).unwrap_err(),
        format!("{} is not UTF-8", path.display())
    );
}

#[test]
fn a_file_that_is_not_toml_is_refused_naming_its_path_and_line() {
    let (_dir, path) = file("run.toml", b"[relay]\nqueue_blocks = = 8\n");
    let refusal = load(&path).unwrap_err();
    assert!(
        refusal.starts_with(&format!("{}: ", path.display())),
        "{refusal}"
    );
    assert!(refusal.contains("line 2"), "{refusal}");
}
