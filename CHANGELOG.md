# Changelog

All notable changes to this project are documented in this file. The
format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/)
and the project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0] - 2026-12-06

### Added

- The voice assistant (`//process/flex_assistant`) now tells whoever
  operates it when something goes wrong, by raising operator alerts on the
  brenn bus once it is attached: a failed transcription, a failed speech
  synthesis, the bus connection lost and regained, and any run that ends in
  failure, with its reason where known. Each kind of alert is repeated no
  more often than the new `alerts.repeat_after_ms` setting, and each
  alert's outcome is logged on stdout as `alert_handed_off` or
  `alert_not_handed_off`.
- `//sansio/alert_policy`, a library that decides which of a process's
  troubles become alerts, at what severity, with what wording and how
  often; and `//io/alert_bus`, a thread that raises what the policy decides.
- `//io/bus_attachment` can raise an alert (`Attachment::alert`) of a
  stated severity (info, warning or critical) with a title and body, and
  reports why one was not delivered (`AlertFailure`). `//tools/loopback_bus`
  understands alert frames.
- Smaller: `//io/capture_lines`' `CaptureLines::failure` returns the
  `capture_failed` it wrote, and `FailReason::name` gives the reason's text.
- Announcements: the assistant can now speak without being asked. A brain
  publishes such speech on a route's new announcements channel (named by an
  optional `announcements` key in `[[route]]`), and the turn pipeline says
  it when the device is free. An announcement waits while someone is being
  heard or answered; at most four wait and a further one is dropped; a new
  turn or a wake word cuts one in progress. The deciding logic is a library
  of its own, `//sansio/announcements`, usable outside the pipeline.
- The record traces each announcement: `announcement_taken`,
  `announcement_dropped`, `announcement_began`, `announcement_say`,
  `announcement_cut`, `announcement_interrupted`, `announcement_ended`,
  `brenn_announcement`, and `route_announcements` in
  `turn_pipeline_started`. `brenn_delivery_dropped` gains two reasons for
  announcement rows: `replayed` (rows the server replays are never said)
  and `hold_not_open`.
- The brain contract document tells the brain to publish unasked speech on
  the announcements channel.
- Barge-in: `//process/flex_assistant` now stops its spoken reply when you
  say the wake word over it, or when a new command replaces the turn. The
  reply stops at the loudspeaker at once, queued and not-yet-synthesised
  speech for that turn is dropped, and the assistant's brain is told how
  much of the reply was heard before the cut. Two new required settings:
  a word's `phrase` (what a person says for the word's `name`) and
  `turn.interruption_wait_s` (how long to wait for a follow-up utterance before
  reporting an interruption on its own). Turn records written before this
  change do not read back.
- `//sansio/barge`, a new library holding the rule of the cut: for each wake
  granted while a reply is playing it says `Cut`, naming the reply's owner,
  or `Spared`, when the reply itself said the wake phrase or a prior says
  nobody is present. At most one cut per reply.
- The turn ledger (`//sansio/turn_ledger`) takes interruptions: it estimates
  from the playback reference how much of each clip was heard, and carries
  that to the brain as an utterance's `interrupted` field or as a separate
  `interruption` message.
- New record and log lines: `turn_cut`, `turn_interrupted`,
  `turn_reply_over`, `turn_interruption`, `barge_cut`, `barge_spared`,
  `cut_asked`, `playback_dropped` and `playback_cut_refused`; `turn_say`,
  `turn_gain` and a play's `started` input gain `said` (and `length_us`),
  and `turn_pipeline_started` gains `wake_phrase`.
- brenn is a new dependency, pinned by commit on its public remote, and
  every module that depends on this one states an override for `brenn` and
  restates brenn's `git_override` for `fltk`, whichever library it uses.
- Speaking to brenn's brain over brenn's bus (its message bus), as
  libraries and a probe process.
- The bus attachment: `//io/bus_attachment` attaches to brenn's bus as a
  remote, over brenn's blocking client (`brenn-attach-blocking`), with TLS
  on rustls and no OpenSSL. It holds the attachment up and reconnects,
  subscribes, publishes text, and hands over deliveries and its state:
  every attachment (the first included), every detachment, and why it
  ended. It raises no operator alert, because brenn's blocking client has
  no call for one. Its interface values are `//sansio/bus`, which names no
  type of brenn's. `//io/secret_file` reads the token, refusing a file
  other accounts can read.
- The brain codec, `//sansio/brain_codec`: the wake, utterance and
  interruption bodies, the contract document, and the reader of a reply's
  speech and marks. A turn is named by a token of up to 32 letters, digits,
  `.`, `_` and `-`, sent as a JSON string; an utterance's volume state is
  optional, and the contract document's volume section with it.
- The brain link: `//sansio/brain_link` holds what a route's channels mean,
  the replies subscription and when it is asked for again, the contract
  document's publish, and what each delivery and outcome becomes;
  `//io/brain_bus` carries it over an attachment, each call on a thread of
  its own; `//io/brain_lines` writes what it says as event lines.
- `//process/brain_probe`, a process run by hand against a real server:
  `--attach-only`, `--say` (one utterance and its reply) and `--publish`.
- `flex_capture` now records the XVF3800 chip's state in every recording:
  before the stream starts it reads the chip once (firmware version, routing
  and gains, seventeen registers in all) and states what it read, or why it
  could not, in the header of every file it writes and in its
  `capture_started` line. The read delays the start of capture by at most
  3.01 s and a stop signal cuts it short. No outcome of the read stops the
  capture; a read that failed or was cut short is also reported on stderr.
- New library `//io/xvf_device_state` reads the device behind a sound card
  once: its USB location and, for an XVF3800, the chip's state. A card not on
  USB, another USB device, a sysfs failure, a device node that will not open
  and a board replaced during the read are each reported as their own outcome
  (`xvf_device_state::read_device`).
- New library `//sansio/xvf_state` reads the chip's state under a bound over
  any read-only transport: no transfer begins once a stop flag is set or two
  seconds have passed, and the result is the header's device state: `read`,
  `cut_short` or `unavailable` (`xvf_state::read_bounded`,
  `xvf_state::decode`).
- `//sansio/xvf3800_ctrl` gains `xvf3800_ctrl::state`, a single pass over the
  seventeen registers in which each yields its value or the chip's refusal.
- The recording writer's `capture_stream::Recording` carries a
  `device_state` for every file of a series, and `capture_lines::Recorded`
  carries it beside the series' `record_id`.
- `xvf3800_usb::ReadError::interrupted` says whether a control transfer failed
  because a signal interrupted it.
- Recordings say what clock they were taken on. A capture's frame-log header
  holds a `timebase`: the recorded stream's key, its clock's identity, the
  epoch (a 64-bit identity for one unbroken run of the clock's count, and the
  wall time it was first seen) that every frame index counts in, and the
  kernel's boot identity that every monotonic timestamp (`mono_us`) belongs
  to. Headers without it still read; a malformed epoch or boot identity is
  refused.
- `wake_score` prints a first `stream` line naming the recording's stream
  key, clock identity, nominal rate, epoch and boot identity, and the channel
  scored; every frame index on later lines is of that stream in that epoch.
- `capture_recorder::epoch_id` mints an epoch identity, and
  `alsa_pcm::boot_id` reads the host's boot identity.
- The build now enforces the constrained tier: the libraries fit to run on a
  microcontroller, today `//sansio/audio_input`, `//sansio/audio_output` and
  `//sansio/xvf3800_ctrl`, listed in `//tools/tier:constrained`. A member may
  depend (through `deps`, `proc_macro_deps` or `link_deps`) only on other
  members and brenn-acoustics' stage protocol crate, `brenn_stage`; anything
  else fails the build before it compiles. A test holds that the check catches
  a library that breaks the rule.
- `flex_assistant` can now answer a wake word whose command could not be
  transcribed. Under `[speech]`, set `notice_untranscribed` to a text the
  speech service says, or `notice_untranscribed_clip` to a WAV file that is
  read at start and played as it is (at most one of the two). With either
  set, such a wake gets that answer and nothing is sent to the assistant;
  with neither, it is ignored as before. A clip that cannot be read stops
  the assistant at start, naming the file. `turn_pipeline_started` in the
  record states both keys.
- When the assistant declines what it heard (transcribed as nothing, too
  unsure, or a failed transcription with no notice to say), it goes back
  to listening: the wait for a command after a wake word, or the listen
  window a reply opened, is given back until the deadline it already had.
  Speech said while the transcriber was working is heard in full.
- `//process/flex_assistant`, the first voice assistant process on a
  reSpeaker Flex: it records every channel, runs the turn pipeline (wake,
  utterance, transcription, brenn over its bus, synthesis) behind the live
  capture, with the turn's record beside the recording, and plays each reply
  through the card. Transcription, synthesis and the bus run on threads of
  their own, so capture never waits for them. It stops by itself when the
  bus ends, and says why in its lines (`assistant_stopping`).
