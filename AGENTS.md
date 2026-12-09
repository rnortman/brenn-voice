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
  runtime, no allocation per block. The scorers on ONNX Runtime do not meet
  the test; each lives in its own library behind a seam and is never a
  dependency of a front-end library. `//sansio/silero_vad` and
  `//sansio/openwakeword` are such libraries. A model runtime as such is not
  excluded: one that meets the test's rules qualifies.
  - The constrained tier is the libraries that meet the working test, listed
    as the `members` of `//tools/tier:constrained`; today
    `//sansio/audio_input`, `//sansio/audio_output`,
    `//sansio/frame_retention`, `//sansio/own_playback`,
    `//sansio/room_level`, `//sansio/speech_probability`, `//sansio/utterance_capture`, `//sansio/wake_arbiter`,
    `//sansio/wake_claim`, `//sansio/wake_policy` and
    `//sansio/xvf3800_ctrl`. A member reaches, through `deps`,
    `proc_macro_deps` and `link_deps`, nothing but members and the stage
    protocol crate, `@brenn_acoustics//brenn_stage`, and the gate fails at
    analysis otherwise. The check does not follow `data` or `compile_data`,
    and does not see allocation inside a member.
  - A library joins by meeting the test, holding it with a no-allocation test
    in a binary of its own or by being `no_std` without `alloc`, and being
    added to `members`. Constrained is a property of a library and says
    nothing of where it runs, nor of whether it is front-end code.
- **Stages and glue.** A stage follows the conventions of brenn-acoustics'
  `brenn_stage` crate, stated in its documentation. A pipeline is glue under
  `process/`: it owns the frames it retains, holds the stages' states, calls
  stages in a fixed order and holds no decision.
- **Clocks.** A frame index counts a clock in one epoch, and a frame's full
  address is stream, epoch and index, in the terms of `brenn_stage`'s
  documentation. Every public type and function through which audio frames or
  time pass states its assumptions about clocks and how it handles them: which
  clock its indices and readings are on, what it assumes of the things handed
  to it together, and what it does where frames are missing. That is frames
  with an index or without one, a frame index, a span, a stream key, a clock
  reading, a gap, a length or delay in frames, a rate; one that takes frames
  and no index states what it assumes of the frames of one call after
  another. An item through which none of these passes has no assumption to
  state. Glue is written for several clocks: it holds each stream's clock in a
  table, asks it before handing streams to one call, and holds each clock's
  epoch beside it. An algorithm states its clock assumptions and assumes no
  more than it needs. An epoch's identity is minted where counting starts; a
  record states the stream, its clock, the epoch and the host's boot. The
  operating system's boot identity, like every clock, is read under `io/`.
- **The cut between device and host is not fixed.** Where capture runs and
  where processing runs is undecided, and the split into sans-I/O and I/O
  libraries exists to keep it open. Each stage is usable on its own. A stage
  may exist in a lighter and a better version that run in different places.
  Nothing may rule out sending unprocessed microphone channels to a host.
- **Built to integrate.** The algorithms accept priors from elsewhere and emit
  observations for consumers outside this repository. A type that can take no
  prior and report no observation, in a place where one applies, is a defect.
  The repository stays focused on voice.
- **Reporting errors.** A process that runs unattended reports every error it
  meets in one way, and its README lists them. An error is the process failing
  at what it was set to do: it ends on a failure, it loses audio, something it
  calls fails, something it keeps is not written.
  - On stdout, always: an event line that carries the error whole. Where stdout
    goes is the supervisor's. This is the one local path, and it is what is
    left when the bus is not attached.
  - Over the bus, when it is attached: an operator alert, limited so that an
    error that stands does not page without end. An occurrence that is not
    alerted is still a line on stdout, which says so.
  - No error is reported only on stderr, only in a record file, or only over
    the bus.
  - A process that cannot be started reports nothing of itself: a binary that
    cannot be loaded, a launcher that cannot reach its binary or `exec` it.
    That is the supervisor's to record.
  - A process run by a person at a terminal is not bound by this.
- **Libraries, not production firmware.** Firmware for production devices is
  built in another repository, with this one as a source of libraries.
- **No Clockwork.** Nothing in this repository depends on Clockwork.
- **Bazel only, no Cargo manifests.** Third-party crates are declared to Bazel
  directly.

## Boundaries

- Depends on: brenn-acoustics, for algorithms and the stage protocol crate;
  brenn, for the bus attach crates; third-party crates through the one crate
  hub; ONNX Runtime's shared library.
- Must not depend on: Clockwork; brenn-pod, which is legacy, read to port from
  and never a dependency; brenn-lab, brenn-pod-experiments, brenn-reachy; any
  private remote. No manifest or lock file names a remote a public reader
  cannot fetch.
