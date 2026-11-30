- Breaking: the wake-word scorer, `//sansio/openwakeword`, reports a span it
  refuses as the stage protocol's error. `OwwError::NotContinuous` and
  `OwwError::NotHeld` are replaced by one variant, `OwwError::Span(SpanError)`,
  carrying the same values; its message is the stage protocol's, with spans
  written `[start, end)`.
