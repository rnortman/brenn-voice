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
