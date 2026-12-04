- `flex_assistant`, `flex_capture` and `aec_beams_replay` read their
  settings from a TOML file given with `--settings <FILE>`, and no longer
  take the card's, the recording's, the relay's, the front end's, the wake
  scoring's or the turn's flags. Each section of the file is one of those
  groups; a word is one `[[word]]` table and a route one `[[route]]`.
  Every key is required unless stated optional, nothing has a default, and
  a section, key or kind of value a process does not read is refused before
  anything is opened (exit 2), naming the key. The keys are listed in the
  README under **Running the assistant**, and each of the three processes
  carries a commented example, `process/<name>/settings.example.toml`.
  `flex_capture` keeps its own flags (`--play`, `--say` and theirs) and
  `aec_beams_replay` its `--run` and the recording's paths.
- New libraries: `//sansio/settings` parses a statement and reads each
  section's keys into values with a refusal that names the key, refusing
  every key and section nobody read; `//io/settings_file` reads one from a
  file.
