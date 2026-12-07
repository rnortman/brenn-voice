- The `transcribing_started` and `turn_pipeline_started` records now state
  the hints in use (`language`, `prompt`, `hotwords`; `null` when unset).
- `//sansio/openai_transcription`: hint checks moved to a new
  `Hints::check`, and `FormError::EmptyHint` and `FormError::HintTooLong` are
  replaced by `FormError::Hint(HintError)`. A hint of only white space is now
  refused, where before only the empty string was.
