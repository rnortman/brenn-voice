`turn_replay` assembles the statement it runs under in its own code: it
splits a `--set <KEY>=<VALUE>` word, refuses a `--set` into `[card]`,
`[recording]` or `[relay]`, sets those three sections aside, and takes the
file `--settings` names or else the selected run's copy from
`//io/run_settings` (`process/turn_replay/src/cli.rs`, `set` and `read`;
`process/turn_replay/src/main.rs`, `saved`). Only the call to
`turn_front_end::Settings::read` is specific to the turn pipeline. The work
in `aec-beams-replay-run-settings` gives `aec_beams_replay` the same
behaviour, and the part that is not the pipeline's reader moves into a
library both replays call, beside `Statement::set` in `//sansio/settings`
or over `//io/run_settings` and `//io/settings_file`, instead of being
copied. Its shape waits on what that entry leaves to be decided, how a
replay given files and not a directory finds the run's copy among them.
Done when both replays assemble their statement through that library, the
list of device sections set aside is stated once, and this entry and its
comment are removed.