- `//process/flex_card`, a library holding what every process that owns a
  Flex shares: the reader of the card's, the recording's and the relay's
  settings, the recording's header, the
  capture loop (`flex_card::run`) and a whole card session
  (`flex_card::session`), which opens the record directory, the card, its
  playback device and the chip's routing in order and puts the routing back
  afterwards. `//process/flex_capture` now runs through it.
- `//process/turn_front_end` gains what a live turn needs: reading a
  live turn's sections into `Settings` (`Settings::read`) and building the pipeline from them; `Live`,
  which runs the pipeline behind a live capture and writes its record;
  `serve`, the worker threads that answer the pipeline's requests; and
  `Replies`, the reply player, which plays each synthesised clip through the
  playback queue without blocking capture and keeps clips the queue cannot
  yet take, so a long answer plays whole. A transcription or synthesis
  request is recorded when it is asked, so one that hangs shows as a request
  with no answer.
- `//sansio/flag_words`, a small library that scans a command line for the
  flags a process knows, with the same refusal wording in every process.
  `//process/flex_capture` and `//process/flex_assistant` use it.
- New lines in the processes' line logs: `turn_pipeline_started` (the live
  pipeline's whole configuration, naming the token file and never the
  token), `turn_record_pruned` (a record file deleted to keep within its
  byte budget), and each playback-queue event plus `speech_not_synthesised`
  from `//io/playback_lines`.
- `//io/brain_bus` gains `Calls`, which makes each bus call on its own
  thread, and `Reader`, a thread that hands each bus event to a closure.
- `bus_attachment::Params::from_files` reads the bus token from a file,
  refusing one other accounts can read, with an optional certificate file;
  `//process/brain_probe` uses it.
- Smaller additions: `//process/aec_beams_front_end` exposes
  `read_pipeline`, `read_lines` and `pipeline_config`;
  `capture_recorder::Series::run`; and, for tests, `//tools/scripted_card`
  (a scripted playback device) and `Server::reject_from_now` in
  `//tools/loopback_bus`.
- `flex_capture` can now record what it captures to a file. Give it a
  pod id and a build commit (`recording.pod_id`, `recording.build_commit`)
  and it writes frame logs (the repository's recording format). The log's
  header records the build as the 40-hex-digit commit you give; the process
  takes your word for it and does not check it. Before the card is opened,
  it refuses a destination that is missing or that it cannot write
  (`destination`).
- While recording:
  - every event line carries the log's `record_id`, and `capture_started`
    also gives its `path`;
  - if the writer falls behind, a block is dropped and logged as a
    `writer_backlog` `capture_gap` of exact length, rather than stalling
    capture;
  - recording stops by itself when the disk runs low on space or a write
    fails. `capture_failed` has new reasons: `destination_exists`,
    `destination`, `destination_full`, `write_failed` and `write_stalled`.
    If the stream failed as well, the line's `detail` names that error too.
- New `frame_log_summary <log>` tool prints what one frame log holds as one
  JSON line: header, segments, losses, blocks, late runs, end and whether the
  tail is intact. It exits 0 whenever it prints a summary, even for a torn
  log; 1 when the log is unreadable or has no hello; 2 for bad arguments.
- The capture writer refuses to write a log its own reader would reject,
  such as a loss or end that is not at the stream's current position.
- The front-end pipeline (`//process/aec_beams_pipeline`) now reports the
  capture index it expects next (`Pipeline::expected`) and whether it can
  still take calls after an error (`Pipeline::usable`).
- `flex_capture` can now run the audio front end behind the capture: the
  echo canceller on the microphones, using the chip's playback reference,
  followed by fixed beams. The `[front_end]`, `[front_end_lines]` and
  `[relay]` sections turn it on. The front
  end runs on its own thread and the capture never waits for it. A block the
  front end did not take is recorded as a front-end loss. The front end's
  per-frame output goes to a file of its own. If the front end fails or
  stalls, the capture keeps running and the process exits 1.
- `//process/aec_beams_pipeline`, the pipeline `flex_capture` runs, as a
  library: the canceller ahead of the beams, each stream kept in a ring.
  Every output names its stream, epoch and span. When it is told of a gap in
  the capture, of frames it was not given, or of a new epoch, it passes that
  on to each stage and reports it.
- `//sansio/frame_retention`: a ring that keeps one stream's recent frames
  in storage the caller supplies. Stages read from it and write to it
  through the stage protocol. It meets the microcontroller test and is a
  member of the constrained tier.
- `//io/block_relay` hands capture blocks and gaps to a consumer on another
  thread without ever waiting for it. Blocks the consumer did not take are
  reported as lost frames, and a consumer that fails or stalls is reported.
- `//io/front_end_lines` writes a front end's configuration, observations,
  figures, gaps and end as event lines. `//sansio/front_end_figures` computes
  the canceller's depth per microphone and the time spent per block, over an
  interval of frames.
- Smaller additions: `InputBlock::channel_to_f32` converts one channel over
  a range of frames, so a block can be written into a ring across its wrap;
  `event_lines::epoch_id` writes an epoch's identity as 16 lowercase hex
  digits, as a frame log's header does.
- The first process, `//process/flex_capture`: captures every channel of one
  ALSA card (a reSpeaker Flex on the bench), named in its `[card]` settings
  with the rate, sample format and each channel's role, and reports on stdout, one
  JSON line per event, the stream's start, any lost audio, late reads, each
  channel's level every ten seconds, and its stop or failure, until SIGINT or
  SIGTERM. Exit status 0 after a clean stop, 1 after a failure, 2 for a
  command line it does not understand.
- The input block (`//sansio/audio_input`): what an I/O library hands a
  sans-I/O one. A block borrows a source's own interleaved S16 or S32
  samples without copying them, says where in the stream they start and what
  each channel is (a microphone, a beam or the playback reference), and
  converts to planar `f32` in buffers the caller supplies. Lost samples are
  reported as a gap beside the blocks, with where, how many when known, and
  why. The library also counts a capture stream's position, gaps, late
  blocks and stalls, and reads each channel's level, all without allocating
  per block.
- Event lines (`//io/event_lines`): one JSON envelope, `ts_ms` and `event`
  then the event's fields, one line per event; a closed stdout is noted once
  on stderr and does not stop the program.
- Capture lines (`//io/capture_lines`): a capture's events as event lines,
  `capture_started`, `capture_gap`, `capture_late`, `capture_level`,
  `capture_stopped` and `capture_failed` with its reason, each carrying the
  event's monotonic and wall clocks.
- The stop signal (`//io/stop_signal`): SIGINT and SIGTERM set a flag a
  process's loop reads between turns.
- A recorded turn can now be replayed from partway through a run, not only
  from its start. The assistant keeps its recording under a byte budget by
  deleting the oldest files, so a long run used to have no replayable turn.
  Now `flex_assistant` saves its turn pipeline's whole state (a
  *checkpoint*) every `turn_record.checkpoint_every_frames`, to
  `<run>-<record_id>-<seq>.turn.state` beside the turn record, kept under
  `turn_record.checkpoint_budget_bytes`, and marks the place in the record
  with a `turn_checkpoint` line. `turn_replay` starts from the earliest
  checkpoint the surviving files still hold, or with
  `--from-frame <INDEX>` from the latest usable one at or before that frame.
  From there the replay's record matches the live run's line for line.
  A checkpoint is mostly the retained audio, and the assistant keeps a
  second copy of it in memory to save from.
- Stage states can be saved to bytes and restored, under brenn-acoustics'
  `brenn_stage::saved` rules, and a restored state carries on exactly as
  the saved one would have: the constrained-tier states (`frame_retention`,
  `own_playback`, `wake_policy`, `utterance_capture`), `barge`,
  `announcements`, `reply_volume`, `brain_link`, `turn_ledger`, the
  `openwakeword` and `silero_vad` scorers (their windows and recurrent
  state, not their models), and the three pipelines whole. A restore
  refuses state that does not fit the pipeline it is put into, naming the
  part.
- `//io/state_series`, a new I/O library that keeps saved states as files
  beside a recording, under a byte budget that deletes the oldest first,
  and reads one run's back.
- Smaller additions supporting the above: `turn_lines` writes and reads the
  checkpoint lines; `frame_log_file::first_frame` gives the first frame a
  recording's surviving files hold; `frame_log::capture_stream::KindName`
  names a file kept beside a recording;
  `turn_front_end::checkpoints` and `turn_front_end::start_of` list a
  record's checkpoints and choose where a replay starts.
