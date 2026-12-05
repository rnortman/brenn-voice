- Live settings for `flex_assistant` now require an `[alerts]` section with
  `repeat_after_ms` (whole milliseconds); a settings file without it is
  refused. See `process/flex_assistant/settings.example.toml`. The startup
  line `turn_pipeline_started` reports it as `alerts_repeat_after_ms`.
- Building now needs the brenn checkout beside this one at commit `c6cfceb`
  or later, which adds alerts to brenn's blocking client.
- For library users: `turn_front_end`'s `Live::start` and `Replies::new`
  each take an extra argument, a sender for the troubles they report.
