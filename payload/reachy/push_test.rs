//! The Reachy payload's push, `push.sh`, interpreted by bash.
//!
//! Each case copies `push.sh` (`REACHY_PUSH`) into a temporary tree at
//! `payload/reachy/push.sh`, beside a stand-in public archive at
//! `bazel-bin/payload/reachy/reachy.tar.gz` holding an executable `run` and
//! `models/a.onnx`, and runs it with `PATH` led by a directory holding stub
//! `ssh` and `bazel` and a `tar` that runs the pinned one (`REACHY_TAR`).
//! Each stub appends its name to `order`, writes its arguments one to a line
//! and its working directory to files of its own, copies its standard input,
//! and exits with `SSH_STATUS` or `BAZEL_STATUS`, 0 when unset. The `tar`,
//! with `TAR_PACK_FAILS` set, writes a few bytes to the archive a `-czf`
//! names and exits 1 in place of packing. The script's `TMPDIR` is a
//! directory of the case's own, which must be empty after every run.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const STUB: &str = "#!/bin/bash\n\
    name=$(basename \"$0\")\n\
    echo \"$name\" >> \"$STUB_DIR/order\"\n\
    printf '%s\\n' \"$@\" > \"$STUB_DIR/$name-args\"\n\
    pwd > \"$STUB_DIR/$name-cwd\"\n\
    if [ \"$name\" = ssh ]; then cat > \"$STUB_DIR/ssh-stdin\"; fi\n\
    if [ \"$name\" = ssh ]; then exit \"${SSH_STATUS:-0}\"; fi\n\
    exit \"${BAZEL_STATUS:-0}\"\n";

const PUBLIC: &str = "bazel-bin/payload/reachy/reachy.tar.gz";

/// A file's mode bits and bytes, or a directory's mode bits.
#[derive(Debug, PartialEq)]
enum Entry {
    File(u32, Vec<u8>),
    Dir(u32),
}

struct Push {
    stub: tempfile::TempDir,
    tree: tempfile::TempDir,
    inputs: tempfile::TempDir,
    tmpdir: tempfile::TempDir,
}

fn tar() -> PathBuf {
    fs::canonicalize(std::env::var("REACHY_TAR").expect("REACHY_TAR")).expect("the pinned tar")
}

fn write_mode(path: &Path, bytes: &[u8], mode: u32) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("make the parent");
    }
    fs::write(path, bytes).expect("write a file");
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod a file");
}

fn run_tar(args: &[&std::ffi::OsStr]) {
    let output = Command::new(tar()).args(args).output().expect("run tar");
    assert!(output.status.success(), "{output:?}");
}

/// Every entry an archive unpacks to, by path, the root excluded.
fn contents(archive: &Path) -> BTreeMap<String, Entry> {
    let dir = tempfile::tempdir().expect("a directory to unpack into");
    run_tar(&[
        "-xpzf".as_ref(),
        archive.as_os_str(),
        "-C".as_ref(),
        dir.path().as_os_str(),
    ]);
    let mut entries = BTreeMap::new();
    walk(dir.path(), dir.path(), &mut entries);
    entries
}

fn walk(root: &Path, dir: &Path, entries: &mut BTreeMap<String, Entry>) {
    for entry in fs::read_dir(dir).expect("read a directory") {
        let path = entry.expect("a directory entry").path();
        let meta = fs::symlink_metadata(&path).expect("stat an entry");
        let name = path
            .strip_prefix(root)
            .expect("under the root")
            .to_string_lossy()
            .into_owned();
        let mode = meta.permissions().mode() & 0o7777;
        if meta.is_dir() {
            entries.insert(name, Entry::Dir(mode));
            walk(root, &path, entries);
        } else {
            assert!(meta.is_file(), "{name} is neither file nor directory");
            entries.insert(name, Entry::File(mode, fs::read(&path).expect("read")));
        }
    }
}

/// The mode string `tar -tv` prints for the archive's root entry.
fn root_mode(archive: &Path) -> String {
    let output = Command::new(tar())
        .args(["-tvzf".as_ref(), archive.as_os_str()])
        .output()
        .expect("run tar");
    assert!(output.status.success(), "{output:?}");
    let listing = String::from_utf8_lossy(&output.stdout).into_owned();
    let line = listing
        .lines()
        .find(|line| line.ends_with(" ./"))
        .unwrap_or_else(|| panic!("no root entry in\n{listing}"));
    line.split(' ').next().expect("a mode").to_string()
}

