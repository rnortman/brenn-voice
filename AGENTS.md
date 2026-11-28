# brenn-voice — agent instructions

## What this is

brenn-voice is brenn's voice pipeline, built as libraries others can use:
capture, the audio front end, voice activity and wake-word detection, and the
thin processes that put them together on a particular platform. Charter and
status: `README.md`. Read it first.

## Architecture

These are standing rules. A change that breaks one is not accepted, whatever
it is a step towards.

- **Three layers.** Sans-I/O libraries, platform-independent, live under
  `sansio/`; I/O libraries live under `io/`; thin processes for specific
  platforms sit on top, under `process/`. Code is sans-I/O until it has to do
  I/O. A sans-I/O library depends on no I/O library: nothing under `sansio/`
  names anything under `io/` in its `deps`.
  - Platform-independent is said of a library's source: no `cfg` on an
    operating system or CPU, no operating-system interface, no crate specific
    to a platform. A sans-I/O library may link a native runtime pinned under
    `third_party/`; supporting another platform then means adding that
    platform's archive there and changing no library source.
  - A process is thin: it wires libraries together and owns configuration.
    Logic that could be a library is one.
- **Everything is a library.** Every capability is usable by code outside this
  repository through a public Bazel target. A process contains nothing another
  process would have to copy.
- **No forced transport.** No library makes its caller use a particular
  transport. A library that needs bytes moved takes or returns them and leaves
  the moving to its caller.
- **No copy through a pipe.** This is a rule of its own, not a case of the one
  above. Where an I/O library hands samples to a sans-I/O library, the samples
  are not copied into and out of a pipe, a socket or a byte stream of any
  kind. Code built on a byte-stream seam between the two is not accepted,
  including as a first step to be refactored later.
- **The audio front end must be able to run on a microcontroller.** `std` is
  available there; this is not a `no_std` rule. The working test for
  front-end code: buffers are supplied by the caller, no threads, no async
  runtime, no allocation per block. Code that needs a model runtime does not
  meet the test; it lives in its own library behind a seam and is never a
  dependency of a front-end library. `//sansio/silero_vad` is such a library.
- **The cut between device and host is not fixed.** Where capture runs and
  where processing runs is undecided, and the split into sans-I/O and I/O
  libraries exists to keep it open. Each stage is usable on its own. A stage
  may exist in a lighter and a better version that run in different places.
  Nothing may rule out sending unprocessed microphone channels to a host.
- **Built to integrate.** The algorithms accept priors from elsewhere and emit
  observations for consumers outside this repository. A type that can take no
  prior and report no observation, in a place where one applies, is a defect.
  The repository stays focused on voice.
- **Libraries, not production firmware.** Firmware for production devices is
  built in another repository, with this one as a source of libraries.
- **No Clockwork.** Nothing in this repository depends on Clockwork.
- **Bazel only, no Cargo manifests.** Third-party crates are declared to Bazel
  directly.

## Boundaries

- Depends on: brenn-acoustics, for algorithms, pinned by commit on its public
  remote; third-party crates through the one crate hub; ONNX Runtime as a
  pinned release archive.
- Must not depend on: Clockwork; brenn-pod, which is legacy, read to port from
  and never a dependency; brenn-lab, brenn-pod-experiments, brenn-reachy; any
  private remote. No manifest or lock file names a remote a public reader
  cannot fetch.
- Algorithms that are not specific to voice belong in brenn-acoustics.
- The `alsa` crate's types are part of `//io/alsa_pcm`'s interface, as
  ported, in `enumerate_cards`, `open_pcm`, `PcmParams`, `Granted`, `granted`,
  `describe_supported`, `RecoveryBudget` and `PcmError`. Its capture path,
  `Capture` and what it returns, names none. No other library exposes them.

## What is here

- `//sansio/audio_input`: the input block, `InputBlock`, which is what an I/O
  library hands a sans-I/O one. A block borrows a source's own interleaved
  samples from the buffer they were captured into, with the stream's rate,
  format and channel roles and where in the stream it starts; lost samples are
  a `Gap` beside the blocks, and `ClockPair` dates both. Also the capture
  accounting (position, gaps, late runs, stalls), the conversion to planar
  `f32` and each channel's level.
- `//sansio/silero_vad`: the Silero voice activity detector on ONNX Runtime.
- `//sansio/xvf3800_ctrl`: the XVF3800's control protocol, the same over USB
  and I2C: the register table, the request framing, the retry loop, the
  payload decoders, and the transport seams `ControlRead` and
  `ControlTransport`.
- `//sansio/xvf_routing`: the chip's routing register, `AUDIO_MGR_OP_ALL`,
  over any transport: read, written and read back, and put back by `Routed`;
  the packing register; and the channel map, which capture channels of the
  Flex's six-channel image a routing decides and the role it gives them.
