- An utterance's transcript is now asked for as soon as its speech ends,
  without waiting the second or so the device listens for more speech. If
  the person speaks again within that wait, the request is dropped: one not
  yet sent to the speech-to-text service is never sent, and the answer to
  one already sent is ignored. A transcript that arrives while the device is
  still waiting is held and acted on when the wait ends, so a reply starts
  sooner by the time the service took to answer.
- The turn record drops `turn_transcribe` and gains `transcript_ask`,
  `transcript_forgone`, `transcript_unanswered`, `transcript_stale`,
  `transcript_in_hand`, `transcript_dropped`, `transcript_ready` and
  `transcribe_forgo_asked`. `transcribe_asked` now comes before the
  utterance is settled, and `turn_utterance_unread` no longer has the reason
  `epoch_ended`.
- Checkpoints written by earlier builds are refused.
