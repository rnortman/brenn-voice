- Replays can now score the wake word on every beam and on one captured
  microphone. Give `aec_beams_replay` the four wake flags (`--wake-word`,
  `--wake-threshold`, `--wake-gain-db`, `--wake-mic`) and it writes, among
  the front end's lines, the scoring configuration, each chunk's score, a
  wake claim for each beam that fires, a crossing when the reference
  microphone passes the threshold (it never claims), clipping under the gain,
  and a reset at every loss, break or new epoch. Every line carries its
  stream, epoch and span.
- `//process/wake_scoring_pipeline`: `Scoring`, the glue that runs
  openWakeWord scorers over the beams and one microphone, reusable by a live
  process. `//process/wake_scoring_front_end` carries the four wake flags and
  `WakeFrontEnd`, the front end with scoring inside each call.
- `//sansio/wake_claim`: `WakeClaim`, one scorer's claim that a word was heard
  on one channel: score, the channel's level over the claim's span, its
  direction (`Direction`) and where the word ends. Plain data, in the
  constrained tier.
- `//io/wake_lines`: the wake scoring's event lines, `wake_scoring_started`,
  `wake_score`, `wake_claim`, `wake_crossing`, `wake_clipped` and
  `wake_reset`.
- `aec_beams_front_end::Follow`, `FrontEnd::handed_with` and
  `replay::replay_with`: run any consumer behind the front end, live or in a
  replay, shown its rings and told what it says.
- `audio_input::f32_to_s16`: converts full-scale samples back to S16 at a
  gain, rounded and saturated, counting saturated samples; at a gain of 1 the
  exact inverse of the block conversion.
- `event_lines::AddressLine`: a frame address flattened into a line's
  `stream_key`, `epoch_id`, `start_frame` and `end_frame` fields.
