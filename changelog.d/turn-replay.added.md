- `//process/turn_replay`, a process that replays a recording
  `flex_assistant` made, together with its turn record (the file of the
  run's turn messages), through a fresh turn pipeline:
  `turn_replay --settings <FILE> --recording <DIR> --record-out <FILE>
  [--run <N>]`. Its settings are a live run's without `[card]`,
  `[recording]` and `[relay]`, and a test holds its example to
  `flex_assistant`'s. Given the run's own settings, the replay's turn
  record, written to a new file, matches the run's line for line. It calls
  no service and opens no device; a usage error exits 2, any other failure
  exits 1.
