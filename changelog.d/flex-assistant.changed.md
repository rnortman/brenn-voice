- An HTTP endpoint URL carrying credentials in it (`user:pass@host`) is now
  refused, without echoing the URL: `http_post::Endpoint::new` returns
  `EndpointError::Credentials`, and `--transcribe-url` is refused at parse.
- `turn_pipeline::Pipeline::take` is now the one way to hand the pipeline an
  outside input (`turn_pipeline::Input`), with the clock reading it is
  taken at; it behaves as the separate input methods did.
- `block_relay::Consumer::finish` returns a result; a failing finish ends the
  relay as `End::Failed` with its text. A replay consumer of
  `//process/aec_beams_front_end` reports a refusal at finish this way.
- `//process/turn_front_end` now links `//io/alsa_pcm` (through
  `//io/playback_lines`), so a process built on it loads its machine's
  libasound; it opens no PCM itself.
- `flex_capture` opens its `--front-end-lines-out` file before its record
  directory: if the directory is refused, an empty lines file is left
  behind, and if both are refused, the error names the lines file.
- Smaller interface changes: `line_series::LineSeries::open` takes a
  callback for each file it deletes to keep its budget;
  `playback_lines::rejected` takes `reply_playback::Rejected`;
  `aec_beams_front_end::FrontArgs` groups its fields into `pipeline` and
  `lines`, with its parsing helpers moved to `//sansio/flag_words`;
  `reply_playback::During` carries the dying play's owner.
