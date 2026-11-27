- ALSA capture (`//io/alsa_pcm`) now yields input blocks. `Capture` opens a
  card by name, or a device by its ALSA name, at a stream's rate, format and
  channel roles, refuses a device that grants anything else, and turns the
  stream one wait and one read at a time into blocks borrowed from its buffer,
  gaps for each recovered overrun, suspend or transfer error, and a stall
  after two seconds with no audio. None of it names an `alsa` crate type. The
  byte-level capture types (`ByteCapture`, `Period`, `Read`, `Recovery`,
  `Wait`) are no longer exported.
