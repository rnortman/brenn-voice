- Spoken replies now have a volume the assistant can change. The brain
  (the language model behind the assistant) can raise or lower it with a
  `<volume/>` mark in a reply, within bounds the operator sets; each reply
  is played at the resulting volume, and every utterance sent to the brain
  reports the current volume. The logic lives in a new library,
  `//sansio/reply_volume`. Automatic volume that follows the room's noise
  is configurable but cannot yet be switched on, since nothing measures
  the room's level yet; the brain is told so.
- New volume flags on `//process/turn_front_end`, all required:
  `--volume-db`, `--volume-min-db`, `--volume-max-db`, `--volume-auto`,
  `--volume-auto-source`, `--volume-k-ambient`, `--volume-ambient-ref-dbfs`,
  `--volume-auto-min-db` and `--volume-auto-max-db`. `--volume-auto on` is
  refused.
- `--playback-mixer <v0,v1,...>` sets the reSpeaker Flex's hardware
  playback mixer (one value per `PCM` playback element, all playback
  switches on) before playback starts, and logs it as `playback_mixer_set`.
  A mixer that cannot be set fails playback with reason `mixer`. Built on a
  new library, `//io/alsa_mixer`, which finds a card's playback mixer
  elements by name, range-checks, sets and reads them back.
- The turn record gains `turn_volume_set`, `turn_volume_refused` and
  `turn_gain` lines, and `turn_say` carries the reply's volume (`db`).
  `speech_synthesised` reports the gain the clip was made at (`gain_db`)
  and how many samples it clipped (`clipped_samples`).
- `brain_codec::ContractLevels` lets a caller state whether its utterances
  carry a measured sound level; the contract given to the brain says so.
