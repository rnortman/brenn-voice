//! The Reachy payload's `run`, interpreted by bash in POSIX mode.
//!
//! Each case copies `run` (`REACHY_RUN`) into a temporary payload directory
//! beside a stub `flex_assistant` that records its arguments and working
//! directory in a directory of its own, and runs it by its full path from
//! another directory, as brenn-os does. Every run holds that `run` wrote
//! nothing in the payload or the working directory, and nothing in the
//! scratch directory but `recordings`.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const STUB: &str = "#!/bin/bash\necho \"$* in $(pwd -P)\" > \"$STUB_RECORD\"\n";

struct Payload {
    root: tempfile::TempDir,
    _records: tempfile::TempDir,
    record: PathBuf,
}

/// Every path under `dir`, relative to it.
fn listing(dir: &Path) -> BTreeSet<PathBuf> {
    let mut paths = BTreeSet::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in fs::read_dir(&next).expect("read a directory") {
            let path = entry.expect("a directory entry").path();
            if path.is_dir() {
                pending.push(path.clone());
            }
            paths.insert(path.strip_prefix(dir).expect("under dir").to_path_buf());
        }
    }
    paths
}

impl Payload {
    fn new(with_settings: bool) -> Payload {
        let root = tempfile::tempdir().expect("a payload directory");
        let run = std::env::var("REACHY_RUN").expect("REACHY_RUN");
        fs::copy(run, root.path().join("run")).expect("copy run");
        let stub = root.path().join("flex_assistant");
        fs::write(&stub, STUB).expect("write the stub");
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).expect("chmod the stub");
        if with_settings {
            fs::write(root.path().join("settings.toml"), "").expect("write settings.toml");
        }
        let records = tempfile::tempdir().expect("a directory for the stub's record");
        let record = records.path().join("stub-record");
        Payload {
            root,
            _records: records,
            record,
        }
    }

    fn run(&self, tmpdir: Option<&Path>) -> Output {
        let elsewhere = tempfile::tempdir().expect("a working directory");
        let payload_before = listing(self.root.path());
        let scratch_before = tmpdir.filter(|dir| dir.is_dir()).map(listing);
        let mut command = Command::new("/bin/bash");
        command
            .arg("--posix")
            .arg(self.root.path().join("run"))
            .current_dir(elsewhere.path())
            .env("STUB_RECORD", &self.record)
            .env_remove("TMPDIR");
        if let Some(tmpdir) = tmpdir {
            command.env("TMPDIR", tmpdir);
        }
        let output = command.output().expect("run bash");
        assert_eq!(listing(self.root.path()), payload_before, "{output:?}");
        assert!(listing(elsewhere.path()).is_empty(), "{output:?}");
        if let (Some(tmpdir), Some(before)) = (tmpdir, scratch_before) {
            assert!(before.is_empty());
            let after = listing(tmpdir);
            assert!(
                after.iter().all(|path| path == Path::new("recordings")),
                "{after:?}"
            );
        }
        output
    }

    fn stub_ran(&self) -> bool {
        self.record.exists()
    }
}

#[test]
fn run_starts_the_assistant_on_the_payload_settings() {
    let payload = Payload::new(true);
    let scratch = tempfile::tempdir().expect("a scratch directory");
    let output = payload.run(Some(scratch.path()));
    assert!(output.status.success(), "{output:?}");
    let record = fs::read_to_string(&payload.record).expect("the stub ran");
    let root = payload.root.path().canonicalize().expect("canonical root");
    assert_eq!(
        record,
        format!("--settings settings.toml in {}\n", root.display())
    );
    assert!(scratch.path().join("recordings").is_dir());
}

#[test]
fn run_fails_naming_settings_toml_when_the_payload_has_none() {
    let payload = Payload::new(false);
    let scratch = tempfile::tempdir().expect("a scratch directory");
    let output = payload.run(Some(scratch.path()));
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("settings.toml"), "{stderr}");
    assert!(!payload.stub_ran());
}

#[test]
fn run_fails_without_tmpdir() {
    let payload = Payload::new(true);
    let output = payload.run(None);
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("TMPDIR"), "{stderr}");
    assert!(!payload.stub_ran());
}

#[test]
fn run_fails_when_tmpdir_names_no_directory() {
    let payload = Payload::new(true);
    let scratch = tempfile::tempdir().expect("a scratch directory");
    let output = payload.run(Some(&scratch.path().join("absent")));
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("TMPDIR"), "{stderr}");
    assert!(!payload.stub_ran());
    assert!(!scratch.path().join("absent").exists());
}
