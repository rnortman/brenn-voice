- The assistant now builds for the Reachy Mini.
  `bazel build //payload/reachy` writes `reachy.tar.gz`, a payload in the
  form brenn-os's app slot takes: a `run` script at its root, the assistant built for the
  Reachy's computer (a Raspberry Pi CM4, linux on aarch64), ONNX Runtime
  beside it, the three wake heads under `models/` and the licences under
  `licences/`. `run` makes `$TMPDIR/recordings` as the recording directory
  in RAM, where `TMPDIR` names a directory, and starts the assistant on
  `settings.toml` at the payload's root; it refuses nothing of its own.
  - The archive the public tree builds carries no settings. Its `run`
    starts the assistant all the same, and the assistant refuses on stdout
    as `assistant_not_started`, reason `usage`, naming `settings.toml`.
    `payload/reachy/push.sh` adds the device's settings,
    and any other file that must not be public, from files named as its
    arguments; the README's "The Reachy payload" shows how.
  - The aarch64 build is hermetic, like the x86_64 one: its compilers,
    sysroot and ONNX Runtime library are pinned and fetched by Bazel. It is
    optimised and tuned for the CM4's Cortex-A72, leaving out the
    Cryptography Extension that chip lacks, and the payload fails to build
    if anything the assistant links was compiled otherwise. Any other target
    is built for the Reachy with `--platforms=//payload/reachy:cm4`.
  - `make check` now builds the payload too, so the whole assistant is
    compiled a second time, for aarch64.
