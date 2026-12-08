- `[transcription]`'s `prompt` and `hotwords` keys, which sent fixed text
  with every request: a file that states either is refused as stating a key
  the process does not understand. The `prompt` and `hotwords` fields of
  `transcribing_started`, and `transcribe_prompt` and `transcribe_hotwords`
  of `turn_pipeline_started`, are gone with them.
- `//sansio/openai_transcription`'s `Hints`, `Hints::check`, `HintError`,
  `FormError::Hint` and `MAX_HINT_BYTES`.
- `//process/turn_pipeline`'s `Config::barge`, `BuildError::NoPhrase` and
  `Layout::BargeWords`: Barge's phrases are the words' own, in their order.
- `//sansio/barge`'s `holds_a_word` and `InvalidConfig::NoWordInPhrase`.
