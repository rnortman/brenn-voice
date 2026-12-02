- The processes now listen for a command after the wake word. When an
  address is granted, `//process/flex_capture` and
  `//process/aec_beams_replay` open a listen window on the granted beam,
  score it for speech, and report the utterance heard (or that nothing was
  heard) among their other output lines. Three new flags control it:
  `--listen-gain-db`, `--listen-wake-tail-frames` and
  `--listen-command-wait-frames`; give all three or none, and only together
  with the wake-deciding flags.
- New library `//sansio/utterance_capture`: a stage that opens a listen
  window on a granted address or on a request to listen again, decides where
  speech starts and ends using the same rule as the legacy listener, and
  reports the utterance as the address of its audio, plus later withdrawal
  or settlement, a wake word heard alone while the command is awaited, and a
  window that closed with nothing heard. It runs without allocation and is a
  member of the constrained tier.
- New library `//sansio/speech_probability`: the message a speech scorer
  emits, saying how likely a span of one audio channel is to hold speech.
  Also in the constrained tier.
- `//io/wake_lines` writes ten new line kinds for the listening, from
  `listening_started` through `listen_closed`.
- `//process/wake_scoring_pipeline` exports `channel_to_s16`, which converts
  one channel of a span of audio to 16-bit samples at a given gain.