- `turn_watch` (`//process/turn_watch`), a new process that shows a person
  what the voice assistant is doing, or did. Pipe the assistant's standard
  output into it and it follows the run's turn record as it is written,
  tells each event as a plain sentence timestamped in UTC, and keeps a
  health summary of fifteen items, each "unseen", "ok" or in trouble. The
  summary is printed as a block, and one line is printed whenever an item
  changes state. A slow or paused watcher drops lines and says so; it never
  holds the assistant up. A saved file of event lines given as standard
  input is read whole.
- The pieces behind it are libraries others can use:
  `//sansio/operator_view` turns event lines into those sentences and keeps
  the health summary as a value any consumer can read; `//io/line_tap`
  reads lines from a pipe without ever blocking its writer, and its
  `LineReader` reads lines on the caller's own thread where no writer needs
  protecting, such as a file; `//io/line_series` can now follow a series of
  files that is still being written (`Follow`), and find a directory's
  newest run or a run's record (`newest`, `find`).
- The assistant now decides what to do with sound it hears while its own
  reply is playing, set by a new required setting of
  `//process/flex_assistant`, `own_playback.mode`, `"wake"` or `"mute"`. Under `wake`,
  saying the wake word over a reply cuts the reply. Under `mute`, the device
  ignores wake words and speech while it is playing and for 0.4 s after, so
  nothing said over a reply interrupts it; a command that a reply starts
  over is cut short or lost and has to be said again.
- A new library, `//sansio/own_playback`, holds that setting (the "mode"),
  the 0.4 s tail after playback, and a record of when the device was
  playing, which the wake-word decision and utterance capture both read. It
  is in the constrained tier and allocates nothing.
- Under `mute`, a wake word heard while the device was playing, or within
  the tail after, is not acted on and is logged as `wake_dropped` with the
  reason `own_playback`.
- Utterance capture now knows when the device is playing: a listening
  window opened by a listen request closes when the device starts playing
  over it (`listen_closed` with the reason `playback`); under `mute`, speech
  over the device's own sound is treated as silence; and every `utterance`
  line says `over_playback` (`true`, `false`, or `null` where capture was
  told nothing about playback).
- The start-up lines state the setting: `turn_pipeline_started` gains
  `own_playback` and `own_playback_tail_frames`, and `wake_deciding_started`
  and `listening_started` state their own-playback rule (`null` for none).
- `utterance_capture::Endpointer::check` reports whether the endpointer
  would take a span, without changing anything.
- `flex_assistant`, the voice assistant process, can now be run unattended
  under a supervisor. A panic on any of its threads now ends the run: it
  reports `assistant_stopping` with the reason `thread_panicked`, stops the
  capture, closes the recording, restores the audio routing and exits 1, so
  a run in which a thread panicked never exits 0. The README's new section
  "Running it unattended" covers what to install, what the service account
  needs, start, restart and stop behaviour, and what a supervisor should do
  with each exit status.
- New library `//io/panic_flag`: installs a panic hook that keeps the
  previous hook and raises a flag a process's main loop can check.
- The Flex process, `//process/flex_capture`, can now play a WAV file through
  the same card it records from, so a recording can hold the board's own sound
  and its playback reference side by side without a separate `aplay`.
  `--play <WAV>` plays the file once when capture starts; `--play-at
  <S[,S...]>` plays it at each of those whole seconds into the capture. Each
  play is logged as event lines (`playback_started`, `playback_underrun`,
  `playback_ended`, `playback_failed`) stamped with the capture position they
  happened at. If the playback stream dies, the capture stops with exit
  status 1. The file must match the stream's rate and 16-bit format; a mono
  file is played on both channels.
- `//io/alsa_pcm` gains a playback path, `Playback`, beside `Capture`: it opens
  a card or device at a stated rate and channel count, refuses a device that
  grants anything different, writes without blocking, tells a recovered
  underrun apart from a dead stream, and drains.
- New libraries behind it, usable on their own: `//sansio/audio_output` (the
  device-independent playback seam, `FramesOut`, and `Play`, which feeds one
  play of frames through it without allocating), `//sansio/wav_frames` (reads
  a WAV file into frames for a given stream, rejecting files that do not
  match), `//io/playback_lines` (the playback event lines) and `//io/pcm_lines`
  (the stream-grant description shared by capture and playback events).
- Capture recordings can now be written to disk. Three new libraries write
  and read back the frame log, the recording format the legacy recorder
  uses. The format is unchanged byte for byte, so files they write open in
  the existing tools.
- Frame logs as files (`//io/frame_log_file`): `FrameLogWriter` creates a
  log without overwriting an existing file, renames it (replacing any file
  at the new name) and rolls over to a fresh file that can be replayed on
  its own. Also `open` to read a log by path, `LogFile` as the destination
  for a capture's writer, and `host_micros_now` to stamp records with the
  wall clock.
- The frame log format (`//sansio/frame_log`): stamped records behind a
  JSON header, the header's metadata including a description of the
  capture, an encoder, and a reader over any `Read`. A capture's stream
  (its format grant, blocks of samples, losses and end) is written to any
  `Write` that can be cut back to its last whole item. A grant the format
  cannot describe, a block holding part of a frame, and anything after the
  end are refused. It opens no file and reads no clock.
- Wire frames (`//sansio/wire_frames`): the frames exchanged between device
  and host, with `encode_frame` and `decode_frame`, and the wide frame that
  carries a capture's frames (`encode_wide`, `decode_wide`), all encoded
  with `postcard`.
- Replay: a new process, `aec_beams_replay`, runs a recording made by
  `flex_capture` back through the same front end (the echo canceller and
  fixed beams) and writes the same front-end lines the live run wrote. It
  takes the front end's settings as the same `[front_end]` section
  `flex_capture` takes,
  and reads the stream's rate, format, channels, clock and epoch from the
  recording itself. On standard output it says what it replays, where its
  output stops matching the live run, and how it ended. It refuses a
  recording with files missing between two that are present.
- A recording split across rotated files is now read as one recording. A
  file closed by rotation is reported as rolled, no longer as cut short.
  Files missing at the start or in the middle are named, and every join
  between files is checked. `frame_log_summary --recording [--run <N>]
  <dir | log...>` prints the summary of a whole recording; a single file is
  summarised as before.
- `//process/aec_beams_front_end`, a new public library holding the front
  end's glue that `flex_capture` and `aec_beams_replay` share: the reader of
  its sections, building the pipeline from them, and turning what the
  pipeline reports into lines and figures. It also has the replay itself
  (`replay::replay`).
- Smaller additions: `frame_log_file` reads a recording by path without
  taking the recorder's lock (`list`, `select`, `walk_recording`,
  `summarize_recording`); `frame_log::capture_stream::recorded_stream`
  rebuilds a recorded stream's description; `event_lines::Lines::failed`
  reports a failed write, and a replay whose lines stopped being written is
  reported as incomplete; `front_end_lines::open_lines_out` opens the lines
  file for appending; `wire_frames::wire::Hello` is `Clone`.
- First release of brenn-voice, brenn's voice pipeline, built as libraries
  other projects can use. The code is in three layers: libraries that do no
  I/O and run on any platform (`sansio/`), libraries that do I/O (`io/`), and
  small platform-specific programs that wire them together (`process/`).
- Silero voice activity detection (`//sansio/silero_vad`): says whether a
  block of audio contains speech, using the Silero model on ONNX Runtime. It
  takes the model as bytes and the audio as samples, and does no I/O of its
  own. The Silero model ships with it under its own MIT licence.
- ALSA audio capture (`//io/alsa_pcm`): opens Linux ALSA sound devices,
  captures audio and reads the kernel's clocks.
- The build is Bazel only. Every toolchain, tool and native library it uses
  (ONNX Runtime, and the ALSA and C++ runtimes for tests) is pinned and
  fetched by checksum. `make check` runs every check, and CI runs it on every
  push and pull request.
- Secret scanning blocks a commit, a push or an agent's file write that
  contains a secret.
- Changelog and TODO entries are added as fragment files under `changelog.d/`
  and `todo.d/`.
- `flex_capture`, the process that captures from the reSpeaker Flex, now
  listens for the wake word while it captures. Given the wake sections
  (`[wake]` and one `[[word]]`, with its `name` and `threshold`) together
  with the front end's sections, it scores every beam and one
  microphone behind the live capture and writes the wake lines (scores,
  claims, crossings, clipping, resets) into the front end's lines file.
  Capture is never held up: a scorer that falls behind shows up as a
  front-end loss, which the recording keeps. Replaying the recording with
  `aec_beams_replay` and the same sections gives the same wake lines. The
  wake sections are taken only with the front end's, or the statement is
  refused (exit 2).
- `audio_input::gain_s16` applies a gain to 16-bit samples in place,
  saturating, without allocating, and reports how many samples saturated.
- `alsa_rust_test` takes a `rule` argument, so a test that opens a sound
  device and links ONNX Runtime can be declared
  `alsa_rust_test(..., rule = onnxruntime_rust_test)` and get both pinned
  runtimes.
