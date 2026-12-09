- `flex_assistant` alerts the front end's dropped audio (kind `front_end`,
  `the front end dropped audio`) and the capture's lost frames (kind
  `capture`, `the capture lost audio`), each once a run: the first raised,
  its body ending with a line saying later ones are not raised until the
  process restarts, every later one a line on stdout. Each is told at the
  end of a ten-second interval that dropped or lost something.
- `alert_not_raised` on stdout for every trouble the alerts' policy takes
  and does not raise, with the whole alert it would have been and `reason`
  `held_down`, `once_per_run` or `at_next_attach`; a trouble inside the
  hold-down and the first loss of the bus are lines now where they were
  none. `//sansio/operator_view` states it and counts it in the alerts
  item, `not raised <n>`, without putting the item in trouble.
