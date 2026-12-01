- `flex_capture` now requires two more flags, `--stream-key <N>` and
  `--clock-id <N>` (each a decimal `u32`, kept the same across restarts and
  reboots). Existing command lines fail until they add them. Each recorded
  file's header states the stream and clock they name, an epoch identity
  minted at each start, and the host's boot identity; if the boot identity
  cannot be read, the capture fails before the card is opened.
- `wake_score` refuses a recording whose header states no timebase, which
  includes every recording made before this change.
- Every public interface through which audio frames or time pass now
  documents which clock its frame indices count, what it assumes of streams
  handed to it together, and what it does where frames are missing.
- `capture_stream::Recording` carries a `timebase`, written into every file's
  header, rolled files included.
