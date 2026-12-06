- `flex_assistant`, the voice assistant process, can now be run unattended
  under a supervisor. A panic on any of its threads now ends the run: it
  reports `assistant_stopping` with the reason `thread_panicked`, stops the
  capture, closes the recording, restores the audio routing and exits 1, so
  a run in which a thread panicked never exits 0. The README's new section
  "Running it unattended" covers what to install, what the service account
  needs, start, restart and stop behaviour, and what a supervisor should do
  with each exit status.
- New library `//io/panic_flag`: installs a panic hook that keeps the
  previous hook and raises a flag a process's main loop can check.
