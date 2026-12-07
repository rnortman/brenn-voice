- `volume.room_mic` is now required under `[volume]`: the index (below
  `front_end.array_mics`) of the array microphone the room's level is read
  from. A settings file without it is refused at start, naming the key.
- `ambient_ref_dbfs` is now measured on the microphone the level is read
  from, so a figure taken on another device does not carry over; the README
  explains how to measure your own.
- Checkpoints written by earlier builds are refused; replay such a recording
  from its start.
