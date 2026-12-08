//! The Reachy payload's push, `push.sh`, interpreted by bash.
//!
//! Each case runs `push.sh` (`REACHY_PUSH`) with `PATH` led by a directory
//! holding a stub `ssh`, which writes its arguments one to a line and copies
//! its standard input to files of its own, and exits with `STUB_STATUS`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const STUB: &str = "#!/bin/bash\n\
    printf '%s\\n' \"$@\" > \"$STUB_DIR/args\"\n\
    cat > \"$STUB_DIR/stdin\"\n\
    exit \"${STUB_STATUS:-0}\"\n";

const ARCHIVE: &[u8] = b"\x1f\x8b not really an archive";

const WITH_SETTINGS: &str = "#mtree\n\
    ./run uid=0 gid=0 time=0 type=file mode=0755 content=x/run\n\
    ./settings.toml uid=0 gid=0 time=0 type=file mode=0644 content=x/settings.toml\n";

const WITHOUT_SETTINGS: &str = "#mtree\n\
    ./run uid=0 gid=0 time=0 type=file mode=0755 content=x/run\n\
    ./settings.toml.example uid=0 gid=0 time=0 type=file mode=0644 content=x/s\n";

struct Push {
    stub: tempfile::TempDir,
    files: tempfile::TempDir,
}

impl Push {
    fn new() -> Push {
        let stub = tempfile::tempdir().expect("a directory for the stub");
        let ssh = stub.path().join("ssh");
        fs::write(&ssh, STUB).expect("write the stub");
        fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755)).expect("chmod the stub");
        let files = tempfile::tempdir().expect("a directory for the inputs");
        fs::write(files.path().join("reachy.tar.gz"), ARCHIVE).expect("write the archive");
        Push { stub, files }
    }

    fn archive(&self) -> PathBuf {
        self.files.path().join("reachy.tar.gz")
    }

    fn mtree(&self, text: &str) -> PathBuf {
        let path = self.files.path().join("reachy.mtree");
        fs::write(&path, text).expect("write the mtree");
        path
    }

    fn run(&self, args: &[&Path], stub_status: u8) -> Output {
        let push = std::env::var("REACHY_PUSH").expect("REACHY_PUSH");
        let path = std::env::var("PATH").unwrap_or_default();
        Command::new("/bin/bash")
            .arg(push)
            .args(args)
            .env("PATH", format!("{}:{path}", self.stub.path().display()))
            .env("STUB_DIR", self.stub.path())
            .env("STUB_STATUS", stub_status.to_string())
            .output()
            .expect("run bash")
    }

    fn ssh_args(&self) -> Option<Vec<String>> {
        let text = fs::read_to_string(self.stub.path().join("args")).ok()?;
        Some(text.lines().map(str::to_string).collect())
    }

    fn ssh_stdin(&self) -> Vec<u8> {
        fs::read(self.stub.path().join("stdin")).expect("the stub's input")
    }
}

/// Whether `name` is `dev-` and a UTC time as `%Y%m%dT%H%M%SZ`.
fn is_release_name(name: &str) -> bool {
    let Some(time) = name.strip_prefix("dev-") else {
        return false;
    };
    let bytes = time.as_bytes();
    bytes.len() == 16
        && bytes[..8].iter().all(u8::is_ascii_digit)
        && bytes[8] == b'T'
        && bytes[9..15].iter().all(u8::is_ascii_digit)
        && bytes[15] == b'Z'
}

