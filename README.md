# brenn-voice

brenn's voice pipeline, built as libraries others can use: capture, the audio
front end, voice activity and wake-word detection, and thin processes that put
them together on a particular platform.

## Charter

- **Three layers.** Sans-I/O, platform-independent libraries under `sansio/`;
  I/O libraries under `io/`; thin processes for specific platforms on top.
  Code is sans-I/O until it has to do I/O.
- **Libraries others use.** Every capability is a public Bazel target that
  code outside this repository can depend on.
- **No forced transport.** No library makes its caller move data a particular
  way, and samples pass from an I/O library to a sans-I/O library without
  being copied through a pipe, a socket or a byte stream.
- **Built to integrate.** The algorithms accept priors from elsewhere and emit
  observations for consumers outside this repository.
- **Not production firmware.** Firmware for production devices is built
  elsewhere, with this repository as a source of libraries.

## Status

Six libraries and one process:

- `//sansio/audio_input`, a sans-I/O library: the input block, which is what
  an I/O library hands a sans-I/O one. A block borrows a source's own samples
  and says what each channel is and where in the stream the block starts;
  lost samples are reported as gaps beside the blocks. It also counts a
  capture stream's position, gaps, late blocks and stalls, converts blocks to
  planar `f32`, and reads each channel's level.
- `//sansio/silero_vad`, a sans-I/O library: the Silero voice activity
  detector on ONNX Runtime. It is given the model as bytes and audio as
  samples, and returns the probability of speech per chunk. The model is
  bundled.
- `//io/alsa_pcm`, an I/O library: opens ALSA PCM devices, names the sound
  cards present, reads the kernel's clocks, and captures a stream as input
  blocks and gaps.
- `//io/event_lines`, an I/O library: JSON event lines, one per event.
- `//io/capture_lines`, an I/O library: a capture's events as event lines.
- `//io/stop_signal`, an I/O library: SIGINT and SIGTERM set a flag.
- `//process/flex_capture`, a process: captures every channel of one ALSA
  card, a reSpeaker Flex on the bench, and reports the stream's gaps, late
  runs and levels as event lines until told to stop.

There is no audio front end yet.

## Building

Bazel is the build. On linux x86_64, the one platform the build is pinned for,
a fresh clone needs bazelisk (as `bazel`), git and make, on a base system with
`bash`, `grep`, `sed`, the coreutils, glibc 2.31 or newer and `libgcc_s`:

```sh
make setup   # once per clone: wires the git hooks
make check   # the gate
```

The tests need no sound card, no installed ALSA and no installed C++ runtime:
every native library they load is pinned and fetched by Bazel. `make help`
lists every target.

## Licence

Apache-2.0 for the code; see `LICENSE` and `NOTICE`. The bundled Silero VAD
model is under its own licence, `sansio/silero_vad/model/LICENSE`.
