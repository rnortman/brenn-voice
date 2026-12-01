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

Twenty-seven libraries and three processes:

- `//sansio/audio_input`, a sans-I/O library: the input block, which is what
  an I/O library hands a sans-I/O one. A block borrows a source's own samples
  and says what each channel is and where in the stream the block starts;
  lost samples are reported as gaps beside the blocks. It also counts a
  capture stream's position, gaps, late blocks and stalls, converts blocks to
  planar `f32`, whole or one channel over a range, and reads each channel's
  level.
- `//sansio/frame_retention`, a sans-I/O library: a ring of one stream's
  frames in storage its caller supplies, read and written through
  brenn-acoustics' stage protocol. Handing out room ends the holding of the
  frames it overwrites, so what it says it holds is always true; at a loss or
  a new epoch its owner restarts it.
- `//sansio/front_end_figures`, a sans-I/O library: figures over an interval
  from what the front end says: the echo canceller's depth per microphone
  from its observations, the blocks it adapted on apart from those it held
  on, and the time spent per block with the slowest.
- `//sansio/audio_output`, a sans-I/O library: the seam frames are written
  through to a device, which never waits; one channel put on both of a
  frame; and one play of frames the caller holds, turned one call to the seam
  at a time with its caller owning the pacing.
- `//sansio/wav_frames`, a sans-I/O library: the bytes of a WAV file as
  frames for a stream of a stated rate and channel count, a one-channel file
  put on both channels of a two-channel stream; nothing is resampled or
  converted.
- `//sansio/silero_vad`, a sans-I/O library: the Silero voice activity
  detector on ONNX Runtime. It is given the model as bytes and audio as
  samples, and returns the probability of speech per chunk. The model is
  bundled.
- `//sansio/openwakeword`, a sans-I/O library: the openWakeWord wake-word
  chain on ONNX Runtime, a stage on brenn-acoustics' stage protocol. It is
  given its three graphs as bytes and a span of a one-channel stream of
  samples, and emits a message per 1280-sample chunk, warm-up or score,
  stamped with the chunk's span; as a separate step given a threshold, a score
  becomes a fire. The graphs are fetched, not bundled.
- `//sansio/xvf3800_ctrl`, a sans-I/O library: the control protocol of the
  XVF3800, the chip on the reSpeaker Flex, over any transport, and the read
  of its state: firmware identity, routing and gains, seventeen registers in
  one pass.
- `//sansio/xvf_routing`, a sans-I/O library: the chip's output routing,
  which decides what the capture channels carry; read, written and read back,
  put back; and what a routing says each of the Flex's first two capture
  channels carries.
- `//sansio/xvf_state`, a sans-I/O library: the chip's state read under a
  bound, over any transport: no transfer begins once a stop flag is set or a
  two-second budget has passed, and the outcome, read, cut short or failed,
  is stated as the frame log header records it.
- `//sansio/wire_frames`, a sans-I/O library: the frames a recording holds
  and their encoding, the device–host connection frames and the wide frame
  that carries a capture.
- `//sansio/frame_log`, a sans-I/O library: the frame log's format, the one
  the legacy recorder writes: a header that describes the log and stamped
  records, written to any `Write` and read from any `Read`; a capture's
  stream framed and written as a log; and a log read back, checked against
  the stream's rules and summarised. A capture is recorded as a series of
  whole logs, `<run>-<record_id>-<seq>.flog`, which sort in the order written
  and share one `record_id`, each later file naming the one before in
  `rolled_from`. A file is closed once fewer than five largest records' room
  is left under the file size, so no file passes it; the budget is kept by
  deleting the oldest closed files before the next is created, so the closed
  files, the one being closed and a whole file more never pass it. A file
  size is at least eight largest records, 524,360 bytes, and a budget at least
  two files. A capture's header states, under `timebase`, the recorded
  stream's key, its clock's identity, the identity of the epoch every frame
  index in the file counts in, with the wall time it was first seen, and the
  host boot every monotonic reading is in; the stream's nominal rate is the
  hello's.
- `//io/alsa_pcm`, an I/O library: opens ALSA PCM devices, names the sound
  cards present, reads the kernel's clocks, captures a stream as input blocks
  and gaps, and plays frames through a playback stream that never holds its
  caller.
- `//io/xvf3800_usb`, an I/O library: reads the XVF3800 over USB control
  transfers, with no USB library.
- `//io/xvf_route`, an I/O library: finds the Flex's chip behind a sound card
  and writes its routing, and nothing else.
- `//io/xvf_device_state`, an I/O library: finds the USB device behind a
  sound card and, for an XVF3800, reads its chip's state under the bound,
  recording a card not on USB, another USB id, a node that will not open and
  a board replaced during the read each as its own outcome; no outcome
  refuses the capture.
- `//io/event_lines`, an I/O library: JSON event lines, one per event.
- `//io/capture_lines`, an I/O library: a capture's events as event lines,
  naming the directory, files and budget of a recorded capture and the device
  state its headers state, each file it rolls to and each it deletes.
- `//io/route_lines`, an I/O library: the chip's routing around a capture as
  event lines.
- `//io/playback_lines`, an I/O library: the plays of a file through a
  playback stream as event lines, each placed by the capture's position.
- `//io/front_end_lines`, an I/O library: what a front end did as event
  lines: its configuration, the canceller's observations, depth and time
  over intervals, each discontinuity the stages were told of with what they
  flushed, and how it ended. Every line about frames carries stream, epoch
  and span.