impl Push {
    fn new() -> Push {
        let stub = tempfile::tempdir().expect("a directory for the stubs");
        for name in ["ssh", "bazel"] {
            write_mode(&stub.path().join(name), STUB.as_bytes(), 0o755);
        }
        let wrapper = format!(
            "#!/bin/bash\n\
             if [ -n \"${{TAR_PACK_FAILS:-}}\" ] && [ \"$1\" = -czf ]; then\n\
             \x20   echo partial > \"$2\"\n\
             \x20   exit 1\n\
             fi\n\
             exec '{}' \"$@\"\n",
            tar().display()
        );
        write_mode(&stub.path().join("tar"), wrapper.as_bytes(), 0o755);

        let tree = tempfile::tempdir().expect("a tree");
        let script = fs::read(std::env::var("REACHY_PUSH").expect("REACHY_PUSH")).expect("push.sh");
        write_mode(&tree.path().join("payload/reachy/push.sh"), &script, 0o755);

        let public = tempfile::tempdir().expect("the public payload's files");
        write_mode(&public.path().join("run"), b"#!/bin/sh\n", 0o755);
        write_mode(&public.path().join("models/a.onnx"), b"model", 0o644);
        let archive = tree.path().join(PUBLIC);
        fs::create_dir_all(archive.parent().expect("a parent")).expect("make bazel-bin");
        run_tar(&[
            "-czf".as_ref(),
            archive.as_os_str(),
            "-C".as_ref(),
            public.path().as_os_str(),
            ".".as_ref(),
        ]);

        let inputs = tempfile::tempdir().expect("a directory for the inputs");
        write_mode(&inputs.path().join("settings.in"), b"[settings]\n", 0o644);
        write_mode(&inputs.path().join("token.in"), b"secret\n", 0o600);
        write_mode(&inputs.path().join("extra.in"), b"extra\n", 0o640);
        let tmpdir = tempfile::tempdir().expect("a TMPDIR");
        Push {
            stub,
            tree,
            inputs,
            tmpdir,
        }
    }

    /// Runs the script from the inputs' directory.
    fn run(&self, args: &[&str]) -> Output {
        self.run_with(args, &[])
    }

    /// Runs the script from the inputs' directory with `env` added.
    fn run_with(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        let path = std::env::var("PATH").unwrap_or_default();
        let output = Command::new("/bin/bash")
            .arg(self.tree.path().join("payload/reachy/push.sh"))
            .args(args)
            .current_dir(self.inputs.path())
            .env("PATH", format!("{}:{path}", self.stub.path().display()))
            .env("STUB_DIR", self.stub.path())
            .env("TMPDIR", self.tmpdir.path())
            .envs(env.iter().copied())
            .output()
            .expect("run bash");
        let left: Vec<_> = fs::read_dir(self.tmpdir.path())
            .expect("read TMPDIR")
            .map(|entry| entry.expect("an entry").file_name())
            .collect();
        assert!(left.is_empty(), "{args:?} left {left:?} in TMPDIR");
        output
    }

    /// The stubs that ran, in order.
    fn order(&self) -> Vec<String> {
        fs::read_to_string(self.stub.path().join("order"))
            .map(|text| text.lines().map(str::to_string).collect())
            .unwrap_or_default()
    }

    fn stub_file(&self, name: &str) -> String {
        fs::read_to_string(self.stub.path().join(name)).expect("a stub's record")
    }