- `wake_scoring_front_end` exports the threshold and decibel parses
  `wake_score` uses for its own flags, and the decibel-to-factor conversion.
- Replays can now score the wake word on every beam and on one captured
  microphone. Give `aec_beams_replay` the wake sections (`[wake]` and one
  `[[word]]`) and it writes, among
  the front end's lines, the scoring configuration, each chunk's score, a
  wake claim for each beam that fires, a crossing when the reference
  microphone passes the threshold (it never claims), clipping under the gain,
  and a reset at every loss, break or new epoch. Every line carries its
  stream, epoch and span.
- `//process/wake_scoring_pipeline`: `Scoring`, the glue that runs
  openWakeWord scorers over the beams and one microphone, reusable by a live
  process. `//process/wake_scoring_front_end` carries the wake settings and
  `WakeFrontEnd`, the front end with scoring inside each call.
- `//sansio/wake_claim`: `WakeClaim`, one scorer's claim that a word was heard
  on one channel: score, the channel's level over the claim's span, its
  direction (`Direction`) and where the word ends. Plain data, in the
  constrained tier.
- `//io/wake_lines`: the wake scoring's event lines, `wake_scoring_started`,
  `wake_score`, `wake_claim`, `wake_crossing`, `wake_clipped` and
  `wake_reset`.
- `aec_beams_front_end::Follow`, `FrontEnd::handed_with` and
  `replay::replay_with`: run any consumer behind the front end, live or in a
  replay, shown its rings and told what it says.
- `audio_input::f32_to_s16`: converts full-scale samples back to S16 at a
  gain, rounded and saturated, counting saturated samples; at a gain of 1 the
  exact inverse of the block conversion.
- `event_lines::AddressLine`: a frame address flattened into a line's
  `stream_key`, `epoch_id`, `start_frame` and `end_frame` fields.
- `//sansio/frame_log`'s `capture_stream::Listing` sorts a directory's
  listing into a series' recordings, oldest first, and the next run number;
  `//sansio/wire_frames`' `StreamEndReason::name` gives an end reason's name
  as it is serialized.
- `settings::Section::count_above_zero` reads a count as `Section::count`
  does and refuses zero, naming the key: "`<section>.<key>` 0 is not above
  zero". `//process/wake_scoring_front_end` and `//process/turn_front_end`
  read their counts that must be above zero with it.
- Several wake words in one run. A settings file now takes one `[[word]]`
  table or more and one `[[route]]` table or more, and every word is scored
  on every scored channel, each by its own wake model ("head") at its own
  threshold. A word's `name` picks which pinned head scores it.
- Command words. A word whose `meaning` is `"command"` is complete in
  itself: when it is granted, a message
  `{"type":"command","pod":…,"room":…,"word":…}` is published once, at high
  urgency, on the bus channel the word's required `channel` key names. A
  failed publish is recorded (`brenn_command_publish_failed`) and not
  retried. The record gains a `turn_command` line, and `publish_asked` and
  `published` lines with the purpose `command`.
- Two more of openWakeWord's v0.5.1 wake heads are pinned by checksum beside
  `hey_jarvis`: `alexa` ("Alexa") and `hey_mycroft` ("Hey Mycroft"), as
  `//sansio/openwakeword`'s filegroups `:alexa` and `:hey_mycroft`, each with
  a synthetic test clip.
- `//sansio/openwakeword_graphs` is a new library that embeds the pinned
  model files once, so a binary takes them from it instead of copying them:
  the shared front (`MELSPECTROGRAM`, `EMBEDDING`), the head names
  (`HEADS`), one head's bytes (`head`), and `models`, which loads the front
  and the named heads and refuses an unknown name. `flex_assistant`,
  `flex_capture`, `aec_beams_replay` and `wake_score` use it.
- `wake_score` takes a required `--word <NAME>`, the pinned head to score
  with.
- Settings refusals of a word's or a route's key name the table's index
  (`word[2].channel`, `route[1].replies`); a name stated twice is named at
  its second statement.
- The processes now listen for a command after the wake word. When an
  address is granted, `//process/flex_capture` and
  `//process/aec_beams_replay` open a listen window on the granted beam,
  score it for speech, and report the utterance heard (or that nothing was
  heard) among their other output lines. A `[listening]` section controls
  it, `gain_db`, `wake_tail_frames` and `command_wait_frames`, taken only
  together with `[deciding]`.
- New library `//sansio/utterance_capture`: a stage that opens a listen
  window on a granted address or on a request to listen again, decides where
  speech starts and ends using the same rule as the legacy listener, and
  reports the utterance as the address of its audio, plus later withdrawal
  or settlement, a wake word heard alone while the command is awaited, and a
  window that closed with nothing heard. It runs without allocation and is a
  member of the constrained tier.
- New library `//sansio/speech_probability`: the message a speech scorer
  emits, saying how likely a span of one audio channel is to hold speech.
  Also in the constrained tier.
- `//io/wake_lines` writes ten new line kinds for the listening, from
  `listening_started` through `listen_closed`.
- `//process/wake_scoring_pipeline` exports `channel_to_s16`, which converts
  one channel of a span of audio to 16-bit samples at a given gain.
- Speech synthesis: `flex_capture` can now speak a text through the sound
  card. Give `--say <TEXT>` with `--say-url <URL>`, `--say-model <MODEL>`
  and `--say-voice <VOICE>` (all four or none), and `--say-at <S[,S...]>`
  for when to start it. The text is turned into audio once, before capture
  opens, by an OpenAI-compatible text-to-speech service such as speaches;
  if the service fails or answers in an unexpected format, one
  `playback_failed` line with reason `synthesis` is written and nothing is
  captured.
- New library `//sansio/reply_playback`: a first-in, first-out queue of
  audio clips for one playback stream. Each clip is fitted to the stream's
  rate and channel count with a gain applied (clipped samples are counted).
  By default two clips may wait behind the one playing, and more are
  refused. A cut stops only the named owner's interruptible clip and its
  waiting ones; a stop ends everything. Every start, underrun, end,
  eviction and stream failure is reported.
- New playback lines: `speech_synthesised` (the text, the service, the
  frame count and the request's duration), `playback_evicted` (a queued
  play that never started: reason `stopped`, `cut` or `stream_died`) and
  `playback_rejected` (a play the queue refused: reason `queue_full`,
  `stream_dead` or `shape`). `playback_ended` may carry reason `cut`.
- New libraries for text-to-speech: `//sansio/synthesis`, the interface any
  speech source implements (text in, one 16-bit clip at a stated rate and
  channel count out, or one of four failures: unreachable, timed out,
  refused, unreadable); `//sansio/openai_speech`, the request and reply of
  `/v1/audio/speech` (a reply that is not mono 16-bit at the requested rate
  is refused, never resampled); and `//io/http_synthesiser`, an HTTP client
  for it (2 s to connect, 15 s overall, 16 MiB reply cap, plain `http`
  only, proxy settings ignored).
- Shared building blocks: `//io/http_post`, posting to one HTTP endpoint
  under time budgets and a reply size cap, now used by both the
  transcriber and the synthesiser clients; `//sansio/source_failure`, the
  failure kinds common to such services; and `audio_output::channels_fit`,
  which says whether audio with one channel count can play on a stream with
  another.
- Replays now transcribe what was said after the wake word.
  `aec_beams_replay` takes a `[transcription]` section, `url` and `model`,
  with its `[listening]`. Each settled utterance goes to the speech-to-text
  service they name, for example speaches or another OpenAI-compatible
  server. The replay then reports the transcript and the transcript gate's
  verdict. The gate decides whether the utterance becomes a turn. Only plain
  `http` URLs are accepted, and an `https` URL is refused at start.
- New library `//sansio/transcript_gate`: the transcript gate. It applies the
  rule the older brenn host used: it declines a failed transcription, empty
  text, or a `no_speech_prob` above 0.2, gives the reason, and dispatches
  everything else.
- New library `//io/http_transcriber`: a client for an OpenAI-compatible
  speech-to-text service over HTTP. By default it allows 2 s to connect and
  15 s for the whole request, and it ignores proxy settings in the
  environment. When the service refuses, the error carries the service's
  status and message.
- New library `//sansio/transcript`: the interface any speech-to-text
  source implements. It takes one channel of audio at a stated rate. It
  returns a transcript with its confidence, or one of four failures:
  unreachable, timed out, refused or unreadable.
- New library `//sansio/openai_transcription`: builds requests for the
  `/v1/audio/transcriptions` endpoint and reads its replies, without
  sending anything itself. A `verbose_json` reply's segments are reduced to
  one confidence summary.
- `//process/wake_scoring_front_end` takes a transcriber, and `build` takes
  it as a new argument. An utterance the audio buffer no longer holds whole,
  or that started before a gap in the audio, is reported `utterance_unread`
  rather than transcribed.
