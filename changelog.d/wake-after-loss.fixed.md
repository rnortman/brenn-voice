- A command said after a wake word that ended within a second and a half of a
  gap in the capture, or of the first audio the turn pipeline was handed of a
  capture already counting, is now transcribed and answered. Earlier builds
  dropped it, writing `turn_utterance_unread` with `before_floor`.
- A window opened by speech that cut a reply, or by a listen request, soon
  after a break in the capture now starts at the first frame after the break,
  and what is said in it is transcribed. Earlier builds dropped it, writing
  `turn_utterance_unread` with `before_floor`.
- A replay that transcribes (`aec_beams_replay` with `[transcription]`) no
  longer writes `utterance_unread` for a window opened soon after a gap.
- A recording made by an earlier build that holds a window opened soon after
  a gap no longer replays to the lines its run wrote. Where that build dropped
  the command, this build hands it to be transcribed, and the run's turn
  record holds no transcript for it; a `turn_replay` of the recording may not
  run through whole.
