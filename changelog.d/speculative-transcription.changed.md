- An utterance's transcript is now asked for as soon as its speech ends,
  without waiting the second or so the device listens for more speech. If
  the person speaks again within that wait, the request is dropped: one not
  yet sent to the speech-to-text service is never sent, and the answer to
  one already sent is ignored. A transcript that arrives while the device is
  still waiting ends the wait there and is acted on at once, so a reply
  starts up to about a second sooner.
- A pause in speech longer than about a quarter of a second plus the time
  the speech-to-text service takes to answer now ends the utterance: about
  0.56 s with a service that answers in 0.3 s. Before, only a pause of about
  1.25 s did.
- The turn record drops `turn_transcribe` and gains `transcript_ask`,
  `transcript_forgone`, `transcript_unanswered`, `transcript_stale`,
  `transcript_in_hand`, `transcript_ready` and `transcribe_forgo_asked`.
  `transcribe_asked` now comes before the utterance is settled, and
  `turn_utterance_unread` no longer has the reason `epoch_ended`.
- Checkpoints written by earlier builds are refused.
