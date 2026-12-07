- **Settings change required:** the `[own_playback]` section must now set
  `speech` (`"off"` or `"cut"`), `speech_threshold` and
  `speech_sustain_frames`. A settings file without them is refused at
  start-up, naming the first missing key; `"off"`, `0.6` and `4096` keep
  today's behaviour. `"cut"` is refused under `mode = "mute"`, and a
  threshold or length below utterance capture's onset threshold or onset
  length is refused, naming its key. The example settings files show all three.
- Saved turn-pipeline checkpoints from earlier builds are refused.
- The record's `barge_cut` and `barge_spared` lines gain `by`: `wake` for a
  wake word's, `speech` for a run of speech's. A line with no `by`, from an
  earlier build, is a wake word's.
- `turn_pipeline_started` states the three new settings.
- The guidance sent to the assistant gains a section on talking over a
  reply, the `<barge/>` marker and what the device is configured with, and
  its account of an utterance's fields gains `via`.