- `//io/wake_lines` adds five log lines: `transcribing_started`,
  `utterance_unread`, `transcript`, `transcript_failed` and
  `transcript_gate`.
- `//process/aec_beams_front_end` adds `FrontEnd::finish_with` and makes
  `Pipeline::rings` public, so a consumer can read the audio buffers once
  more at the end of a run.
- The front end now reports when the playback reference (the captured copy
  of what the speaker plays) holds audio: for each block of the reference,
  its mean square and whether that is above a floor, addressed to the
  capture's stream, epoch and span. With `front_end_lines.detail = "messages"` each
  block is a `front_end_reference` line, and `front_end_started` states the
  block, the floor and the stage's lag under `reference`. A live run and its
  replay write the same reference lines.
- `//sansio/turn_ledger`, the turn ledger: the library that tracks one
  conversational turn at a time, from wake to end. It asks for the wake
  nudge, the transcription and the dispatch to the brain, takes the brain's
  replies (a chain of up to 16, each wait bounded, with a notice asked for
  after a failed publish or a reply that never came), counts what became of
  each thing it asked to be said, and ends a turn once its speech is settled
  and the playback reference has been quiet long enough, or a wait has
  passed. It then says where the reply was last audible and, when the reply
  asked to keep listening and played whole, asks to listen again. A new
  dispatch while a turn is open supersedes it. No process runs it yet.
- A turn pipeline, `//process/turn_pipeline`: a library that wires the
  whole spoken turn together — the audio front end, wake-word scoring and
  arbitration, utterance capture, the transcript gate, the turn ledger and
  the link to brenn's brain over the bus — calling each stage in a fixed
  order. It does no I/O itself: transcription, bus traffic and speech
  playback leave it as requests, and their answers come back in as inputs,
  each stamped with where in the captured audio it arrived. It keeps an
  utterance's audio until the transcriber has read it, checks at start-up
  that it retains enough audio for the endpointing settings, and reports an
  utterance it could not keep whole rather than passing on a partial one.
- A turn — one exchange of wake, utterance, transcript and reply — can now
  be recorded and replayed. `//process/turn_front_end` provides `Record`,
  which writes every message of the turn pipeline beside the continuous
  audio recording, and `replay`, which feeds a recording and its turn
  record through a fresh turn pipeline, hands each outside input back at
  the point it was taken (across a capture break too), and writes the
  replay's own record for comparison with the live one. A turn record that
  does not match its recording is refused.
- The turn's record is bounded: `//io/line_series` writes event lines as a
  series of files under a required byte budget, rolled between lines and
  pruned oldest first, and reads one run's files back in order.
- `//io/turn_lines` writes and reads back the turn record's header and
  outside inputs, and writes lines for the turn pipeline's requests and the
  turn ledger's messages.
- `//process/turn_replay`, a process that replays a recording
  `flex_assistant` made, together with its turn record (the file of the
  run's turn messages), through a fresh turn pipeline:
  `turn_replay --settings <FILE> --recording <DIR> --record-out <FILE>
  [--run <N>]`. Its settings are a live run's without `[card]`,
  `[recording]` and `[relay]`, and a test holds its example to
  `flex_assistant`'s. Given the run's own settings, the replay's turn
  record, written to a new file, matches the run's line for line. It calls
  no service and opens no device; a usage error exits 2, any other failure
  exits 1.
- `utterance_capture::Rule::hold_frames`, which says how many frames a
  caller must retain to read an utterance whole under a given endpointing
  rule.
- Spoken replies now have a volume the assistant can change. The brain
  (the language model behind the assistant) can raise or lower it with a
  `<volume/>` mark in a reply, within bounds the operator sets; each reply
  is played at the resulting volume, and every utterance sent to the brain
  reports the current volume. The logic lives in a new library,
  `//sansio/reply_volume`. Automatic volume that follows the room's noise
  is configurable but cannot yet be switched on, since nothing measures
  the room's level yet; the brain is told so.
- A new `[volume]` section, read by `//process/turn_front_end`, every key
  required: `db`, `min_db`, `max_db`, `auto`, `auto_source`, `k_ambient`,
  `ambient_ref_dbfs`, `auto_min_db` and `auto_max_db`. `auto = true` is
  refused.
- `card.playback_mixer`, an array of whole numbers, sets the reSpeaker Flex's hardware
  playback mixer (one value per `PCM` playback element, all playback
  switches on) before playback starts, and logs it as `playback_mixer_set`.
  A mixer that cannot be set fails playback with reason `mixer`. Built on a
  new library, `//io/alsa_mixer`, which finds a card's playback mixer
  elements by name, range-checks, sets and reads them back.
- The turn record gains `turn_volume_set`, `turn_volume_refused` and
  `turn_gain` lines, and `turn_say` carries the reply's volume (`db`).
  `speech_synthesised` reports the gain the clip was made at (`gain_db`)
  and how many samples it clipped (`clipped_samples`).
- `brain_codec::ContractLevels` lets a caller state whether its utterances
  carry a measured sound level; the contract given to the brain says so.
- Wake words are now decided, not only scored. When the same word is heard
  on several beams at once, `flex_capture` and `aec_beams_replay` keep the
  best-scoring detection as one wake request, say what the word means (a
  command complete in itself, or an address routed to a persona), and pass
  it to an arbiter that grants or refuses it. Every detection not acted on
  is reported with its reason (a better one was kept, too quiet, or too
  late). Turn it on with a `[deciding]` section
  (`saying_frames`, `source`) beside the wake sections; the word's
  `meaning` (`"command"`, or `"address"` with a `route`) and
  `level_floor_db` (`"none"` or decibels) are keys of its `[[word]]`. The new output
  lines are `wake_deciding_started`, `wake_request`, `wake_dropped`,
  `wake_grant` and `wake_refusal`; a live run and its replay write the same
  ones. A configuration that could hold more pending detections than the
  policy has room for is refused at start.
- `//sansio/wake_policy`, a new library: the wake policy as a stage. A
  word's policy is data (`Meaning::Command` or `Meaning::Address { route }`,
  plus an optional level floor); it turns claims into at most one
  `WakeRequest` per saying and a `Dropped` for each other claim, and rejects
  claims with a non-finite score or an invalid level. It allocates nothing
  and is in the constrained tier.
- `//sansio/wake_arbiter`, a new library: `OneSource`, the arbiter for a
  single source, which grants its own source's requests at once and refuses
  any other's. In the constrained tier.
- `//io/wake_lines` writes the five new lines; `//process/wake_scoring_front_end`
  gains the deciding settings (`DecideArgs`, `MeaningArg`).
- `//sansio/openwakeword`, a wake-word scorer: the openWakeWord chain on ONNX
  Runtime, given its three graphs as bytes and audio as 16 kHz 16-bit
  samples. It returns a score for every 1280-sample chunk once a five-chunk
  warm-up has passed, reports the warm-up, and places every score at an index
  of the caller's stream. Deciding that a score is a wake is a separate call
  given a threshold each time, with a two-second refractory after a fire. The
  three graphs are fetched from upstream's release by checksum, never
  committed, and are under CC BY-NC-SA 4.0, not this repository's licence;
  `sansio/openwakeword/README.md` has the details.
- `//process/wake_score`, a process that runs the wake-word scorer over one
  named channel of a recorded 16 kHz, 16-bit frame log, optionally at a gain
  in decibels, and prints every score, every fire at a given threshold, every
  restart at a loss or a jump, and a summary as event lines. It embeds the
  three openWakeWord graphs, so the built binary carries their licence.
- `Codec::name` in `//sansio/wire_frames`: a sample codec's name as the
  hello's JSON writes it, `s16_le` or `s32_le`.
- The XVF3800's control protocol (`//sansio/xvf3800_ctrl`): the register
  table, request framing, retry loop and payload decoders the chip on the
  reSpeaker Flex speaks over USB and I2C, behind a transport seam the caller
  implements. It does no I/O.
- The XVF3800's output routing (`//sansio/xvf_routing`): the routing register
  `AUDIO_MGR_OP_ALL` read, written and read back, and a guard that puts the
  earlier routing back, over any transport; the packing register; and what a
  routing says the Flex's first two capture channels carry, checked against
  the roles a capture was given.
- USB control of the XVF3800 (`//io/xvf3800_usb`): vendor control transfers
  on a Linux usbfs node with no USB library, the device found from sysfs, and
  a reader that cannot write.
- Routing the reSpeaker Flex (`//io/xvf_route`): the Flex's USB device behind
  a sound card, and a writer that sends one write only, twelve bytes to the
  routing register.
- Routing lines (`//io/route_lines`): the chip's routing around a capture as
  event lines, `routing_read`, `routing_written`, `routing_refused`,
  `routing_restored` and `routing_restore_failed`.
