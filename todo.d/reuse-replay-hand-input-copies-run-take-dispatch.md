The turn pipeline takes its seven outside inputs through seven methods, and
two callers each map an owned input to the method that takes it: the turn
replay's `Replaying::hand_input` in `//process/turn_front_end` and
`turn_script`'s `Run::take`, over two owned forms (`turn_lines::Input` and
`turn_script::Taken`) built by two conversions. The live process that will
record turns is a third caller. Done when `turn_pipeline::Pipeline` has one
method taking an `Input`, every caller hands its input through it, and one
owned form with one conversion from the borrowed `Input` serves the record,
the replay and the test harness.
