- `flex_assistant` writes `assistant_not_started` on stdout for each start
  that ends before the session, with `reason` (`usage`, `head`, `models`,
  `bus` or `stopped`), `detail` and `status`, and `assistant_panicked` for
  each panic, from the panic's hook, with the thread's name, the place and
  the message.
- API: `//io/turn_lines`' `assistant_not_started`, `NotStarted` and
  `assistant_panicked`; `//io/panic_flag`'s `Flag` and `Panic`;
  `//sansio/alert_policy`'s `Trouble::Panicked`, of kind `stop`.
- `turn_watch` states `assistant_not_started` and `assistant_panicked` and
  puts the stop in trouble for each, but for a start stopped by a signal
  with status 0.
