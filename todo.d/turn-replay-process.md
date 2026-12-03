Nothing runs `turn_front_end::replay`: `//process/flex_assistant` records
turns and no process replays one. The turn pipeline's whole configuration
is parsed from flags, the turn's own groups by `turn_front_end` with the
front end's and the wake scoring's, and built by `turn_front_end::build`.
Done when a process replays a recording with its turn record from the
command line and a gate test compares its lines with a live run's.
