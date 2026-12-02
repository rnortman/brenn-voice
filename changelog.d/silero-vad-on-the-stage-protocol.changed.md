- The speech scorer, `//sansio/silero_vad`, now follows brenn-acoustics'
  stage protocol (the `brenn_stage` crate). Code that calls it must be
  updated: `push` gives way to `score`, which reads a span of a one-channel
  frame source and emits one speech probability per 512-frame chunk, stamped
  with its stream and the chunk's span. Out-of-order spans, a source missing
  the span or one with the wrong channel count are refused, and an inference
  failure stops the stream until `reset`. The stage's lag (511 frames) and
  context (5 chunks) are published as `SILERO_TIMING`, and the committed
  graph as `GRAPH`.
