Nothing runs `turn_front_end::replay`: no process records a turn or
replays one, since none parses the turn pipeline's whole configuration from
a command line or a file. Done when a process replays a recording with its
turn record from the command line and a gate test compares its lines with a
live run's.
