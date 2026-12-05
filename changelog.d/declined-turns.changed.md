- A reply's request to listen again no longer cuts short the wait that a
  wake word already opened when that wait lasts at least as long: the wake
  word's window stands, and the record says `listen_unopened` with its
  deadline.
- Record lines: `transcript_gate` has a third verdict, `notice`, with
  `failure`, for a wake whose transcription failed and which the device
  answers itself; `transcribing_started` states the gate's
  `notice_failed_wake`; `turn_answered`'s `answer` and `turn_say`'s
  `notice` each gain `untranscribed`; `listen_opened` gains
  `restored_start_frame` and `restored_end_frame` for a window given back
  after a decline.
- For library users: `transcript_gate::Figures` gains `notice_failed_wake`
  (off in `Figures::PORTED`) and `Verdict` gains `Notice`; `turn_ledger`'s
  `Notice` and `Answer` each gain `Untranscribed`, and `Ledger::decided`
  begins a turn that dispatches nothing on a notice.
  `utterance_capture::Opened` gains `restores`, `Said` gains `Unopened`,
  and `Capture` gains `declined`, which takes a `Decline`.
  `wake_lines::LISTEN_EVENTS` gains `listen_unopened`.
- For library users of `turn_front_end`: `Notices` gains `untranscribed`;
  `Services::notices` takes the `LoadedNotices` that `Notices::load` makes
  for the playback stream, and `Services::stream` is gone (the stream is
  the one the notices were loaded for). `build`, not `Settings::read`, sets
  the gate's `notice_failed_wake` from `Settings::speech`. `Spoken` gains
  `Clip`, a file's frames played as the file.
  `turn_lines::PipelineStarted` gains `notice_untranscribed` and
  `notice_untranscribed_clip`.
