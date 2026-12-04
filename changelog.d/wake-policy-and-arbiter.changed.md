- Breaking: `wake_scoring_front_end::build` takes a `&WakeConfig`, the wake
  settings with the deciding settings behind them, in place of `&WakeArgs`; a
  `WakeConfig` with `deciding: None` builds what it built before.