- Algorithms that are not specific to voice belong in brenn-acoustics.
- The `alsa` crate's types are part of `//io/alsa_pcm`'s interface, as
  ported, in `enumerate_cards`, `open_pcm`, `PcmParams`, `Granted`, `granted`,
  `describe_supported`, `RecoveryBudget` and `PcmError`. Its capture path,
  `Capture` and what it returns, and its playback path, `Playback` and what it
  returns, name none. No other library exposes them: `//io/alsa_mixer`
  names the `alsa` crate and exposes none of its types.
- brenn's types are part of no library's interface. `//io/bus_attachment`
  and `//tools/loopback_bus` are the only packages that name a `@brenn//`
  label.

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
  newer and `libgcc_s`. The gate runs on linux x86_64, the one platform it is
  pinned to run on; it also builds the Reachy payload for linux aarch64,
  whose sysroot and ONNX Runtime library are pinned too.
- What the gate pins and what it takes from the machine. Pinned in
  `MODULE.bazel` and fetched by checksum: every toolchain, every tool the gate
  runs, every crate, and every native library a build or a test links or
  loads — the sysroot the links resolve against, ONNX Runtime, and for tests
  the ALSA library and the C++ runtime. Taken from the machine: the base system
  above, and nothing else; no sound card, no ALSA installation or
  configuration, no C++ runtime. The pins are for a linux x86_64 host,
  building for linux x86_64 and linux aarch64, and that is a property of the
  pins and not of any library's source.
  A library target carries no run-time library of its own beyond what it pins
  for every consumer (ONNX Runtime): a process built on these libraries loads
  its machine's libasound and C++ runtime, and a process built on
  `//io/bus_attachment` reads its machine's trust store unless it is handed
  certificates.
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
  test this gate runs. A test that opens a PCM and links ONNX Runtime is
  declared `alsa_rust_test(..., rule = onnxruntime_rust_test)`: the ALSA macro
  adds its library and configuration and hands the call to the ONNX Runtime
  macro, which adds the C++ runtime. A test of a library that links
  libasound is declared with `alsa_rust_test` whether or not it opens a PCM;
  `//io/alsa_mixer`' tests open no mixer.
- Services: a test that needs a service is not a test this gate runs. A test
  of a client speaks to a server the test binds on the loopback address, and
  names no other host.
- ONNX Runtime: the shared library of the pinned Maven Central jar,
  `com.microsoft.onnxruntime:onnxruntime`, fetched by checksum by
  `//third_party/onnxruntime:jar.bzl`. Every library that depends on
  `ort` lists `//third_party/onnxruntime` in its `link_deps`. Every test that
  links it is declared with `onnxruntime_rust_test`
  (`//third_party/onnxruntime:defs.bzl`), which supplies a pinned C++ runtime;
  one that also opens a PCM, through `alsa_rust_test` with
  `rule = onnxruntime_rust_test`. `ort`'s API feature, the jar's version and the C++ runtime package move
  together. openWakeWord's five graphs are fetched by checksum as
  repositories declared in `MODULE.bazel` and are never committed; their
  licence is stated in `sansio/openwakeword/README.md`. A target takes them
  from `//sansio/openwakeword`'s filegroups; a binary embeds the front's two
  through `//sansio/openwakeword_graphs` and reads a head from the path a
  setting names.
- Crates: one hub, `brenn_voice_crates`, pinned by
  `third_party/crates/Cargo.lock` and `third_party/crates/cargo-bazel-lock.json`.
  Every `crate.spec` and `crate.annotation` carries `repositories`: without it
  a spec joins every hub in the module. Run `make repin` after any change to a
  spec or annotation, and commit every lock file that changed.
- Layout: a library's sources are listed by name in its `BUILD.bazel`; the
  gate's targets live under `tools/`; pinned native dependencies under
  `third_party/`. A package that holds a library names nothing that is a dev
  dependency, so a dependant can load it. Every no-allocation test counts
  with `//tools/counting_alloc`, a test-only library its binary declares its
  global allocator.
- A process lives at `process/<name>/` and is one public `rust_binary` named
  for its directory, with its sources listed by name; it carries no run-time
  library. Its unit tests are a test target with `crate = ":<name>"`, declared
  with `alsa_rust_test` when they open a PCM, and they open only `null`. A
  process is started with `bazel run //process/<name> -- <args>` or from
  `bazel-bin`.
- A pipeline that more than one process runs is a package of its own,
  `process/<name>_pipeline/`: one public `rust_library` named for its
  directory, with its sources listed by name, that names nothing under `io/`;
  its tests are test targets of that package. A pipeline every stage of which
  is in the constrained tier or in brenn-acoustics has a no-allocation test in
  a binary of its own among them; a pipeline that calls a stage outside the
  tier, such as a scorer on ONNX Runtime, states in its crate documentation
  that it allocates, and has none.
