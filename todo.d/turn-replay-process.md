Nothing runs `turn_front_end::replay`: `//process/flex_assistant` records
turns and no process replays one. The turn pipeline's whole configuration
is read from a settings statement, the turn's own sections by
`turn_front_end::Settings::read` with the front end's and the wake
scoring's, and built by `turn_front_end::build`. A process refuses every
section it does not read, so a live run's statement, with its `[card]`,
`[recording]` and `[relay]`, is not a replay's as it stands; the replay
process says which sections it reads and which it sets aside. Done when a
process replays a recording with its turn record from a statement and a
gate test compares its lines with a live run's.