- `//sansio/wire_frames`: the frames a recording holds and their encoding:
  the device–host connection frames (`wire`, with `encode_frame` and
  `decode_frame`) and the wide frame with the capture extension (`wide`).
- `//sansio/frame_log`: the frame log's format over any `Read` and `Write`:
  the container of stamped records, the stamp `HostMicros`, the header
  metadata `LogMeta` and `CaptureMeta`, the encoders `write_header` and
  `write_record`, the reader `FrameLogReader`, the walker `walk`, which checks
  a log's frames against the stream's rules and ends in a tail verdict, and
  `summarize`, what a log holds; and `capture_stream`: `Recording`, what a
  capture's header, hello and description state, which opens its log; and a
  capture's grant, blocks, losses and end framed and written by `FrameWriter`,
  which refuses a grant a hello cannot state, a block of part of a frame, a
  loss or end away from the stream's position and anything after the end, and
  cuts a torn item back through the `Truncate` seam. It opens no file and
  reads no clock.
- `//io/alsa_pcm`: ALSA cards, PCMs and clocks, and `Capture`, which turns a
  capture stream into input blocks and gaps.
- `//io/xvf3800_usb`: the XVF3800 over USB vendor control transfers on a
  usbfs node, with no USB library: the device behind a sysfs directory, and
  `ChipReader`, a transport that can only read.
- `//io/xvf_route`: the Flex's USB device behind a sound card, and
  `ChipWriter`, a transport that refuses every write but twelve bytes to
  `AUDIO_MGR_OP_ALL`.
- `//io/event_lines`: the JSON event-line envelope and its writer.
- `//io/capture_lines`: a capture's events as event lines, and why a capture
  failed. A recorded capture's lines carry its log's `record_id`; a block the
  recorder dropped is shown to `dropped`, not `captured`, and ends a late run,
  so a `capture_late` before the log's end names a late run the log holds;
  `backlog_gap` is a `writer_backlog` gap.
- `//io/route_lines`: the chip's routing around one capture, as event lines:
  read and checked against the capture's roles, written, refused, put back.
- `//io/stop_signal`: SIGINT, SIGTERM and SIGHUP set a flag; a SIGHUP
  ignored at start, as under `nohup`, stays ignored.
- `//io/frame_log_file`: frame logs as files: `FrameLogWriter`, which writes,
  renames and rolls a log; `open`, a log read by path; `summarize`, a log's
  summary by path; `LogFile`, a file a capture's `FrameWriter` can cut back;
  and `host_micros_now`, the wall clock as a stamp.
- `//io/capture_recorder`: a capture recorded as a frame log: `Recorder`
  takes a capture's input blocks, gaps and end, copies each block it can
  queue and drops one it cannot into a measured `writer_backlog` gap, and a
  writer thread writes the log, ends it itself when the destination falls
  under the free-space floor or a write fails, and reports how it ended
  (`RecordEnd`) within a bound; the `Destination` and `Clock` seams, a
  `LogFile` as a destination, the destination's checks before a capture
  (`check_absent`, `create`) and the record id. It names no ALSA type.
- `//process/flex_capture`: captures every channel of a reSpeaker Flex on its
  six-channel USB image and reports its gaps, late runs and levels. It reads
  the chip's routing, checks the roles it was given against it, writes a
  routing when given one (`--op-all`) and puts the earlier one back. Given
  `--out`, `--pod-id` and `--build-commit`, together, it records the capture
  through `//io/capture_recorder` into a new file, refusing a path anything is
  at, or in a directory it cannot write, before the card is opened. This
  process writes to the chip: one register, volatile, read back and put back.
  It needs the device's usbfs node, `/dev/bus/usb/<bus>/<address>`, openable
  read-write by its account; a read needs that too.
- `//process/frame_log_summary`: prints one frame log's summary as one JSON
  line.

## Porting

Code arrives with its tests and conforms to a layer before its stage is called
done. It is refactored, not re-authored from a description. A test that drove
the old transport is re-pointed at the new seam with its assertions kept; a
test that cannot be kept is listed with what it used to hold.

## Build: Bazel, and only Bazel

Bazel is the build. The Makefile is a frontend whose every target is a
spelled-out `bazel` invocation. There is no Cargo manifest and no target that
runs `cargo`.

- Host prerequisites on linux x86_64: bazelisk (as `bazel`), git and make, on a
  base system that has `bash`, `grep`, `sed`, the coreutils, glibc 2.31 or
  newer and `libgcc_s`. linux x86_64 is the only platform the gate is pinned
  for.
