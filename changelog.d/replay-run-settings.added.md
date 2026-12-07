- A replay now runs under the settings its run was recorded with.
  `flex_assistant` saves a copy of the settings file it was given beside its
  recording, as `<run>-<record_id>-0000000000.settings.toml` in
  `recording.dir`; a run that cannot save it does not start. `turn_replay`
  given no `--settings` finds that copy and replays under it.
- `turn_replay --set <KEY>=<VALUE>`, any number of times, overrides one
  setting on top of the run's saved copy or the file given, for tuning a few
  keys without restating the whole file. A key is written `section.key` or
  `section[index].key`, the value as one TOML value, and is checked as a key
  in the file would be.
- A new library, `//io/run_settings`, saves a run's settings beside its
  recording, finds them again by run and record id, and deletes the copy once
  no recording file of its run is left.
- Library additions behind the above: `Statement::set_aside`,
  `Statement::set` and `section_of` in `//sansio/settings`;
  `write_whole` and `remove_temporaries` in `//io/state_series`; repeatable
  flags (`scan_with`, `Slots::many`) in `//sansio/flag_words`; and
  `load_with_text` in `//io/settings_file`.
