- **Settings:** every `[turn]` section must now state `lifetime_s` and
  `max_lifetime_s` (the default lifetime of a brain message, and the most a
  `<lifetime/>` marker is honoured for); a section without them is refused.
  The example settings state 30 and 300.
- **Recordings:** a turn recording made by an earlier build that holds a
  bus delivery no longer replays, since its deliveries lack the timestamps
  a message's age is computed from, and no flag brings it back. A recording
  with no delivery replays given `--set turn.lifetime_s=…` and
  `--set turn.max_lifetime_s=…`. Saved state of earlier builds is refused
  (the turn pipeline's checkpoints, `tpl9`; the volume state, `vol2`; the
  announcements stage, `ann3`).
- **Clocks:** a message's age is the host's wall clock when it was read
  less the bus server's timestamp, so the host's clock now matters. A host
  whose clock runs minutes ahead of the bus server's refuses fresh messages
  as expired (the refusal's line states the age); one behind is harmless.
- **Reconnects:** the brain link resumes from the last message it read, so
  an announcement published while the device was detached is spoken when it
  is back, if it is still within its lifetime. After a start, messages the
  bus may have replayed are refused rather than acted on, on the replies
  channel as on the announcements channel, so a replayed reply is no longer
  taken for a waiting turn's answer. A message whose id was already seen is
  dropped.
- **Volume settings** from a `<volume/>` marker take effect when the device
  reads the message, whether or not it is ever spoken, including messages
  refused as too old or replayed. Of two messages setting one attribute, the
  later published wins whichever arrived first. At a start the settings in
  the messages the bus replays are applied, the latest of each standing;
  older ones are lost, which the `restarted` report tells the brain. The
  new `turn_volume_stale` line shows a setting ignored as older than the
  one in force.
- A bus delivery now carries the time the bus released a scheduled message
  and the host's wall clock when it was read, and the turn record writes
  both. A scheduled message is aged from its release.
- Lines: `brenn_delivery_refused` (reason `replayed` or `expired`) and
  `brenn_missed` are new; `brenn_delivery_dropped` gives `seen`;
  `brenn_reply` and `brenn_announcement` gain `published_unix_ms`,
  `age_ms`, `lifetime_ms` and `expires_in_ms`. `operator_view` counts
  refused deliveries beside dropped ones ("deliveries dropped or refused").
- The contract document now says that announcements published while the
  device is away are spoken on return if still within their lifetime, and
  how `<volume/>` settings are applied; it no longer says that nothing is
  sent back about an announcement.
