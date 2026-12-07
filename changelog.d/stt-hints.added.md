- Speech-to-text hints are now settings. The `[transcription]` section of
  `flex_assistant` and `aec_beams_replay` takes three optional keys:
  `language` (the language spoken), `prompt` (text the model reads as what
  came before the audio, e.g. `"Hey Jarvis,"`) and `hotwords` (words to bias
  the model towards; not an OpenAI field, but speaches passes it to Whisper
  models). Each is sent with every transcription request. A value of nothing
  but white space, or a `prompt` or `hotwords` over 1024 bytes, is refused at
  start-up with the key named. A long prompt may be echoed back on a clip with
  little speech in it.
