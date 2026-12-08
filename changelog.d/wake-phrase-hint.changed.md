- Speech-to-text hints now follow the wake word. An utterance opened by a
  wake word is sent to transcription with that word's configured `phrase`
  as its hint, and only such an utterance: listen windows, barges and
  follow-ups get no hint, and neither does an utterance where a second
  configured wake word also fired close to the first. This holds in
  `flex_assistant`, `aec_beams_replay` and every process built on
  `//process/wake_scoring_front_end`.
- `[transcription]` takes a required `wake_phrase`: `"prompt"`,
  `"hotwords"`, `"both"` or `"none"`, saying which fields of the request
  carry the phrase. A settings file with `[transcription]` must state it;
  a recording whose saved settings lack it replays with
  `--set transcription.wake_phrase=...`.
- Every `[[word]]`'s `phrase` must hold a letter or a digit and be at most
  1024 bytes, `aec_beams_replay` included; otherwise start-up fails naming
  `word[<i>].phrase`.
- Records: `transcribing_started` states `wake_phrase` and
  `hint_window_frames` (the window within which a second word withholds
  the hint); `turn_pipeline_started` states `transcribe_wake_phrase` and
  `transcribe_hint_window_frames`; `transcript`, `transcript_failed` and
  `transcribe_asked` state `hint_word`, the word chosen for the utterance
  or `null`, even under `"none"`.
- Library interfaces: `//sansio/transcript`'s `Transcriber::transcribe`
  takes the `Phrase` the audio is believed to hold, or `None`, and
  `PhraseBuf` holds one owned. `//sansio/openai_transcription`'s
  `Form::new` takes the model, the language and a `PhraseAs`, and
  `Form::request` the phrase; `check_language` is its language rule.
  `//io/http_transcriber`'s `Params` holds `language` and `phrase_as`.
  `//sansio/barge`'s `Phrase::phrase` is a `transcript::Phrase`.
  `//process/turn_pipeline`: each `Word` carries its `phrase`, from which
  Barge's phrases are built, `Said::Transcribe` carries its `hint`,
  `BuildError::Barge` is Barge's refusal of the words, and checkpoints of
  earlier builds are refused.
