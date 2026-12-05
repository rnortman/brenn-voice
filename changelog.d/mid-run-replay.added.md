- A recorded turn can now be replayed from partway through a run, not only
  from its start. The assistant keeps its recording under a byte budget by
  deleting the oldest files, so a long run used to have no replayable turn.
  Now `flex_assistant` saves its turn pipeline's whole state (a
  *checkpoint*) every `turn_record.checkpoint_every_frames`, to
  `<run>-<record_id>-<seq>.turn.state` beside the turn record, kept under
  `turn_record.checkpoint_budget_bytes`, and marks the place in the record
  with a `turn_checkpoint` line. `turn_replay` starts from the earliest
  checkpoint the surviving files still hold, or with
  `--from-frame <INDEX>` from the latest usable one at or before that frame.
  From there the replay's record matches the live run's line for line.
  A checkpoint is mostly the retained audio, and the assistant keeps a
  second copy of it in memory to save from.
- Stage states can be saved to bytes and restored, under brenn-acoustics'
  `brenn_stage::saved` rules, and a restored state carries on exactly as
  the saved one would have: the constrained-tier states (`frame_retention`,
  `own_playback`, `wake_policy`, `utterance_capture`), `barge`,
  `announcements`, `reply_volume`, `brain_link`, `turn_ledger`, the
  `openwakeword` and `silero_vad` scorers (their windows and recurrent
  state, not their models), and the three pipelines whole. A restore
  refuses state that does not fit the pipeline it is put into, naming the
  part.
- `//io/state_series`, a new I/O library that keeps saved states as files
  beside a recording, under a byte budget that deletes the oldest first,
  and reads one run's back.
- Smaller additions supporting the above: `turn_lines` writes and reads the
  checkpoint lines; `frame_log_file::first_frame` gives the first frame a
  recording's surviving files hold; `frame_log::capture_stream::KindName`
  names a file kept beside a recording;
  `turn_front_end::checkpoints` and `turn_front_end::start_of` list a
  record's checkpoints and choose where a replay starts.
