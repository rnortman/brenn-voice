- A recording states the wake heads (the per-word wake-word models) that
  scored it. `flex_assistant` and
  `flex_capture` save beside every run's recording, as
  `<run>-<record_id>-0000000000.heads.json` in `recording.dir`, each wake
  word's name, its head's `model` as the settings wrote it, the absolute path
  the head was read from, and the SHA-256 of the head's bytes the run scored
  with. A `flex_capture` run without the wake sections saves an empty list.
  The file lives as long as a recording file of its run; a run that cannot
  save it does not start.
- `turn_replay --unchecked-heads` and `aec_beams_replay --unchecked-heads`
  replay with the heads the settings name without checking them against the
  heads file.
- New libraries: `//io/run_file`, which keeps one whole file of a run beside
  its recording, and `//io/run_heads`, which saves, loads and compares the
  heads file. Switches, flags that take no value (`scan_switches`,
  `Slots::switch`), in `//sansio/flag_words`.
