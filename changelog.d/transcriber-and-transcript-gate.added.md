- Replays now transcribe what was said after the wake word.
  `aec_beams_replay` takes a `[transcription]` section, `url` and `model`,
  with its `[listening]`. Each settled utterance goes to the speech-to-text
  service they name, for example speaches or another OpenAI-compatible
  server. The replay then reports the transcript and the transcript gate's
  verdict. The gate decides whether the utterance becomes a turn. Only plain
  `http` URLs are accepted, and an `https` URL is refused at start.
- New library `//sansio/transcript_gate`: the transcript gate. It applies the
  rule the older brenn host used: it declines a failed transcription, empty
  text, or a `no_speech_prob` above 0.2, gives the reason, and dispatches
  everything else.
- New library `//io/http_transcriber`: a client for an OpenAI-compatible
  speech-to-text service over HTTP. By default it allows 2 s to connect and
  15 s for the whole request, and it ignores proxy settings in the
  environment. When the service refuses, the error carries the service's
  status and message.
- New library `//sansio/transcript`: the interface any speech-to-text
  source implements. It takes one channel of audio at a stated rate. It
  returns a transcript with its confidence, or one of four failures:
  unreachable, timed out, refused or unreadable.
- New library `//sansio/openai_transcription`: builds requests for the
  `/v1/audio/transcriptions` endpoint and reads its replies, without
  sending anything itself. A `verbose_json` reply's segments are reduced to
  one confidence summary.
- `//process/wake_scoring_front_end` takes a transcriber, and `build` takes
  it as a new argument. An utterance the audio buffer no longer holds whole,
  or that started before a gap in the audio, is reported `utterance_unread`
  rather than transcribed.
- `//io/wake_lines` adds five log lines: `transcribing_started`,
  `utterance_unread`, `transcript`, `transcript_failed` and
  `transcript_gate`.
- `//process/aec_beams_front_end` adds `FrontEnd::finish_with` and makes
  `Pipeline::rings` public, so a consumer can read the audio buffers once
  more at the end of a run.
