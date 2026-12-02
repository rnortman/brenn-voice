- A turn pipeline, `//process/turn_pipeline`: a library that wires the
  whole spoken turn together — the audio front end, wake-word scoring and
  arbitration, utterance capture, the transcript gate, the turn ledger and
  the link to brenn's brain over the bus — calling each stage in a fixed
  order. It does no I/O itself: transcription, bus traffic and speech
  playback leave it as requests, and their answers come back in as inputs,
  each stamped with where in the captured audio it arrived. It keeps an
  utterance's audio until the transcriber has read it, checks at start-up
  that it retains enough audio for the endpointing settings, and reports an
  utterance it could not keep whole rather than passing on a partial one.
