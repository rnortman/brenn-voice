- The `transcribing_started` and `turn_pipeline_started` records now state
  the `language` in use (`transcribe_language` on the latter; `null` when
  unset).
- `//sansio/openai_transcription`: a `language` of only white space is now
  refused, as `FormError::EmptyLanguage`, where before only the empty string
  was.