- `alsa_pcm::SYS`, the sysfs root that `usb_device_dir` resolves a card
  through outside tests.

### Changed

- Live settings for `flex_assistant` now require an `[alerts]` section with
  `repeat_after_ms` (whole milliseconds); a settings file without it is
  refused. See `process/flex_assistant/settings.example.toml`. The startup
  line `turn_pipeline_started` reports it as `alerts_repeat_after_ms`.
- For library users: `turn_front_end`'s `Live::start` and `Replies::new`
  each take an extra argument, a sender for the troubles they report.
- ALSA capture (`//io/alsa_pcm`) now yields input blocks. `Capture` opens a
  card by name, or a device by its ALSA name, at a stream's rate, format and
  channel roles, refuses a device that grants anything else, and turns the
  stream one wait and one read at a time into blocks borrowed from its buffer,
  gaps for each recovered overrun, suspend or transfer error, and a stall
  after two seconds with no audio. None of it names an `alsa` crate type. The
  byte-level capture types (`ByteCapture`, `Period`, `Read`, `Recovery`,
  `Wait`) are no longer exported.
- Library API: `RouteChannels` (`//sansio/brain_link`) and
  `ContractChannels` (`//sansio/brain_codec`) gain an `announcements`
  field, so callers building them by struct literal must set it. Speech
  being played is now owned by a turn or an announcement
  (`announcements::Owner`) rather than always a turn, across the turn
  pipeline, the turn front end and `//io/turn_lines`.
- Record lines for gain, cuts and barge-in (`turn_gain`, `cut_asked`,
  `barge_cut`, `barge_spared`, voice `turn_input`) name an announcement's
  play by `announcement` instead of `turn`. Lines for turns are unchanged
  and older records still read.
- Recordings are now capture schema 2, and a reader outside this repository
  that checks the schema will refuse new files. Schema 2 adds one record,
  `FrontEndLoss`, written just before the audio the front end did not take.
  The reader in this repository accepts schema 1 and 2 and refuses anything
  else.
- API changes that follow from this: `frame_log::capture_stream::Block` gains
  `front_end_lost`. `Recorder::block` takes a `front_end_lost` argument after
  `read_at`; a process with no front end passes `false`. The walker yields
  `Step::FrontEndLoss` before the audio it names, and ends the walk as
  corrupt (`CorruptReason::FrontEndLossMismatch`) if that audio does not
  follow. `Summary` gains `front_end_losses`, which `frame_log_summary`
  prints. A front-end loss is not a gap in the capture and does not change
  `frames_delivered`.
- `flex_capture` now requires two more settings, `recording.stream_key` and
  `recording.clock_id` (each a whole number that fits a `u32`, kept the same
  across restarts and reboots). Each recorded
  file's header states the stream and clock they name, an epoch identity
  minted at each start, and the host's boot identity; if the boot identity
  cannot be read, the capture fails before the card is opened.
- `wake_score` refuses a recording whose header states no timebase, which
  includes every recording made before this change.
- Every public interface through which audio frames or time pass now
  documents which clock its frame indices count, what it assumes of streams
  handed to it together, and what it does where frames are missing.
- `capture_stream::Recording` carries a `timebase`, written into every file's
  header, rolled files included.
- A reply's request to listen again no longer cuts short the wait that a
  wake word already opened when that wait lasts at least as long: the wake
  word's window stands, and the record says `listen_unopened` with its
  deadline.
- Record lines: `transcript_gate` has a third verdict, `notice`, with
  `failure`, for a wake whose transcription failed and which the device
  answers itself; `transcribing_started` states the gate's
  `notice_failed_wake`; `turn_answered`'s `answer` and `turn_say`'s
  `notice` each gain `untranscribed`; `listen_opened` gains
  `restored_start_frame` and `restored_end_frame` for a window given back
  after a decline.
- For library users: `transcript_gate::Figures` gains `notice_failed_wake`
  (off in `Figures::PORTED`) and `Verdict` gains `Notice`; `turn_ledger`'s
  `Notice` and `Answer` each gain `Untranscribed`, and `Ledger::decided`
  begins a turn that dispatches nothing on a notice.
  `utterance_capture::Opened` gains `restores`, `Said` gains `Unopened`,
  and `Capture` gains `declined`, which takes a `Decline`.
  `wake_lines::LISTEN_EVENTS` gains `listen_unopened`.
- For library users of `turn_front_end`: `Notices` gains `untranscribed`;
  `Services::notices` takes the `LoadedNotices` that `Notices::load` makes
  for the playback stream, and `Services::stream` is gone (the stream is
  the one the notices were loaded for). `build`, not `Settings::read`, sets
  the gate's `notice_failed_wake` from `Settings::speech`. `Spoken` gains
  `Clip`, a file's frames played as the file.
  `turn_lines::PipelineStarted` gains `notice_untranscribed` and
  `notice_untranscribed_clip`.
- An HTTP endpoint URL carrying credentials in it (`user:pass@host`) is now
  refused, without echoing the URL: `http_post::Endpoint::new` returns
  `EndpointError::Credentials`, and `transcription.url` is refused at start.
- `turn_pipeline::Pipeline::take` is now the one way to hand the pipeline an
  outside input (`turn_pipeline::Input`), with the clock reading it is
  taken at; it behaves as the separate input methods did.
- `block_relay::Consumer::finish` returns a result; a failing finish ends the
  relay as `End::Failed` with its text. A replay consumer of
  `//process/aec_beams_front_end` reports a refusal at finish this way.
- `//process/turn_front_end` now links `//io/alsa_pcm` (through
  `//io/playback_lines`), so a process built on it loads its machine's
  libasound; it opens no PCM itself.
- `flex_capture` opens its `front_end_lines.out` file before its record
  directory: if the directory is refused, an empty lines file is left
  behind, and if both are refused, the error names the lines file.
- Smaller interface changes: `line_series::LineSeries::open` takes a
  callback for each file it deletes to keep its budget;
  `playback_lines::rejected` takes `reply_playback::Rejected`;
  `aec_beams_front_end::FrontArgs` groups its fields into `pipeline` and
  `lines`;
  `reply_playback::During` carries the dying play's owner.
- `[turn_record]` in `flex_assistant`'s and `turn_replay`'s settings now
  requires `checkpoint_every_frames` and `checkpoint_budget_bytes`, each
  above zero. `flex_assistant` refuses (exit 2) a checkpoint budget below
  twice one checkpoint's size, and an interval longer than
  `recording.budget_bytes` holds. The example settings raise
  `recording.budget_bytes` from 40 MiB to 512 MiB, to hold four ten-minute
  intervals.
- `turn_replay` refuses a run that has lost its first files and holds no
  usable checkpoint, naming the recording's first surviving frame and the
  earliest usable checkpoint.
- `line_series::select` accepts a run whose first file is gone, selecting
  from the first file present (`Selected::first_seq`);
  `SelectError::MissingFirst` is removed. A gap between two present files
  is still refused. Listing a series now skips a file deleted mid-listing
  instead of failing.
- API changes for library users: `aec_beams_front_end::replay::replay_with`
  and `turn_front_end::replay` take a point to start from;
  `turn_front_end::Run` gains `resume`; `turn_front_end::Live::start` takes
  a `Checkpointer`, the first checkpoint's name and the interval;
  `line_series::Name` and `NameError` are now `frame_log`'s `KindName` and
  `NameError`, used as before.
- `//io/alsa_pcm`: `open_pcm` takes a new `nonblock` argument after the
  direction (existing callers pass `false`), and a device name containing a
  NUL byte is now rejected with `PcmError::Name` instead of panicking.
  `CaptureGranted` is renamed `StreamGranted`, since it now describes streams
  in either direction; its fields are unchanged.
- Every target is now built optimised by default (`--compilation_mode=opt`
  in the tracked `.bazelrc`): `make build`, `make test`, `make check`,
  `bazel run` and the binaries under `bazel-bin`, brenn-acoustics and the
  crate hub's crates included. Tests run without debug assertions or
  integer overflow checks. For a debug build pass `-c dbg` or
  `-c fastbuild`, or put a `build --compilation_mode=...` line in
  `.bazelrc.user`. A project that depends on these libraries keeps its own
  compilation mode.
- `//process/flex_assistant` refuses to start without `own_playback.mode`.
- The turn pipeline now refuses a `front_end.reference_block_frames` above the wake
  scorer's lag plus the beams' lag plus one (1 299 frames with four
  microphones), keeps that much more audio less one frame, and reads a
  listening window no further than the playback reference has reached.
- For library users: `wake_policy::Policy::new` and
  `utterance_capture::Rule::new` take the source's own-playback rule
  (`None` for a source that reports no playback);
  `utterance_capture::Utterance` gains `over_playback`; and
  `turn_pipeline::Config` gains `own_playback`.
