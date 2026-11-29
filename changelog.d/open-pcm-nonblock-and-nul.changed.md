- `//io/alsa_pcm`: `open_pcm` takes a new `nonblock` argument after the
  direction (existing callers pass `false`), and a device name containing a
  NUL byte is now rejected with `PcmError::Name` instead of panicking.
  `CaptureGranted` is renamed `StreamGranted`, since it now describes streams
  in either direction; its fields are unchanged.
