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