- `flex_capture` now always records, and records into a directory as a series
  of files held under a byte budget instead of into one file. Its
  `[recording]` settings, `dir`, `budget_bytes`, `file_bytes`, `pod_id` and
  `build_commit`, are all required. The two sizes are whole numbers of bytes;
  a file size under 524,360 bytes, or a budget under two file sizes, is
  refused at start (exit 2). The directory must already exist, be
  writable, and not be in use by another recorder; otherwise the capture
  fails before the card is opened (`capture_failed` `destination`, exit 1).
- A recording is a series of whole frame logs named
  `<run>-<record_id>-<seq>.flog`, which sort in the order written. Every file
  of a run carries the same `record_id`, and each later file names the one
  before in its header's `rolled_from`. A file is closed before it can pass
  the file size, and the oldest recordings in the directory, earlier runs'
  included, are deleted before the next file is created, so the directory's
  recordings never sum to more than the budget. Files in the directory that
  are not named as recordings are neither counted nor touched. A file closed
  by a roll has no end of its own and reads as `unterminated`.
- Event lines: `capture_started` no longer has `path`; it gives `dir`, the
  first `file`, `budget_bytes`, `file_bytes`, and what the directory held
  before the run deleted anything (`found_files`, `found_bytes`). New lines:
  `capture_rolled` (`closed`, `closed_bytes`, `opened`, `at_frame`) at each
  new file, and `capture_pruned` (`file`, `bytes`) at each deletion; a
  deletion made before the capture starts is reported before
  `capture_started`, without a `record_id`. `capture_failed` loses the reason
  `destination_exists` and gains `roll_failed` and `prune_failed`.
- `//io/capture_recorder` records into a directory through the `SeriesDir`
  trait, with `RecordDir` as the real directory, `open_series` to open a
  series and `SeriesEvent` to report rolls and deletions. `RecordDir` lists,
  creates and deletes in the directory it locked, wherever its path leads
  later. `open_series` refuses a recording whose head would be refused
  (`SeriesError::Recording`, `capture_failed` `params`) before it lists,
  deletes or creates anything. `check_absent`,
  `create` and `DestinationError::Exists` are removed, and
  `DestinationError::Create` is renamed `DestinationError::Refused`.
- Breaking settings change: the `[relay]` section of `flex_assistant`'s and
  `flex_capture`'s settings now requires `stall_frames`, counted in capture
  frames; settings without it are refused at start. If the audio front end
  takes no audio for that long, it is given up as stalled:
  `flex_assistant` ends the run with exit status 1, while `flex_capture`
  keeps recording and exits 1 when stopped. Choose a figure well above the
  front end's longest processing call; the example settings use 160000
  (ten seconds at 16 kHz).
- Library API: `block_relay::Relay::start` takes `stall_frames` and can end
  with `End::Stalled`; `flex_card::read_queue` is renamed `read_relay` and
  returns `RelayArgs`, carried by `flex_card::Front` as `relay`.
- The front end's messages now travel in one envelope from brenn-acoustics'
  stage protocol, `brenn_stage::Addressed`, which carries stream, epoch and
  span. This changes the pipeline's `Said`, `front_end_figures`'
  `DepthMeter` and `front_end_lines`. `DepthMeter` now panics on a message
  from another epoch, as it already did for another stream. The lines'
  JSON is unchanged.
- A front-end loss record is now reported only together with the audio
  frame it names. One whose audio never follows is no longer reported or
  counted in a summary's `front_end_losses`; the walk ends `corrupt` (or
  `torn`) instead.
- `front_end_lines::Started::queue_blocks` is optional. `flex_capture` still
  always sets it, from `relay.queue_blocks`, so its line is unchanged.
- `ReplyPlayback::cut` now stops everything held of the owner named: its
  running play is cut (or evicted, if the device had taken none of it) and
  every waiting play of it is evicted, whatever else is running. It is
  refused only after the stream died, when the owner's running play may not
  be interrupted, and with the new `CutRefused::NothingHeld` when nothing of
  the owner is held. `CutRefused::NotPlaying` and `CutRefused::WrongOwner`
  are removed.
- `flex_capture` now embeds the openWakeWord models and links ONNX Runtime,
  so it needs `libonnxruntime.so.1` in its runfiles and a C++ runtime
  installed on the machine, even when run without the wake sections.
- The front end's lines file grows much faster with the wake sections
  (about 75 `wake_score` lines a second at 16 kHz) and is still not rotated
  or counted in `recording.budget_bytes`; size the disk for long runs.
- `wake_score` now refuses a `--gain-db` whose gain factor is not a finite
  positive number (for example 7000 or -7000), exiting 2, instead of
  scoring garbage.
- `wake_scoring_front_end::build` is split into building and starting: it
  takes the captured stream's key, clock and spec, and the returned `Built`
  is started later with the epoch and the lines. `aec_beams_front_end::Built`
  gains `lags`, and its `Announcement` is `Clone`.
- `aec_beams_replay` now embeds openWakeWord's three models and links ONNX
  Runtime whether or not the wake sections are given, so it starts only where
  `libonnxruntime.so.1` is found through its runfiles and a C++ runtime is
  installed. Without the wake sections it replays exactly as before.
- `aec_beams_pipeline::Pipeline`'s `epoch_began`, `block`, `gap` and
  `not_taken` take a `Tap`, shown the four rings wherever frames were
  written; a closure taking what the pipeline says still is one.
- `openwakeword::WakeDetected` gains `heard`, the span of audio the firing
  score read, clipped at the stream's anchor; the library gains
  `WAKE_HEARD_SAMPLES`, that span's full length of 31 840 frames.
- `aec_beams_front_end::FrontEnd::lines_failed` is public.
- `flex_assistant`, `flex_capture` and `aec_beams_replay` read their
  settings from a TOML file given with `--settings <FILE>`, and no longer
  take the card's, the recording's, the relay's, the front end's, the wake
  scoring's or the turn's flags. Each section of the file is one of those
  groups; a word is one `[[word]]` table and a route one `[[route]]`.
  Every key is required unless stated optional, nothing has a default, and
  a section, key or kind of value a process does not read is refused before
  anything is opened (exit 2), naming the key. The keys are listed in the
  README under **Running the assistant**, and each of the three processes
  carries a commented example, `process/<name>/settings.example.toml`.
  `flex_capture` keeps its own flags (`--play`, `--say` and theirs) and
  `aec_beams_replay` its `--run` and the recording's paths.
- New libraries: `//sansio/settings` parses a statement and reads each
  section's keys into values with a refusal that names the key, refusing
  every key and section nobody read; `//io/settings_file` reads one from a
  file.
- A word is now scored by the head its `name` selects in `flex_assistant`,
  `flex_capture` and `aec_beams_replay`. Before, every word was scored by
  `hey_jarvis` whatever its name. A name that is no pinned head (`alexa`,
  `hey_jarvis`, `hey_mycroft`) makes the process exit with status 2, naming
  `word[<i>].name`. `[listening]` is refused only where no word is an
  address, and `channel` is refused on an address word.
- The `turn_pipeline_started` record line states `words` and `routes`, each
  a list of its tables' keys, in place of the single-word fields
  `wake_word`, `wake_threshold`, `wake_meaning`, `wake_level_floor_db`,
  `wake_phrase` and the `route_` fields. A chunk's `wake_score` lines are one
  per word, in word order, each word's fire directly after its score.
- API: `//sansio/openwakeword` scores one head or more over one shared front.
  `OwwGraphs::wake_heads` replaces `wake_head`, and no heads is refused
  (`OwwError::NoHeads`); each chunk emits one `Message<HeadScore>` per head,
  and nothing if any head fails. `OwwStream::new` takes the head count
  (`Default` is gone, a mismatch is `OwwError::Heads`), `OwwStream::arm`
  takes the head, and the refractory period is per head. A head answering
  with other than one value now fails instead of being read at its first.
- API: `wake_scoring_pipeline::ScoringError::Words` is replaced by
  `NoWords`, `DuplicateWord` (with the index of the second statement) and
  `Heads`. Pending-claim limits are counted once per word on each beam, and
  their refusals say the word count (`turn_pipeline::BuildError::Pending`
  gains `words`).
- API: `brain_link::Routes::new` takes the command words and their channels
  beside the routes, refusing an empty or doubled word, a malformed channel
  and a channel a route uses; `Purpose::route` is `None` for a command. The
  turn pipeline refuses a command word with no channel and a channel for a
  word that is no command.
- API: `wake_scoring_front_end::WakeArgs` holds a list of `WordArgs` (name,
  threshold, meaning, floor, phrase); `DecideArgs` keeps only
  `saying_frames` and `source`; `MeaningArg::Command` carries its channel;
  `read` returns the `WakeConfig` and `WakeRead` is gone.
  `turn_front_end::Settings` holds `routes`, and `TurnArgs::wake_phrase` is
  gone.