- `//io/pcm_lines`, an I/O library: the grant of a stream of either
  direction, as `capture_started` and `playback_started` both carry it.
- `//io/stop_signal`, an I/O library: SIGINT, SIGTERM and SIGHUP set a flag.
- `//io/frame_log_file`, an I/O library: frame logs as files, written,
  rolled from one file to the next, and read back and summarised by path.
- `//io/capture_recorder`, an I/O library: records a capture as a series of
  frame logs in a directory, held under a byte budget by deleting the oldest
  recordings first, earlier runs' included, and touching no other file. It
  writes on a writer thread behind a bounded queue, so a slow destination or
  a roll costs measured gaps in the log and never a held-up capture; it ends
  the log itself when the destination runs low, a write fails, or a roll or a
  deletion fails. A directory is held by one recorder at a time.
- `//io/block_relay`, an I/O library: hands a capture's blocks and gaps to a
  consumer on a thread of its own and never waits for it. A block the bounded
  queue cannot take, or that would overtake an event still waiting, is not
  taken, and the consumer is handed a loss of exactly its frames in its place;
  a consumer that fails or never returns ends the relay and is reported, and
  the capture goes on.
- `//process/flex_capture`, a process: captures every channel of a reSpeaker
  Flex on its six-channel USB image, and reports the stream's gaps, late runs
  and levels as event lines until told to stop. It reads the chip's routing
  and checks the channel roles it is given against it; given a routing, it
  writes it for the capture and puts the earlier one back after. Before the
  stream starts it reads the chip's state once, within 3.01 s, and states
  what it read, or why it could not, in every file's header and in
  `capture_started`; no outcome of that read stops the capture. It always
  records the capture, as a series of frame logs in the directory it is given,
  under the byte budget and the file size it is given, and reports each new
  file and each deletion as event lines. It is told the stream's key and its
  clock's identity, `--stream-key` and `--clock-id`, the same at every start;
  it mints a new epoch identity at each start and reads the host's boot
  identity, and every header states all four. Given a WAV file, it plays it through the card it
  captures from, once or at stated times, and reports each play as event
  lines. Given the front-end flags, all eleven or none, it runs
  `//process/aec_beams_pipeline` behind the capture through
  `//io/block_relay`, on a thread of its own that the capture never waits
  for: `--cancelled-stream-key` and `--beams-stream-key`,
  `--canceller-partitions` and `--canceller-drift`, `--array-mics` and
  `--array-spacing-frames`, `--beam-angles-deg`, `--retain-frames`,
  `--front-end-queue-blocks` (at least 2), `--front-end-lines summary|messages` and
  `--front-end-lines-out`. A block the front end did not take is recorded
  with a front-end loss beside its audio. `front_end_started`,
  `front_end_failed` and `front_end_stopped` go to stdout with the capture's
  lines; `front_end_depth`, `front_end_discontinuity`, `front_end_time` and,
  with `messages`, a `front_end_observation` per microphone per block go to
  the file `--front-end-lines-out` names, appended to. A front end that fails
  or stalls leaves the capture and its record running and makes the exit
  status 1. Its account
  must be able to open the Flex's USB device node,
  `/dev/bus/usb/<bus>/<address>`, read-write.
- `//process/frame_log_summary`, a process: prints what one frame log holds
  as one JSON line.
- `//process/wake_score`, a process: runs `//sansio/openwakeword` over one
  named channel of a recorded 16 kHz, 16-bit frame log, optionally at a gain,
  and prints as event lines every score, every fire at the threshold it is
  given, every restart of the scorer at a loss or a jump, and a summary, each
  position a frame index of the recording. Its first line, `stream`, states
  the recorded stream's key, clock, nominal rate, epoch and host boot and the
  channel scored, so the lines together give the full address of what was
  scored; a recording whose header states no `timebase` is refused. It embeds
  the three openWakeWord graphs.
- `//process/aec_beams_pipeline`, glue as a library: the front end's first
  pipeline. It retains a capture stream's microphones and playback reference
  in rings, runs brenn-acoustics' echo canceller over them and fixed beams
  over the cancelled microphones, and retains both outputs. Blocks, the
  capture's gaps and frames its driver did not hand over go in; the four
  retained streams and the canceller's observations and each discontinuity,
  under stream, epoch and span, come out. It reads no clock and allocates
  nothing after construction.

`//process/flex_capture` runs the front end when given its flags.

`//sansio/audio_input`, `//sansio/audio_output`, `//sansio/frame_retention`
and `//sansio/xvf3800_ctrl` form the constrained tier, libraries fit to run on a microcontroller, and the
build fails if one of them depends on anything but another member or
brenn-acoustics' stage protocol crate.

## Building

Bazel is the build. On linux x86_64, the one platform the build is pinned for,
a fresh clone needs bazelisk (as `bazel`), git and make, on a base system with
`bash`, `grep`, `sed`, the coreutils, glibc 2.31 or newer and `libgcc_s`,
and a checkout of brenn-acoustics beside this one, as `../brenn-acoustics`,
at a commit that holds what this repository uses:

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

The three openWakeWord graphs are fetched from upstream's release by checksum
and are not redistributed here. They are under CC BY-NC-SA 4.0, and whoever
runs `//sansio/openwakeword` with them, or builds `//process/wake_score`,
which embeds them, takes on that licence's terms; details in
`sansio/openwakeword/README.md`.

ONNX Runtime is fetched from Maven Central by checksum and is not
redistributed here; it is under the MIT licence, and its third-party notices
are in the artifact fetched, `ThirdPartyNotices.txt`.
