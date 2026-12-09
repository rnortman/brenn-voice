- API: `//io/event_lines`' `Lines::failed() -> bool` is
  `Lines::failure() -> Option<&str>`, the text of the error the first failed
  write met; `//process/turn_front_end`'s `Record::failed` is
  `Record::failure` likewise.
- A turn record that cannot be written ends the pipeline with
  `a write to the turn record failed: <error>` where it stated no error, in
  `front_end_failed` and in its alert.
- `//process/turn_front_end`'s live consumer sends a trouble for each
  publish to the brain that failed, subscription not held and unknown
  channel, and `Replies` one for each underrun.