- What the gate pins and what it takes from the machine. Pinned in
  `MODULE.bazel` and fetched by checksum: every toolchain, every tool the gate
  runs, every crate, and every native library a build or a test links or
  loads — the sysroot the links resolve against, ONNX Runtime, and for tests
  the ALSA library and the C++ runtime. Taken from the machine: the base
  system above, and nothing else; no sound card, no ALSA installation or
  configuration, no C++ runtime. The pins are for linux x86_64, and that is a
  property of the pins and not of any library's source. A library target
  carries no run-time library of its own beyond what it pins for every
  consumer (ONNX Runtime): a process built on these libraries loads its
  machine's libasound and C++ runtime.
- Nothing in a build or test action may reach for a host-installed program,
  and a test's native libraries come through Bazel too. If a tool or library
  is genuinely impractical to bring in through Bazel, pick a different one,
  and if that is not possible either, surface it as a decision rather than
  adding a host dependency.
- ALSA: libraries link libasound from the pinned sysroot and carry no run-time
  library, so a process loads the libasound of the machine it runs on. Tests
  that open a PCM are declared with `alsa_rust_test`
  (`//third_party/alsa:defs.bzl`), which supplies a pinned library and a
  configuration defining only `null`. A test that needs a real device is not a
  test this gate runs.
- ONNX Runtime: the pinned release archive. Every library that depends on
  `ort` lists `//third_party/onnxruntime` in its `link_deps`. Every test that
  links it is declared with `onnxruntime_rust_test`
  (`//third_party/onnxruntime:defs.bzl`), which supplies a pinned C++ runtime.
  `ort`'s API feature, the archive's version and the C++ runtime package move
  together.
- Crates: one hub, `brenn_voice_crates`, pinned by
  `third_party/crates/Cargo.lock` and `third_party/crates/cargo-bazel-lock.json`.
  Every `crate.spec` and `crate.annotation` carries `repositories`: without it
  a spec joins every hub in the module. Run `make repin` after any change to a
  spec or annotation, and commit every lock file that changed.
- Layout: a library's sources are listed by name in its `BUILD.bazel`; the
  gate's targets live under `tools/`; pinned native dependencies under
  `third_party/`. A package that holds a library names nothing that is a dev
  dependency, so a dependant can load it.
- A process lives at `process/<name>/` and is one public `rust_binary` named
  for its directory, with its sources listed by name; it carries no run-time
  library. Its unit tests are a test target with `crate = ":<name>"`, declared
  with `alsa_rust_test` when they open a PCM, and they open only `null`. A
  process is started with `bazel run //process/<name> -- <args>` or from
  `bazel-bin`.
- A check that needs a real device is run by hand from the built binary and
  recorded outside the tree. No target in the tree needs a device, and none is
  tagged to be skipped.
- For a dependant: rules_rust, the Rust toolchain, rules_cc, platforms, the
  crate hub, ONNX Runtime, the tests' ALSA and C++ runtimes and brenn-acoustics
  are ordinary dependencies and everything else is a dev dependency. A
  dependant brings its own C toolchain, whose sysroot holds libasound if it
  links `//io/alsa_pcm`, and states its own override for brenn-acoustics,
  since a `git_override` takes effect only in the root module.
- The repository's Rust is held to rustfmt by a test in the default check and
  to clippy, every warning an error, under `make check`'s lint config.
- The two gate tools, `//tools/scrub` (the secret scanner) and
  `//tools/allthechanges` (the changelog and TODO fragment tool), are built
  from their crates, each hub pinned by its own `Cargo.lock` and
  `cargo-bazel-lock.json` and declared as a dev dependency. `make repin`
  regenerates them with the repository's own hub.

## Commands

| Command | What it does |
|---|---|
| `make check` | The gate: scrub kit check, fragment lint, build, every test, rustfmt, clippy, buildifier, tree scan |
| `make build` | Build every target |
| `make test` | Every test, without the lint aspect (the inner loop) |
| `make fix` | rustfmt and buildifier the tree in place |
| `make repin` | Regenerate the three crate hubs' locks: `third_party/crates`, `tools/scrub`, `tools/allthechanges` |
| `make todo-gather` | Fold `todo.d/` fragments into `TODO.md` |
| `make changes ARGS=...` | Run allthechanges: `ARGS="query"`, `ARGS="todo query"`, `ARGS="gather --version X.Y.Z --dry-run"` |
| `make setup` | Lay the scrub kit and wire git at `.githooks` (once per clone; `make check` fails until it has run) |
| `make scrub-tree` | Whole-tree secret sweep |
| `make clean` | Drop Bazel's outputs for this workspace |

## Gates

- A commit scans the staged change for secrets and then runs `make check`,
  which also lints every `changelog.d/` and `todo.d/` fragment. `make check`
  reads the working tree, not the staged change: an unstaged edit or an
  untracked file the check relied on passes the hook and is missing from the
  commit. Stage every file the change needs, regenerated lock files included.