- The speech scorer, `//sansio/silero_vad`, now follows brenn-acoustics'
  stage protocol (the `brenn_stage` crate). Code that calls it must be
  updated: `push` gives way to `score`, which reads a span of a one-channel
  frame source and emits one speech probability per 512-frame chunk, stamped
  with its stream and the chunk's span. Out-of-order spans, a source missing
  the span or one with the wrong channel count are refused, and an inference
  failure stops the stream until `reset`. The stage's lag (511 frames) and
  context (5 chunks) are published as `SILERO_TIMING`, and the committed
  graph as `GRAPH`.
- Breaking: the wake-word scorer, `//sansio/openwakeword`, reports a span it
  refuses as the stage protocol's error. `OwwError::NotContinuous` and
  `OwwError::NotHeld` are replaced by one variant, `OwwError::Span(SpanError)`,
  carrying the same values; its message is the stage protocol's, with spans
  written `[start, end)`.
- The wake-word scorer, `//sansio/openwakeword`, now follows brenn-acoustics'
  stage protocol (the `brenn_stage` crate), the shared convention for audio
  processing steps. Code that calls the scorer must be updated: it now reads
  spans of a one-channel frame source and emits one message per chunk, either
  a warm-up or a score, stamped with its stream and its place in it, in place
  of `push` and its report types. Out-of-order spans, a source missing the
  span or one with the wrong channel count are refused, and an inference
  failure stops the stream until `reset`. The stage's lag (1279 frames) and
  context (25 chunks) are published as `OWW_TIMING`.
- The `wake_score` process is rebuilt on the same protocol; its command line,
  output and exit statuses are unchanged.
- `flex_capture`'s `--play-at` starts may now be closer together than the
  file is long: a start reached while a play runs waits its turn (up to two
  may wait; a third is `playback_rejected`). A stop ends the running play
  and evicts the waiting ones, each reported as `playback_evicted`.
- `playback_started` now carries `source`, either `file` (with `path` and
  `file_channels` as before) or `speech` (with `text`).
- API changes for library users: `audio_output::Play` is generic over
  what holds its frames (`Play<&'a [i16]>` replaces `Play<'a>`; an owned
  `Arc<[i16]>` also works). `playback_lines::started` takes a `Source`, and
  play numbers are `u64`. `Failure` and `FailureKind` moved to
  `//sansio/source_failure` (still re-exported from `//sansio/transcript`),
  as did `refusal` (from `//sansio/openai_transcription`). `Budgets` moved
  to `//io/http_post` (re-exported from `//io/http_transcriber`), and
  `http_transcriber::BuildError` is now `Endpoint`, wrapping
  `http_post::EndpointError`, or `Form`.
- The front end takes two more required settings,
  `front_end.reference_block_frames` (the block, in frames, over which the
  reference's level is said; at least 1) and `front_end.reference_floor`
  (the mean square, finite and not negative, above which a block is
  active). Neither has a default.
- `serde_json` is built with `float_roundtrip`, so a float in an event line
  reads back to the last bit.
- `//process/aec_beams_front_end` and `//process/wake_scoring_front_end`
  each export `said_line`, which writes one message of their pipeline as its
  line, without figures or deciding.
- `//io/front_end_lines` exports `DISCONTINUITY_EVENT`, the name of the
  discontinuity line's event.
- `//io/brain_lines` exports `ReplyFields`, a reply as `brenn_reply` states
  it, and `FactsFields`, `EndFields` and `GapFields`, an attachment's facts,
  its end and a subscription's gap as the `brenn_*` lines state them, the
  last three read back too, for any line that states one.
- `//io/wake_lines` exports `UtteranceFields` and `DirectionLine`, an
  utterance and a direction as the `utterance` line states them.
- `//io/event_lines` exports `epoch_text` and `parse_epoch_id`, an epoch's
  identity as a line's `epoch_id` states it, written and read back.
- `//sansio/frame_log` exports `is_record_id` and `RECORD_ID_DIGITS`, and
  `SeriesName::stem` and `SeriesName::parse_stem`, the part of a
  recording's file name a series beside it shares.
- A consumer of `//process/aec_beams_front_end`'s `replay_with` answers
  `Replayed::finish_refused`. A refusal it gives there, where the walk
  reached the recording's end, ends the replay `refused`, and the replay is
  not whole.
- A consumer of `replay_with` answers `Replayed::refuser`, what its
  refusals are stated as coming from. A refusal in `replay_ended`'s detail,
  part-way or at the consumer's finish, reads as that, " refused: " and its
  text. The front end's replays still read "the front end refused: ".
- A turn record whose header carries a `turn_tag` longer than the turn
  ledger accepts (8 bytes) is now refused both when written and when read.
- Replaying a turn record whose sample rate differs from its recording's
  now reports the replay as not started (`NotStarted`) rather than
  unbuildable, with the same message.
- Library additions for replay callers: the recorded stream a replay
  presents (`aec_beams_front_end::replay::Recorded`) now carries the pod
  name and the capture period the recording states; `frame_log::Selection::run`
  gives the run and record a selection of files belongs to;
  `turn_lines::RECORD_KIND` names the kind turn records are filed under;
  `turn_ledger::is_tag` checks a ledger tag's shape.
- `flex_assistant` now requires `card.playback_mixer` and sets the card's
  playback mixer at start. The mixer is not restored on exit.
  (`flex_capture` accepts the key optionally.)
- The fixed reply gain is removed in favour of the `[volume]` settings;
  `turn_pipeline_started` now lists the nine volume settings in place of
  `reply_gain_db`.
- API changes for library users: `brain_codec::ContractVolume::new` takes
  a `ContractLevels` as its last argument; `turn_ledger::Said::Say` carries
  the reply's `db` and `Ledger::decided` takes the reported volume state;
  `turn_pipeline::Config` takes a volume state; `flex_card::CardArgs` gains
  `playback_mixer`.
- Breaking: `wake_scoring_front_end::build` takes a `&WakeConfig`, the wake
  settings with the deciding settings behind them, in place of `&WakeArgs`; a
  `WakeConfig` with `deciding: None` builds what it built before.
- `//process/flex_capture` now captures only from a reSpeaker Flex on its
  six-channel USB image (`2886:0022`), and needs its account to be able to
  open that device's USB node, `/dev/bus/usb/<bus>/<address>`, read-write.
  With the capture's device open and not started it reads the chip's routing
  and reports it as `routing_read`, then checks the roles of channels 0 and 1
  against it; the roles of channels 2 to 5 are taken as given. A card that is
  not the Flex, a node that will not open, a read that fails, roles that
  cannot be checked or disagree with the routing, and a routing write that
  does not take each end the process with one `routing_refused` line and exit
  status 1, before anything is captured.
- `//process/flex_capture` takes an optional `card.op_all`, an array
  of twelve bytes: a routing to write to the chip for the capture, for
  example `[12, 0, 1, 0, 1, 2, 7, 3, 1, 1, 1, 3]` to put the playback reference on channel
  0. The roles are checked against it before it is written; the write is read
  back (`routing_written`), and after the capture the routing found at start
  is put back (`routing_restored`, or `routing_restore_failed` and exit
  status 1). A routing that was not put back is also told on stderr. The
  write is volatile: a power cycle returns the board to its stored routing.
- `//process/flex_capture` and `//io/stop_signal`: SIGHUP now stops the
  capture as SIGINT and SIGTERM do, so a run whose terminal goes away puts
  the routing back. A SIGHUP ignored at start, as under `nohup`, stays
  ignored.

### Removed

- `turn_pipeline::Pipeline`'s seven per-input methods (`transcript`,
  `bus_event`, `bus_ended`, `subscribed`, `published`, `voice`, `time`) are
  no longer public; use `Pipeline::take`.
- `aec_beams_front_end::replay::Replayed::finish_refused`; a refusal at
  finish is now the error of `Consumer::finish`.
- `playback_lines::started`, `underrun`, `ended`, `evicted` and the
  `EndReason`, `EvictReason` and `RejectReason` enums are no longer public;
  `playback_lines::event` writes each from the queue's own event.
- `utterance_capture::Endpointer::close`, which nothing called; a caller
  states a discontinuity with `Endpointer::reset`, which stays.

### Fixed

- The build fetches ONNX Runtime again. The GitHub release archive it was
  pinned to is gone, so a fresh checkout could not build anything that links
  ONNX Runtime. It now takes the same 1.24.2 linux x86_64 library, byte for
  byte, from the `com.microsoft.onnxruntime:onnxruntime` jar on Maven
  Central, by checksum.
- `flex_assistant` now exits 0 rather than 1 when told to stop while still
  making its first connection to the bus.
