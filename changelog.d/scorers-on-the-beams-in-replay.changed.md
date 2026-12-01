- `aec_beams_replay` now embeds openWakeWord's three models and links ONNX
  Runtime whether or not the wake flags are given, so it starts only where
  `libonnxruntime.so.1` is found through its runfiles and a C++ runtime is
  installed. Without the wake flags it replays exactly as before; the flags
  are all or none.
- `aec_beams_pipeline::Pipeline`'s `epoch_began`, `block`, `gap` and
  `not_taken` take a `Tap`, shown the four rings wherever frames were
  written; a closure taking what the pipeline says still is one.
- `openwakeword::WakeDetected` gains `heard`, the span of audio the firing
  score read, clipped at the stream's anchor; the library gains
  `WAKE_HEARD_SAMPLES`, that span's full length of 31 840 frames.
- `aec_beams_front_end::FrontEnd::lines_failed` is public.