    fn input(&self, name: &str) -> PathBuf {
        self.inputs.path().join(name)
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

const DEVICE_FILES: [&str; 3] = [
    "settings.toml=settings.in",
    "bus-token=token.in",
    "extra/deep/x.txt=extra.in",
];

/// What the stand-in and `DEVICE_FILES` make, the root excluded.
fn complete_payload() -> BTreeMap<String, Entry> {
    BTreeMap::from([
        (
            "run".to_string(),
            Entry::File(0o755, b"#!/bin/sh\n".to_vec()),
        ),
        ("models".to_string(), Entry::Dir(0o755)),
        (
            "models/a.onnx".to_string(),
            Entry::File(0o644, b"model".to_vec()),
        ),
        (
            "settings.toml".to_string(),
            Entry::File(0o644, b"[settings]\n".to_vec()),
        ),
        (
            "bus-token".to_string(),
            Entry::File(0o644, b"secret\n".to_vec()),
        ),
        ("extra".to_string(), Entry::Dir(0o755)),
        ("extra/deep".to_string(), Entry::Dir(0o755)),
        (
            "extra/deep/x.txt".to_string(),
            Entry::File(0o644, b"extra\n".to_vec()),
        ),
    ])
}

#[test]
fn push_builds_adds_the_files_and_unpacks_under_the_store_lock() {
    let push = Push::new();
    let output = push.run(&[&["unit"], &DEVICE_FILES[..]].concat());
    assert!(output.status.success(), "{output:?}");

    assert_eq!(push.order(), ["bazel", "ssh"]);
    assert_eq!(push.stub_file("bazel-args"), "build\n//payload/reachy\n");
    assert_eq!(
        Path::new(push.stub_file("bazel-cwd").trim_end()),
        fs::canonicalize(push.tree.path()).expect("the tree's root")
    );

    let args: Vec<String> = push
        .stub_file("ssh-args")
        .lines()
        .map(str::to_string)
        .collect();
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
    let sent = push.stub.path().join("ssh-stdin");
    assert_eq!(contents(&sent), complete_payload());
    assert_eq!(root_mode(&sent), "drwxr-xr-x");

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
        format!("Pushed to unit: {release}"),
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
fn push_takes_absolute_file_arguments_too() {
    let push = Push::new();
    let settings = format!("settings.toml={}", push.input("settings.in").display());
    let output = push.run(&["unit", &settings]);
    assert!(output.status.success(), "{output:?}");
    let sent = contents(&push.stub.path().join("ssh-stdin"));
    assert_eq!(
        sent.get("settings.toml"),
        Some(&Entry::File(0o644, b"[settings]\n".to_vec()))
    );
}

#[test]
fn push_refuses_a_payload_without_settings_before_anything_runs() {
    let push = Push::new();
    for args in [
        vec!["unit", "settings.toml.example=settings.in"],
        vec!["unit"],
        vec!["-o", "out.tar.gz", "settings.toml.example=settings.in"],
    ] {
        let output = push.run(&args);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("settings.toml=<file>"),
            "{args:?}: {stderr}"
        );
        assert!(push.order().is_empty(), "{args:?}");
    }
    assert!(!push.input("out.tar.gz").exists());
}

#[test]
fn push_refuses_usage_errors_before_anything_runs() {
    let push = Push::new();
    for args in [
        vec![],
        vec![""],
        vec!["", "settings.toml=settings.in"],
        vec!["unit", "settings.toml"],
        vec!["unit", "=settings.in"],
        vec!["unit", "settings.toml="],
        vec!["-o"],
        vec!["-o", "", "settings.toml=settings.in"],
        vec!["-x", "settings.toml=settings.in"],
    ] {
        let output = push.run(&args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.starts_with("usage: push.sh"), "{args:?}: {stderr}");
        assert!(push.order().is_empty(), "{args:?}");
    }
}

#[test]
fn push_refuses_a_bad_payload_path_or_file_naming_it_before_anything_runs() {
    let push = Push::new();
    fs::create_dir(push.input("a-directory")).expect("make a directory");
    for (bad, message) in [
        ("/abs=extra.in", "is absolute"),
        ("a/../b=extra.in", "not a plain relative path"),
        ("./a=extra.in", "not a plain relative path"),
        ("a//b=extra.in", "not a plain relative path"),
        ("a/=extra.in", "not a plain relative path"),
        ("run=extra.in", "run is the payload's own"),
        ("a b=extra.in", "holds a character"),
        ("hé=extra.in", "holds a character"),
        ("ｓettings.toml=extra.in", "holds a character"),
        ("settings.toml=extra.in", "given twice"),
        ("x=absent.in", "is not a file"),
        ("x=a-directory", "is not a file"),
    ] {
        let args = ["unit", "settings.toml=settings.in", bad];
        // In en_US.UTF-8 a bracket range such as a-z takes in letters
        // outside ASCII. Where the machine has no such locale bash stays in
        // C, and the second run holds no more than the first.
        for env in [&[][..], &[("LC_ALL", "en_US.UTF-8")][..]] {
            let output = push.run_with(&args, env);
            assert_eq!(output.status.code(), Some(1), "{bad} {env:?}: {output:?}");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.contains(bad), "{bad} {env:?}: {stderr}");
            assert!(stderr.contains(message), "{bad} {env:?}: {stderr}");
            assert!(push.order().is_empty(), "{bad} {env:?}");
        }
    }
}

#[test]
fn push_o_refuses_a_directory_or_a_missing_parent_before_anything_runs() {
    let push = Push::new();
    fs::create_dir(push.input("out")).expect("make a directory");
    for (archive, message) in [
        ("out", "is a directory"),
        ("absent/out.tar.gz", "is not a directory"),
    ] {
        let output = push.run(&["-o", archive, "settings.toml=settings.in"]);
        assert_eq!(output.status.code(), Some(1), "{archive}: {output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(archive), "{archive}: {stderr}");
        assert!(stderr.contains(message), "{archive}: {stderr}");
        assert!(push.order().is_empty(), "{archive}");
    }
    assert_eq!(
        fs::read_dir(push.input("out")).expect("read out").count(),
        0
    );
    assert!(!push.input("absent").exists());
}

#[test]
fn push_refuses_a_path_the_payload_already_holds_before_ssh() {
    let push = Push::new();
    for (bad, message) in [
        ("models/a.onnx=extra.in", "already in the payload"),
        ("models=extra.in", "already in the payload"),
        ("run/x=extra.in", "run is a file in the payload"),
    ] {
        fs::remove_file(push.stub.path().join("order")).ok();
        let output = push.run(&["unit", "settings.toml=settings.in", bad]);
        assert_eq!(output.status.code(), Some(1), "{bad}: {output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(bad), "{bad}: {stderr}");
        assert!(stderr.contains(message), "{bad}: {stderr}");
        assert_eq!(push.order(), ["bazel"], "{bad}");
    }
}

#[test]
fn push_exits_with_bazel_s_status_and_sends_nothing_when_the_build_fails() {
    let push = Push::new();
    let output = push.run_with(
        &["unit", "settings.toml=settings.in"],
        &[("BAZEL_STATUS", "3")],
    );
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert_eq!(push.order(), ["bazel"]);
}

#[test]
fn push_refuses_a_missing_archive_after_the_build_before_ssh() {
    let push = Push::new();
    fs::remove_file(push.tree.path().join(PUBLIC)).expect("remove the stand-in");
    let output = push.run(&["unit", "settings.toml=settings.in"]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(PUBLIC), "{stderr}");
    assert_eq!(push.order(), ["bazel"]);
}

#[test]
fn push_exits_with_ssh_s_status_and_prints_no_way_to_run_when_ssh_fails() {
    let push = Push::new();
    let output = push.run_with(
        &["unit", "settings.toml=settings.in"],
        &[("SSH_STATUS", "255")],
    );
    assert_eq!(output.status.code(), Some(255), "{output:?}");
    assert_eq!(push.order(), ["bazel", "ssh"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("brenn-app-activate"), "{stdout}");
    assert!(!stdout.contains("systemd-run"), "{stdout}");
}

#[test]
fn push_o_writes_the_complete_archive_at_0600_and_contacts_no_unit() {
    let push = Push::new();
    let out = push.input("out.tar.gz");
    fs::write(&out, b"an older archive").expect("write an older archive");
    let output = push.run(&[&["-o", "out.tar.gz"], &DEVICE_FILES[..]].concat());
    assert!(output.status.success(), "{output:?}");
    assert_eq!(push.order(), ["bazel"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains(&out.display().to_string()), "{stdout}");

    let mode = fs::metadata(&out)
        .expect("the archive")
        .permissions()
        .mode()
        & 0o7777;
    assert_eq!(mode, 0o600);
    assert_eq!(contents(&out), complete_payload());
    assert_eq!(root_mode(&out), "drwxr-xr-x");

    // The same arguments sent to a unit carry the same files.
    let sent = push.run(&[&["unit"], &DEVICE_FILES[..]].concat());
    assert!(sent.status.success(), "{sent:?}");
    assert_eq!(
        contents(&push.stub.path().join("ssh-stdin")),
        contents(&out)
    );
}

#[test]
fn push_o_leaves_an_existing_archive_alone_when_a_path_is_refused_before_packing() {
    let push = Push::new();
    let out = push.input("out.tar.gz");
    fs::write(&out, b"an older archive").expect("write an older archive");
    let output = push.run(&[
        "-o",
        "out.tar.gz",
        "settings.toml=settings.in",
        "models/a.onnx=extra.in",
    ]);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(fs::read(&out).expect("the archive"), b"an older archive");
}

#[test]
fn push_o_removes_its_partial_archive_and_leaves_the_existing_one_when_the_pack_fails() {
    let push = Push::new();
    let out = push.input("out.tar.gz");
    fs::write(&out, b"an older archive").expect("write an older archive");
    let output = push.run_with(
        &["-o", "out.tar.gz", "settings.toml=settings.in"],
        &[("TAR_PACK_FAILS", "1")],
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(fs::read(&out).expect("the archive"), b"an older archive");
    let mut names: Vec<_> = fs::read_dir(push.inputs.path())
        .expect("read the inputs")
        .map(|entry| entry.expect("an entry").file_name())
        .collect();
    names.sort();
    assert_eq!(names, ["extra.in", "out.tar.gz", "settings.in", "token.in"]);
}
