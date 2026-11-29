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
