- The voice assistant (`//process/flex_assistant`) now tells whoever
  operates it when something goes wrong, by raising operator alerts on the
  brenn bus once it is attached: a failed transcription, a failed speech
  synthesis, the bus connection lost and regained, and any run that ends in
  failure, with its reason where known. Each kind of alert is repeated no
  more often than the new `alerts.repeat_after_ms` setting, and each
  alert's outcome is logged on stdout as `alert_handed_off` or
  `alert_not_handed_off`.
- `//sansio/alert_policy`, a library that decides which of a process's
  troubles become alerts, at what severity, with what wording and how
  often; and `//io/alert_bus`, a thread that raises what the policy decides.
- `//io/bus_attachment` can raise an alert (`Attachment::alert`) of a
  stated severity (info, warning or critical) with a title and body, and
  reports why one was not delivered (`AlertFailure`). `//tools/loopback_bus`
  understands alert frames.
- Smaller: `//io/capture_lines`' `CaptureLines::failure` returns the
  `capture_failed` it wrote, and `FailReason::name` gives the reason's text.
