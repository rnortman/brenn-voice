- Breaking: wake word models are now read from files at start instead of
  being compiled into the binaries. Each `[[word]]` in the settings of
  `flex_assistant`, `flex_capture`, `aec_beams_replay` and `turn_replay`
  needs a new `model` key, the path of the word's openWakeWord head (an
  ONNX file); `name` now only labels the word's output lines. A missing or
  empty `model`, an unreadable file, or a head that is refused stops the
  process at start with exit status 1, naming `word[<i>].model` and the
  path. Existing settings files must add `model` to every word.
- Breaking: `wake_score` takes its head as `--head <FILE>`; `--word <NAME>`
  is gone.
- A wake head with the wrong shape (one that does not take a `[1, 16, 96]`
  window and return one value) is now refused when the models load, as
  `OwwError::HeadShape`, rather than failing on the first audio it scores.
- `flex_assistant`'s `turn_pipeline_started` line now states each word's
  `model` path and `model_sha256`. Recordings do not record which head
  scored them, and a file can change between a run and its replay, so keep
  that line beside a recording to know which head it used.
- `//sansio/openwakeword_graphs` now holds only openWakeWord's front (its
  two shared graphs); `PINNED`, `HEADS`, `head`, `GraphsError` and `models`
  are removed.
