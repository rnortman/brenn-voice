- Messages from the brain now have a lifetime. A reply or an announcement
  that is older than its lifetime when the device would act on it is not
  spoken, so a device that reconnects after a long outage does not suddenly
  speak a backlog of old announcements. The brain can set a message's
  lifetime with a `<lifetime s="N"/>` marker, in whole seconds from when the
  message was published (or from its release, for a message the brain
  scheduled for later). A message without a marker gets the `[turn]`
  section's new `lifetime_s`, and no marker is honoured for longer than its
  `max_lifetime_s`.
- The device now tells the brain what it did not act on, on the route's
  utterances channel, so the brain can decide whether to send it again:
  - `dropped`: a reply or an announcement refused as too old or as possibly
    replayed, or an announcement dropped because too many were queued or
    because it waited past its lifetime.
  - `missed`: messages on a channel may never have reached the device; with
    the cause `overflow` and the bus's count as `lost` where the bus dropped
    messages while the device was attached.
  - `restarted`: the device started, so the standing settings markers had
    set (such as volume) are back at the device's configuration, except
    those set by the messages the bus replayed. Published on every route at
    each attachment until one publish is accepted.
  Reports the brain can act on now are published at normal urgency and
  wake it; `restarted`, and reports of old announcements replayed at a
  start, are published at low urgency. A failed publish is logged
  (`brenn_dropped_publish_failed`, `brenn_missed_publish_failed`,
  `brenn_restarted_publish_failed`) and not retried. The contract document
  the device publishes to the brain describes the marker and the three
  reports.
- An announcement that waits in the queue past its lifetime is dropped
  unsaid, with the new `announcement_expired` line and `announcement_ended`
  with `how` `expired`. `announcement_dropped` gains `message_id`.
- `operator_view` shows refused deliveries, missed messages, overflow
  counts, expired announcements and the publishing of the three reports.
- For library users: `brain_codec::ContractTerms` gains `lifetime_s`,
  `most_lifetime_s` and `reports`; `brain_codec::lifetime_seconds` rounds a
  lifetime up to whole seconds; `brain_link::Link::new` takes the
  `restarted` report, or none, and panics where that disagrees with the
  contract's `reports` term.
