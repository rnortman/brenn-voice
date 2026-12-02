- Speech synthesis: `flex_capture` can now speak a text through the sound
  card. Give `--say <TEXT>` with `--say-url <URL>`, `--say-model <MODEL>`
  and `--say-voice <VOICE>` (all four or none), and `--say-at <S[,S...]>`
  for when to start it. The text is turned into audio once, before capture
  opens, by an OpenAI-compatible text-to-speech service such as speaches;
  if the service fails or answers in an unexpected format, one
  `playback_failed` line with reason `synthesis` is written and nothing is
  captured.
- New library `//sansio/reply_playback`: a first-in, first-out queue of
  audio clips for one playback stream. Each clip is fitted to the stream's
  rate and channel count with a gain applied (clipped samples are counted).
  By default two clips may wait behind the one playing, and more are
  refused. A cut stops only the named owner's interruptible clip and its
  waiting ones; a stop ends everything. Every start, underrun, end,
  eviction and stream failure is reported.
- New playback lines: `speech_synthesised` (the text, the service, the
  frame count and the request's duration), `playback_evicted` (a queued
  play that never started: reason `stopped`, `cut` or `stream_died`) and
  `playback_rejected` (a play the queue refused: reason `queue_full`,
  `stream_dead` or `shape`). `playback_ended` may carry reason `cut`.
- New libraries for text-to-speech: `//sansio/synthesis`, the interface any
  speech source implements (text in, one 16-bit clip at a stated rate and
  channel count out, or one of four failures: unreachable, timed out,
  refused, unreadable); `//sansio/openai_speech`, the request and reply of
  `/v1/audio/speech` (a reply that is not mono 16-bit at the requested rate
  is refused, never resampled); and `//io/http_synthesiser`, an HTTP client
  for it (2 s to connect, 15 s overall, 16 MiB reply cap, plain `http`
  only, proxy settings ignored).
- Shared building blocks: `//io/http_post`, posting to one HTTP endpoint
  under time budgets and a reply size cap, now used by both the
  transcriber and the synthesiser clients; `//sansio/source_failure`, the
  failure kinds common to such services; and `audio_output::channels_fit`,
  which says whether audio with one channel count can play on a stream with
  another.
