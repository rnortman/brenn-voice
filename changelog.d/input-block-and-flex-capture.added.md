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
