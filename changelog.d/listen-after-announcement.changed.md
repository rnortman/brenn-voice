- **Settings change required:** the `[turn]` section must now set
  `listen_wait_frames`, how long (in captured frames) a follow-up listening
  window waits for the person to start speaking. It used to be fixed at
  128000 frames (8 s at 16 kHz); a settings file without it is refused at
  start-up, naming the missing key. The example settings files show it.
- Saved turn-pipeline checkpoints from earlier builds are refused.
- A route whose announcements channel cannot be used for listening is now
  refused when the turn pipeline is built, rather than later.
- The record's `turn_unplaced` line now says whose listen request it was:
  `turn` or `announcement`.
- The guidance sent to the assistant now says that `<listen/>` works in an
  announcement, and when the device will not listen after one.
