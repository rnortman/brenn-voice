use super::*;
use std::os::unix::fs::PermissionsExt;

/// A file at `mode` in a temporary directory.
fn file_at(mode: u32) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("a temp dir");
    let path = dir.path().join("secret");
    std::fs::write(&path, "s3cret").expect("the fixture writes");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))
        .expect("the fixture chmods");
    (dir, path)
}

fn write_token(dir: &tempfile::TempDir, name: &str, contents: &str, mode: u32) -> PathBuf {
    let path = dir.path().join(name);
    std::fs::write(&path, contents).expect("the fixture writes");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))
        .expect("the fixture chmods");
    path
}

fn load(path: &Path, posture: Posture) -> Result<Secret, SecretError> {
    Secret::read(path, "token file", posture)
}

#[test]
fn owner_only_table() {
    // The posture is about *other* accounts; a 0400 key is stricter, not
    // wrong.
    for (mode, accepted) in [
        (0o600, true),
        (0o400, true),
        (0o640, false),
        (0o644, false),
        (0o622, false),
        (0o666, false),
    ] {
        let (_dir, path) = file_at(mode);
        let answer = mode_error(&path, "psk file", Posture::OwnerOnly);
        if accepted {
            assert_eq!(answer, None, "mode {mode:04o}");
        } else {
            let message = answer.unwrap_or_else(|| panic!("mode {mode:04o} is refused"));
            assert!(
                message.starts_with(&format!("psk file mode {mode:04o}")),
                "{message}"
            );
            assert!(message.contains("group/world-accessible"), "{message}");
            assert!(message.contains("chmod 600"), "{message}");
        }
    }
}

#[test]
fn payload_table() {
    for (mode, accepted) in [
        (0o600, true),
        (0o400, true),
        (0o640, true),
        (0o644, true),
        (0o622, false),
        (0o666, false),
    ] {
        let (_dir, path) = file_at(mode);
        let answer = mode_error(&path, "token file", Posture::Payload);
        if accepted {
            assert_eq!(answer, None, "mode {mode:04o}");
        } else {
            let message = answer.unwrap_or_else(|| panic!("mode {mode:04o} is refused"));
            assert!(
                message.starts_with(&format!("token file mode {mode:04o}")),
                "{message}"
            );
            assert!(message.contains("group/world-writable"), "{message}");
            assert!(message.contains("read-only"), "{message}");
        }
    }
}

#[test]
fn a_missing_file_is_the_readers_problem_not_this_checks() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let absent = dir.path().join("absent");
    for posture in [Posture::OwnerOnly, Posture::Payload] {
        assert_eq!(mode_error(&absent, "token file", posture), None);
    }
}

#[test]
fn a_private_token_file_loads_trimmed() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let path = write_token(&dir, "token", "  s3cret-token\n", 0o600);
    let token = load(&path, Posture::OwnerOnly).expect("a 0600 file loads");
    assert_eq!(token.expose(), "s3cret-token");
    assert_eq!(
        format!("{token:?}"),
        "Secret { bytes: 12 }",
        "the credential must never render"
    );
}

#[test]
fn a_group_or_world_readable_token_file_is_refused() {
    let dir = tempfile::tempdir().expect("a temp dir");
    for mode in [0o640, 0o604, 0o644, 0o660] {
        let path = write_token(&dir, &format!("token-{mode:o}"), "s3cret", mode);
        let error =
            load(&path, Posture::OwnerOnly).expect_err("a readable-by-others token is refused");
        assert!(
            matches!(error, SecretError::Mode { .. }),
            "expected a mode refusal, got {error:?}"
        );
        assert!(
            error.to_string().contains("chmod 600"),
            "the refusal says how to fix it: {error}"
        );
    }
}

#[test]
fn a_token_file_mode_follows_the_posture() {
    let dir = tempfile::tempdir().expect("a temp dir");

    let readable = write_token(&dir, "token-644", "s3cret\n", 0o644);
    let error = load(&readable, Posture::OwnerOnly)
        .expect_err("a world-readable token is refused under OwnerOnly");
    assert!(
        matches!(error, SecretError::Mode { .. }),
        "expected a mode refusal, got {error:?}"
    );
    assert!(error.to_string().contains("chmod 600"), "{error}");
    let token = load(&readable, Posture::Payload).expect("a 0644 payload member loads");
    assert_eq!(token.expose(), "s3cret");

    let private = write_token(&dir, "token-600", "s3cret\n", 0o600);
    for posture in [Posture::OwnerOnly, Posture::Payload] {
        let token = load(&private, posture).expect("a 0600 file loads");
        assert_eq!(token.expose(), "s3cret");
    }

    let writable = write_token(&dir, "token-622", "s3cret\n", 0o622);
    for posture in [Posture::OwnerOnly, Posture::Payload] {
        let error = load(&writable, posture).expect_err("an others-writable token is refused");
        assert!(
            matches!(error, SecretError::Mode { .. }),
            "expected a mode refusal, got {error:?}"
        );
        if posture == Posture::Payload {
            assert!(
                error.to_string().contains("group/world-writable"),
                "{error}"
            );
        }
    }
}

#[test]
fn an_empty_token_file_is_refused_as_empty_not_as_a_credential() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let path = write_token(&dir, "token", "\n  \n", 0o600);
    let error = load(&path, Posture::OwnerOnly).expect_err("whitespace is not a credential");
    assert!(
        matches!(error, SecretError::Empty { .. }),
        "expected an empty refusal, got {error:?}"
    );
}

#[test]
fn a_missing_token_file_reports_as_a_read_failure() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let path = dir.path().join("absent");
    let error = load(&path, Posture::OwnerOnly).expect_err("a missing token is refused");
    assert!(
        matches!(error, SecretError::Read { .. }),
        "a file that is not there has no mode to complain about: {error:?}"
    );
    assert!(error.to_string().contains("absent"), "{error}");
}

#[test]
fn debug_shows_no_byte_of_the_secret() {
    let dir = tempfile::tempdir().expect("a temp dir");
    let path = write_token(&dir, "token", "QJKVWZ\n", 0o600);
    let secret = load(&path, Posture::OwnerOnly).expect("a 0600 file loads");
    let rendered = format!("{secret:?} {secret:#?}");
    for byte in "QJKVWZ".chars() {
        assert!(
            !rendered.contains(byte),
            "{rendered:?} holds {byte:?} of the secret"
        );
    }
}
