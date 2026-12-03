The turn pipeline takes every outside input through one method,
`Pipeline::take`, and every caller hands its input through it. Two owned
forms of an outside input still stand, `turn_lines::Input` and
`turn_script::Taken`, each with its own conversions to and from the borrowed
`turn_pipeline::Input`. One form cannot serve both while the conversion to
the lines' form lives in `//process/turn_front_end`, the glue package above
the pipeline that `turn_script`'s harness tests: a harness that took its
owned form from there would make the pipeline's own tests depend on the
glue above the pipeline. Done when one owned
form with one conversion from the borrowed `Input` serves the record, the
replay and the test harness, without the pipeline's tests depending on
`turn_front_end`.
