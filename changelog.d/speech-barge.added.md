- Barge-in by speech (interrupting the assistant by talking): with `own_playback.speech = "cut"`, a person who talks
  over a turn's reply cuts it without the wake word. What they said is
  captured from just before they started, transcribed, and sent to the
  assistant as the next turn, with `interrupted` saying how much of the reply
  was heard. Speech over an announcement cuts nothing; the wake word still
  cuts either. The rule is not yet measured on the reSpeaker Flex and may
  cut a reply on the device's own voice; it is off unless chosen.
- `own_playback.speech_threshold` and `own_playback.speech_sustain_frames`
  set the rule's speech probability and how long speech must run over the
  reply before it cuts, so it can be tuned by replaying a recording.
- The assistant can choose per reply with `<barge speech="cut"/>` or
  `<barge speech="off"/>`: the mark governs the reply that carries it,
  continuation messages included, and no other. A reply with no mark gets
  the setting. Under `mode = "mute"` a mark asking for `cut` is refused.
- Every utterance sent to the assistant carries `via`: `wake`, `listen` or
  `barge`, what opened the window it was heard in.
- The record gains `barge_mark_set` and `barge_mark_refused`, and a speech
  cut's `barge_cut` line, with the channel and route it was heard on. The
  speech probabilities scored over a reply are written under the
  `everything` detail.
