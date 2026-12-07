- Automatic reply volume: with `volume.auto = true` under `[volume]`, each
  reply plays at a volume that follows how loud the room was just before the
  utterance it answers. Announcements still play at the standing volume.
- `//sansio/room_level`, a new library stage that tracks the room's
  background level from one unprocessed microphone. It ignores readings taken
  while the device is playing audio or while someone is speaking to it.
- Each utterance now records the room's level, in the utterance body sent on
  and in a new `turn_level` line of the turn record, whether or not automatic
  volume is on.
