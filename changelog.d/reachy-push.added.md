- A development push for the Reachy payload:
  `bazel run //payload/reachy:push -- <host>` builds the payload with the
  command line's flags and copies it over the workstation's `ssh` into a
  new release directory on the unit, in brenn-os's release store under
  `/run/brenn-app`, holding the store's lock. It refuses a payload without
  `settings.toml`, writes nothing else on the unit, and prints two ways to
  run the release: activating it with `brenn-app-activate`, or running it
  in the foreground under `brenn-app.service`'s account, environment and
  sandbox. Releases run only in the foreground stay in the store until the
  next activation or reboot.