#[test]
fn push_unpacks_under_the_store_lock_and_prints_both_ways_to_run() {
    let push = Push::new();
    let mtree = push.mtree(WITH_SETTINGS);
    let output = push.run(&[&push.archive(), &mtree, Path::new("unit")], 0);
    assert!(output.status.success(), "{output:?}");

    let args = push.ssh_args().expect("ssh was called");
    assert_eq!(args.len(), 2, "{args:?}");
    assert_eq!(args[0], "root@unit");
    let name = args[1]
        .strip_prefix(
            "flock /run/brenn-app/.lock sh -c 'umask 022 && mkdir /run/brenn-app/releases/",
        )
        .and_then(|rest| rest.split(' ').next())
        .expect("the remote command makes a release directory under the lock");
    assert!(is_release_name(name), "{name}");
    let release = format!("/run/brenn-app/releases/{name}");
    assert_eq!(
        args[1],
        format!(
            "flock /run/brenn-app/.lock sh -c 'umask 022 && mkdir {release} && \
             {{ tar -xzf - -C {release} --no-same-owner --no-same-permissions || \
             {{ rm -rf {release}; exit 1; }}; }}'"
        )
    );
    assert_eq!(push.ssh_stdin(), ARCHIVE);

    let stdout = String::from_utf8_lossy(&output.stdout);
    let foreground = format!(
        "ssh -t root@unit 'systemctl stop brenn-app.service && systemd-run --pty --wait \
         --collect --uid=app --gid=app --working-directory={release} \
         --setenv=TMPDIR=/run/brenn-app/scratch --setenv=BRENN_DATA_DIR=/data/app \
         --setenv=BRENN_CA_FILE=/run/brenn/provisioning/ca/brenn-ca.pem \
         --setenv=BRENN_APP_ROOT={release} --property=ProtectSystem=strict \
         --property=ProtectHome=yes \"--property=ReadWritePaths=/run/brenn-app/scratch \
         /persistent/app /persistent/models\" --property=NoNewPrivileges=yes \
         --property=ProtectKernelTunables=yes --property=ProtectKernelModules=yes \
         --property=ProtectControlGroups=yes --property=RestrictSUIDSGID=yes \
         --property=LockPersonality=yes {release}/run'"
    );
    for expected in [
        release.clone(),
        format!("ssh root@unit brenn-app-activate {release}"),
        "ssh root@unit journalctl -fu brenn-app.service".to_string(),
        "ssh root@unit systemctl stop brenn-app.service".to_string(),
        foreground,
        "Pushes\nrun only in the foreground pile up there; to remove the earlier ones,\n\
         activate this release before running it in the foreground."
            .to_string(),
    ] {
        assert!(stdout.contains(&expected), "{expected}\nnot in\n{stdout}");
    }
}

#[test]
fn push_refuses_an_archive_without_settings_before_anything_is_sent() {
    let push = Push::new();
    let mtree = push.mtree(WITHOUT_SETTINGS);
    let output = push.run(&[&push.archive(), &mtree, Path::new("unit")], 0);
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("settings.toml"), "{stderr}");
    assert_eq!(push.ssh_args(), None);
}

#[test]
fn push_refuses_a_wrong_argument_count_or_an_empty_host_before_anything_is_sent() {
    let push = Push::new();
    let mtree = push.mtree(WITH_SETTINGS);
    let archive = push.archive();
    for args in [
        vec![archive.as_path(), mtree.as_path()],
        vec![
            archive.as_path(),
            mtree.as_path(),
            Path::new("unit"),
            Path::new("more"),
        ],
        vec![archive.as_path(), mtree.as_path(), Path::new("")],
    ] {
        let output = push.run(&args, 0);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.starts_with("usage: push.sh"), "{args:?}: {stderr}");
        assert_eq!(push.ssh_args(), None, "{args:?}");
    }
}

#[test]
fn push_refuses_a_missing_archive_before_anything_is_sent() {
    let push = Push::new();
    let mtree = push.mtree(WITH_SETTINGS);
    let missing = push.files.path().join("absent.tar.gz");
    let output = push.run(&[&missing, &mtree, Path::new("unit")], 0);
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("absent.tar.gz"), "{stderr}");
    assert_eq!(push.ssh_args(), None);
}

#[test]
fn push_exits_with_ssh_s_status_and_prints_no_way_to_run_when_ssh_fails() {
    let push = Push::new();
    let mtree = push.mtree(WITH_SETTINGS);
    let output = push.run(&[&push.archive(), &mtree, Path::new("unit")], 255);
    assert_eq!(output.status.code(), Some(255), "{output:?}");
    assert!(push.ssh_args().is_some());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("brenn-app-activate"), "{stdout}");
    assert!(!stdout.contains("systemd-run"), "{stdout}");
}
