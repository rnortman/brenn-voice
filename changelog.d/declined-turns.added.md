- `flex_assistant` can now answer a wake word whose command could not be
  transcribed. Under `[speech]`, set `notice_untranscribed` to a text the
  speech service says, or `notice_untranscribed_clip` to a WAV file that is
  read at start and played as it is (at most one of the two). With either
  set, such a wake gets that answer and nothing is sent to the assistant;
  with neither, it is ignored as before. A clip that cannot be read stops
  the assistant at start, naming the file. `turn_pipeline_started` in the
  record states both keys.
- When the assistant declines what it heard (transcribed as nothing, too
  unsure, or a failed transcription with no notice to say), it goes back
  to listening: the wait for a command after a wake word, or the listen
  window a reply opened, is given back until the deadline it already had.
  Speech said while the transcriber was working is heard in full.
