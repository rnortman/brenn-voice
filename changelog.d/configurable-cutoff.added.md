- How long a person may stay silent before their utterance is cut is now a
  setting, and a required one: `end_silence_frames` in the `[listening]`
  section, counted in frames of the captured stream from the end of their
  speech. It must be above 4096 (0.256 s at 16 kHz); 19968 (1.248 s) keeps
  the cut-off of earlier builds; the example settings use 12000 (0.75 s). A
  settings file with a `[listening]` section but no `end_silence_frames` is
  refused at start-up with an error naming the key. The `turn_pipeline_started` record reports the value as
  `listen_end_silence_frames`.
