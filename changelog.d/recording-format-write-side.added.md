- Capture recordings can now be written to disk. Three new libraries write
  and read back the frame log, the recording format the legacy recorder
  uses. The format is unchanged byte for byte, so files they write open in
  the existing tools.
- Frame logs as files (`//io/frame_log_file`): `FrameLogWriter` creates a
  log without overwriting an existing file, renames it (replacing any file
  at the new name) and rolls over to a fresh file that can be replayed on
  its own. Also `open` to read a log by path, `LogFile` as the destination
  for a capture's writer, and `host_micros_now` to stamp records with the
  wall clock.
- The frame log format (`//sansio/frame_log`): stamped records behind a
  JSON header, the header's metadata including a description of the
  capture, an encoder, and a reader over any `Read`. A capture's stream
  (its format grant, blocks of samples, losses and end) is written to any
  `Write` that can be cut back to its last whole item. A grant the format
  cannot describe, a block holding part of a frame, and anything after the
  end are refused. It opens no file and reads no clock.
- Wire frames (`//sansio/wire_frames`): the frames exchanged between device
  and host, with `encode_frame` and `decode_frame`, and the wide frame that
  carries a capture's frames (`encode_wide`, `decode_wide`), all encoded
  with `postcard`.
