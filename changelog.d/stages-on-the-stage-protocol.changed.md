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
