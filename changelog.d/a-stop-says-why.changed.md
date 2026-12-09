- `flex_assistant`'s alert for a session that ends on a routing refused, a
  playback mixer or device refused at the start, a front end given up, or a
  routing not put back now states the reason in its title
  (`stopping: routing refused: <reason>`, `stopping: playback failed: <reason>`,
  `stopping: the front end did not keep up`,
  `stopping: the routing was not put back`) where it was
  `stopping: exit status 1`; a session that ends on several failures raises
  one alert for each.
- A front end whose thread does not end within the stop bound now has a
  `front_end_failed` line before its `front_end_stopped`.
- `flex_assistant` writes a routing its guard could not put back as
  `routing_restore_failed` on stdout, where it was prose on stderr.
- API: `//process/flex_card`'s `run` and `session` return `Ended`, the list
  of `Failure`s the session ended on, with `status()`, where they returned
  a `u8`; `opened` and `open_record` refuse with a `Failure`. `STOPPED` and
  `FAILED` stay.
- API: `//io/route_lines`' `settle` returns `Result<Settled, Refused>` where
  it returned `Option<Settled>`, and `restore` returns `Result<(), String>`
  and no longer takes `unrestored`, where it returned `bool`; neither calls
  `unrestored` after its own line. `RefuseReason` gains `name()`, which is
  what `routing_refused` states, and no longer implements `Serialize`.
- API: `//io/playback_lines`' `FailReason` gains `name()`, which is what
  `playback_failed` states, and no longer implements `Serialize`.
- API: `//io/capture_lines`' `CaptureLines::failed` returns the reason and
  the detail its `capture_failed` line states.
- API: `//sansio/alert_policy`'s `Trouble` gains `RoutingRefused`,
  `PlaybackRefused`, `FrontEndGivenUp` and `RoutingNotRestored`, of kind
  `stop`.
- API: `//process/turn_front_end`'s `Live` no longer sends
  `Trouble::PipelineEnded`; whoever runs the relay reports the consumer's
  end.
