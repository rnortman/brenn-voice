- `[turn_record]` in `flex_assistant`'s and `turn_replay`'s settings now
  requires `checkpoint_every_frames` and `checkpoint_budget_bytes`, each
  above zero. `flex_assistant` refuses (exit 2) a checkpoint budget below
  twice one checkpoint's size, and an interval longer than
  `recording.budget_bytes` holds. The example settings raise
  `recording.budget_bytes` from 40 MiB to 512 MiB, to hold four ten-minute
  intervals.
- `turn_replay` refuses a run that has lost its first files and holds no
  usable checkpoint, naming the recording's first surviving frame and the
  earliest usable checkpoint.
- `line_series::select` accepts a run whose first file is gone, selecting
  from the first file present (`Selected::first_seq`);
  `SelectError::MissingFirst` is removed. A gap between two present files
  is still refused. Listing a series now skips a file deleted mid-listing
  instead of failing.
- API changes for library users: `aec_beams_front_end::replay::replay_with`
  and `turn_front_end::replay` take a point to start from;
  `turn_front_end::Run` gains `resume`; `turn_front_end::Live::start` takes
  a `Checkpointer`, the first checkpoint's name and the interval;
  `line_series::Name` and `NameError` are now `frame_log`'s `KindName` and
  `NameError`, used as before.