- A push scans the range being pushed.
- CI runs `make check` on every push to `main` and every pull request, with
  the module lockfile in error mode, so a resolution nobody committed is a red
  build.
- The Claude Code write hook scrubs every write before it lands and blocks on
  any failure, including a scanner that fails to start.

Every scan runs `bazel run //tools/scrub:brenn-scrub`. Treat the local hooks
as the gate and CI as a backstop, not the other way round: a CI run says
nothing about the commit sitting in your working tree.

If a gate blocks a write or a commit, **surface it**. Never route around it.
The gate being wrong is a thing that happens and is worth reporting; a
bypassed gate is not recoverable once it has been pushed.

One case is not a route-around. The write hook builds the scanner from the
working tree, so an edit that breaks a file the scanner's build reads makes
the hook fail on every later write, the repair included. Those files are
everything Bazel reads before it can build any target, and everything under
`tools/scrub/`. Today that is `.bazelversion`, `.bazelrc`, `MODULE.bazel`,
every `.bzl` file `MODULE.bazel` loads (today `third_party/debian/deb.bzl`),
the `BUILD.bazel` of every package `MODULE.bazel` loads from or names a label
in (today `third_party/alsa/`, `third_party/crates/`, `third_party/debian/`,
`third_party/onnxruntime/` and `tools/allthechanges/`, besides `tools/scrub/`), `MODULE.bazel.lock`, the lock files of every crate hub (under
`third_party/crates/` as well as `tools/`: the hubs are generated together,
and a spec or annotation changed without `make repin` fails them all), and
`tools/scrub/`. When the hook's output shows that the scanner could not be
built, and not that it ran and reported a finding, and the failure follows an
edit you made, read `git diff HEAD -- <path>`, restore the file you broke to
its last committed content with `git restore --source=HEAD -- <path>`, then
make every change that diff showed again with the editing tool, not only the
one that broke it. Restore nothing else, write nothing by any other route, and
say what happened in your report of the work, quoting the hook's output. If no
edit of yours is behind the failure, or the hook still fails after the
restore, stop and report. To stay out of the lockout, make every edit to such
a file leave the build loadable: add a `load` before the rule that uses it,
and run `make repin` straight after an edit to a crate spec or annotation.

Text an agent writes by hand into a file in this repository goes through its
file-editing tools, so the write hook scans it. What the repository's own
commands generate or rewrite (lock files, the files `make setup` lays,
formatter and fixer output) is not written by hand.

## Principles

- Fail fast. Invalid input is rejected, not coerced. No fallbacks that hide a
  missing authority.
- No over-engineering, no premature abstraction, no hypothetical features.
  Scope discipline: do what was asked.

## Code standards

- Rust, edition 2024, the pinned toolchain.
- `make check` must pass: rustfmt, clippy with every warning an error,
  buildifier, every test.
- No unused code. No backwards-compatibility shims.
- Default branch: `main`.

## Changelog

Every user-visible change adds a fragment, `changelog.d/<slug>.<section>.md`,
where `<section>` is one of `added`, `changed`, `deprecated`, `removed`,
`fixed`, `security`. A fragment is a Markdown list: its first line starts with
`- `, continuation lines are indented two spaces. Never edit `CHANGELOG.md`;
`make changes ARGS="gather --version X.Y.Z"` gathers the fragments into it at a
release. `make changes ARGS="query"` lints and lists what is pending.

## TODO system

Two pieces that stay in sync:

- The master list: `TODO.md` at the repo root plus the fragments under
  `todo.d/` not yet gathered into it. Each entry has a slug, a description,
  and the deferral context.
- `TODO(slug)` comments in code, marking the spot where the work happens.

A new entry is a fragment, `todo.d/<slug>.md`: its first line is text, it has
no ATX heading outside a code fence, and every fence is closed. Never add an
entry by editing `TODO.md`. `make todo-gather` folds the fragments into
`TODO.md`; between gathers `make changes ARGS="todo query"` lists them.
Removing a done TODO deletes its fragment if it still is one, else its
`` ## `<slug>` `` entry in `TODO.md`, and its comment.

Slugs are the join key; adding a TODO requires both halves. Don't use TODOs for
vague aspirations. Every TODO describes a concrete thing, in a place where
"done" is obvious.

## Public tree

Everything tracked here is published. `TODO.md`, `CHANGELOG.md`, their
fragments under `todo.d/` and `changelog.d/`, commit messages and every code
comment are public writing: no internal host names, no absolute paths into
other trees, no references to documents a public reader cannot follow. Design
documents live outside this repository and are never cited from code.
