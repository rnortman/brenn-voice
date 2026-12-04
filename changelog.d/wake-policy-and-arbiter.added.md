- Wake words are now decided, not only scored. When the same word is heard
  on several beams at once, `flex_capture` and `aec_beams_replay` keep the
  best-scoring detection as one wake request, say what the word means (a
  command complete in itself, or an address routed to a persona), and pass
  it to an arbiter that grants or refuses it. Every detection not acted on
  is reported with its reason (a better one was kept, too quiet, or too
  late). Turn it on with a `[deciding]` section
  (`saying_frames`, `source`) beside the wake sections; the word's
  `meaning` (`"command"`, or `"address"` with a `route`) and
  `level_floor_db` (`"none"` or decibels) are keys of its `[[word]]`. The new output
  lines are `wake_deciding_started`, `wake_request`, `wake_dropped`,
  `wake_grant` and `wake_refusal`; a live run and its replay write the same
  ones. A configuration that could hold more pending detections than the
  policy has room for is refused at start.
- `//sansio/wake_policy`, a new library: the wake policy as a stage. A
  word's policy is data (`Meaning::Command` or `Meaning::Address { route }`,
  plus an optional level floor); it turns claims into at most one
  `WakeRequest` per saying and a `Dropped` for each other claim, and rejects
  claims with a non-finite score or an invalid level. It allocates nothing
  and is in the constrained tier.
- `//sansio/wake_arbiter`, a new library: `OneSource`, the arbiter for a
  single source, which grants its own source's requests at once and refuses
  any other's. In the constrained tier.
- `//io/wake_lines` writes the five new lines; `//process/wake_scoring_front_end`
  gains the deciding settings (`DecideArgs`, `MeaningArg`).
