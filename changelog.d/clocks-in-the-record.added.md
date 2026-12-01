- Recordings say what clock they were taken on. A capture's frame-log header
  holds a `timebase`: the recorded stream's key, its clock's identity, the
  epoch (a 64-bit identity for one unbroken run of the clock's count, and the
  wall time it was first seen) that every frame index counts in, and the
  kernel's boot identity that every monotonic timestamp (`mono_us`) belongs
  to. Headers without it still read; a malformed epoch or boot identity is
  refused.
- `wake_score` prints a first `stream` line naming the recording's stream
  key, clock identity, nominal rate, epoch and boot identity, and the channel
  scored; every frame index on later lines is of that stream in that epoch.
- `capture_recorder::epoch_id` mints an epoch identity, and
  `alsa_pcm::boot_id` reads the host's boot identity.
