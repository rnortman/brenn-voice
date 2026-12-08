- A development push for the Reachy payload, `payload/reachy/push.sh`, a
  plain script run from a checkout:
  `payload/reachy/push.sh <host> settings.toml=<file> [<payload path>=<file>...]`
  runs `bazel build //payload/reachy`, adds the device's files named as
  arguments to the public archive at mode 0644, and copies the complete
  payload over the workstation's `ssh`, in one connection, into a new
  release directory on the unit, in brenn-os's release store under
  `/run/brenn-app`, holding the store's lock. It refuses arguments without
  `settings.toml` and bad payload paths before anything is built, writes
  nothing else on the unit, and prints two ways to run the release:
  activating it with `brenn-app-activate`, or running it in the foreground
  under `brenn-app.service`'s account, environment and sandbox. Releases run
  only in the foreground stay in the store until the next activation or
  reboot. With `-o <archive>` in place of the host it writes the complete
  payload to `<archive>`, mode 0600, and contacts no unit.
