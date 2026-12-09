- `flex_assistant` alerts, once a run, stdout that can no longer be written
  (kind `stdout`), a reply that underran (`playback`), a checkpoint not
  written (`checkpoint`, a checkpoint the pipeline's finish failed to write
  among them) and the chip's state not read or cut short at the start
  (`chip_state`); and, under one hold-down of kind `brain`, a publish to the
  brain that failed, a subscription refused, unavailable or dropped, and a
  channel the bus named that no route holds. Each was a line on stdout or in
  the turn record alone.
- API: `//sansio/alert_policy`'s `Trouble` gains `LinesLost`,
  `PlaybackUnderrun`, `CheckpointFailed`, `ChipStateNotRead`, `BrainPublish`
  (with `Published`, what the publish was), `BrainSubscription` and
  `BrainUnknownChannel`; `Kind` gains `Brain`, `Stdout`, `Playback`,
  `Checkpoint` and `ChipState`.
- API: `//process/flex_card`'s `Opening` gains `device_state`, and
  `state_not_read` states what of a device's state read failed.