- Glue that more than one process runs around such a pipeline (the
  reader of its settings' sections, the consumer that turns what it says into lines and
  figures, a recording read back into it) is a package beside it,
  `process/<name>_front_end/`: one public `rust_library` named for its
  directory, with its sources listed by name. It may name libraries under
  `io/`, and names none that opens a device.
- Glue that more than one process runs around a device it owns (the
  reader of the device's settings' sections, the order of opening it, its record's header, the loop
  that turns it) is a package `process/<device>_card/`: one public
  `rust_library` named for its directory, with its sources listed by name.
  It may name any library under `io/`. It carries no run-time library; a
  process built on it loads its machine's, as one built on `//io/alsa_pcm`
  does. Its tests that open a PCM are declared with `alsa_rust_test` and
  open only `null`.
- A payload for brenn-os's app slot lives at `payload/<device>/`: one
  `brenn_app_payload` named for its directory, a `run` script, the device's
  `platform` and the payload's tests. Its archive's root holds `run`, which
  brenn-os executes. The rule lives in `//tools/brenn_app`. A payload
  package may also hold `push.sh`, a plain script run by hand and not a
  Bazel target, that builds the payload, adds the device's files named as
  arguments, and sends the result to a unit's release store with the
  workstation's `ssh` or writes it as an archive.
- A check that needs a real device is run by hand from the built binary and
  recorded outside the tree. No target in the tree needs a device, and none is
  tagged to be skipped.
- For a dependant: rules_rust, the Rust toolchain, rules_cc, platforms, the
  crate hub, ONNX Runtime, the tests' ALSA and C++ runtimes, brenn-acoustics
  and brenn are ordinary dependencies and everything else is a dev
  dependency. A dependant brings its own C toolchain, whose sysroot holds
  libasound if it links a library that names the `alsa` crate, today
  `//io/alsa_pcm` and `//io/alsa_mixer`. It states its own overrides for
  brenn-acoustics and for brenn, and restates brenn's `git_override` for
  `fltk`, which is in no registry, since an override of any kind takes effect
  only in the root module; it does so whichever library it uses. It
  also chooses its own compilation mode: no library target carries an
  optimisation flag, and this repository's `.bazelrc` binds only a build
  whose root module is this one.
- Compilation mode: the tracked `.bazelrc` builds everything in `opt`, the
  crate hub's crates and brenn-acoustics included, for `build`, `test` and
  `run` alike. Debug assertions and integer overflow checks are on in that
  optimised build, for the binaries as for the tests, and a no-allocation
  test therefore holds its property of that build and of no other. A debug build is
  `-c dbg` or `-c fastbuild` on the command line, or a
  `build --compilation_mode=...` line in `.bazelrc.user`. A run-time figure
  is taken from the default build, never from a debug one.
- linux aarch64: every build for it here is tuned for the Reachy's
  Cortex-A72, whose BCM2711 has no Cryptography Extension, by the
  toolchains, `-mcpu=cortex-a72+nocrypto` in the C toolchain and
  `-Ctarget-cpu=cortex-a72 -Ctarget-feature=-aes,-sha2` in the aarch64 Rust
  toolchain. Any target is built for it with
  `--platforms=//payload/reachy:cm4`. A payload is built in `opt` whatever
  the command line says, and is checked at analysis to be built tuned and
  optimised: every Rust and C compile its binary links, the Rust
  toolchain's allocator library included, and every build-script run's C
  flags.
- The repository's Rust is held to rustfmt by a test in the default check and
  to clippy, every warning an error, under `make check`'s lint config.
- The constrained tier is checked at analysis by `//tools/tier:constrained`,
  a Starlark rule and aspect that build nothing, so a member's forbidden
  dependency fails `make build`, `make test` and `make check` before any
  action runs. `//tools/tier:planted_dependency_test`, an analysis test on
  bazel_skylib (a dev dependency), holds that the rule fails on a declared
  member that reaches a forbidden crate; the target it analyses is `manual`,
  so `//...` skips it.
- The two gate tools, `//tools/scrub` (the secret scanner) and
  `//tools/allthechanges` (the changelog and TODO fragment tool), are built
  from their crates, each hub pinned by its own `Cargo.lock` and
  `cargo-bazel-lock.json` and declared as a dev dependency. `make repin`
  regenerates them with the repository's own hub.

## Commands

| Command | What it does |
|---|---|
| `make check` | The gate: scrub kit check, fragment lint, constrained-tier check, build, every test, rustfmt, clippy, buildifier, tree scan |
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
every `.bzl` file `MODULE.bazel` loads (today `third_party/debian/deb.bzl`
and `third_party/onnxruntime/jar.bzl`),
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
