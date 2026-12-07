use super::{load, load_with_text};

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

#[test]
fn the_text_is_the_file_s_bytes_beside_the_statement() {
    let contents = "# a comment\n\n[relay]   # kept as written\nqueue_blocks = 8\n";
    let (_dir, path) = file("run.toml", contents.as_bytes());
    let (mut statement, text) = load_with_text(&path).unwrap();
    assert_eq!(text, contents);
    let blocks: usize = statement
        .section("relay", |relay| relay.count("queue_blocks"))
        .unwrap();
    assert_eq!(blocks, 8);
}

#[test]
fn load_with_text_refuses_as_load_does() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let absent = dir.path().join("absent.toml");
    let (_a, not_utf8) = file("a.toml", b"[relay]\nname = \"\xff\"\n");
    let (_b, not_toml) = file("b.toml", b"[relay]\nqueue_blocks = = 8\n");
    for path in [absent, not_utf8, not_toml] {
        assert_eq!(load_with_text(&path).unwrap_err(), load(&path).unwrap_err());
    }
}
