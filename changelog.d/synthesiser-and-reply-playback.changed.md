- `flex_capture`'s `--play-at` starts may now be closer together than the
  file is long: a start reached while a play runs waits its turn (up to two
  may wait; a third is `playback_rejected`). A stop ends the running play
  and evicts the waiting ones, each reported as `playback_evicted`.
- `playback_started` now carries `source`, either `file` (with `path` and
  `file_channels` as before) or `speech` (with `text`).
- API changes for library users: `audio_output::Play` is generic over
  what holds its frames (`Play<&'a [i16]>` replaces `Play<'a>`; an owned
  `Arc<[i16]>` also works). `playback_lines::started` takes a `Source`, and
  play numbers are `u64`. `Failure` and `FailureKind` moved to
  `//sansio/source_failure` (still re-exported from `//sansio/transcript`),
  as did `refusal` (from `//sansio/openai_transcription`). `Budgets` moved
  to `//io/http_post` (re-exported from `//io/http_transcriber`), and
  `http_transcriber::BuildError` is now `Endpoint`, wrapping
  `http_post::EndpointError`, or `Form`.
