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
