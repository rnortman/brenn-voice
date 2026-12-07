- `brain_probe --say` (the probe that speaks one turn to the brain and waits
  for its answer) now succeeds only on a reply to its own `--turn`. Replies
  the server replays on subscribing, or replies to other turns, no longer end
  the wait; they are still printed, and if the wait times out the error names
  the turn and counts what was skipped, by reason.
