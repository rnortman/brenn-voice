- The cut-off no longer depends on how fast the speech-to-text service
  answers. Earlier builds ended an utterance at a pause of about a quarter
  second plus the service's answer time; now the utterance ends only when
  the configured `end_silence_frames` of silence has passed, and a
  transcript that arrived earlier is held until then.
- Recordings made by earlier builds carry saved settings without
  `listening.end_silence_frames`; `turn_replay` refuses them unless given
  `--set listening.end_silence_frames=<n>`.
- Checkpoints written by earlier builds are refused.
