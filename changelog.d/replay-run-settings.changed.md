- `turn_replay --settings` is now optional and accepts a live settings file
  as it stands: its `[card]`, `[recording]` and `[relay]` sections are ignored
  rather than refused, so they no longer need deleting first.
  `process/turn_replay/settings.example.toml` is removed;
  `process/flex_assistant/settings.example.toml` is the one example.
