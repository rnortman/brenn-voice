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

Fifteen libraries and two processes:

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
- `//sansio/xvf3800_ctrl`, a sans-I/O library: the control protocol of the
  XVF3800, the chip on the reSpeaker Flex, over any transport.
- `//sansio/xvf_routing`, a sans-I/O library: the chip's output routing,
  which decides what the capture channels carry; read, written and read back,
  put back; and what a routing says each of the Flex's first two capture
  channels carries.
- `//sansio/wire_frames`, a sans-I/O library: the frames a recording holds
  and their encoding, the device–host connection frames and the wide frame
  that carries a capture.
- `//sansio/frame_log`, a sans-I/O library: the frame log's format, the one
  the legacy recorder writes: a header that describes the log and stamped
  records, written to any `Write` and read from any `Read`; a capture's
  stream framed and written as a log; and a log read back, checked against
  the stream's rules and summarised.
- `//io/alsa_pcm`, an I/O library: opens ALSA PCM devices, names the sound
  cards present, reads the kernel's clocks, and captures a stream as input
  blocks and gaps.
- `//io/xvf3800_usb`, an I/O library: reads the XVF3800 over USB control
  transfers, with no USB library.
- `//io/xvf_route`, an I/O library: finds the Flex's chip behind a sound card
  and writes its routing, and nothing else.
- `//io/event_lines`, an I/O library: JSON event lines, one per event.
- `//io/capture_lines`, an I/O library: a capture's events as event lines,
  naming the log of a recorded capture.
- `//io/route_lines`, an I/O library: the chip's routing around a capture as
  event lines.
- `//io/stop_signal`, an I/O library: SIGINT, SIGTERM and SIGHUP set a flag.
- `//io/frame_log_file`, an I/O library: frame logs as files, written,
  rolled from one file to the next, and read back and summarised by path.
- `//io/capture_recorder`, an I/O library: records a capture as a frame log
  on a writer thread behind a bounded queue, so a slow destination costs
  measured gaps in the log and never a held-up capture; it ends the log itself
  when the destination runs low or a write fails.
- `//process/flex_capture`, a process: captures every channel of a reSpeaker
  Flex on its six-channel USB image, and reports the stream's gaps, late runs
  and levels as event lines until told to stop. It reads the chip's routing
  and checks the channel roles it is given against it; given a routing, it
  writes it for the capture and puts the earlier one back after. Given a
  destination, a pod id and a build commit, it records the capture as a frame
  log in a new file. Its account
  must be able to open the Flex's USB device node,
  `/dev/bus/usb/<bus>/<address>`, read-write.
- `//process/frame_log_summary`, a process: prints what one frame log holds
  as one JSON line.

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
