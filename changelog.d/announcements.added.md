- Announcements: the assistant can now speak without being asked. A brain
  publishes such speech on a route's new announcements channel (named by an
  optional `announcements` key in `[[route]]`), and the turn pipeline says
  it when the device is free. An announcement waits while someone is being
  heard or answered; at most four wait and a further one is dropped; a new
  turn or a wake word cuts one in progress. The deciding logic is a library
  of its own, `//sansio/announcements`, usable outside the pipeline.
- The record traces each announcement: `announcement_taken`,
  `announcement_dropped`, `announcement_began`, `announcement_say`,
  `announcement_cut`, `announcement_interrupted`, `announcement_ended`,
  `brenn_announcement`, and `route_announcements` in
  `turn_pipeline_started`. `brenn_delivery_dropped` gains two reasons for
  announcement rows: `replayed` (rows the server replays are never said)
  and `hold_not_open`.
- The brain contract document tells the brain to publish unasked speech on
  the announcements channel.
