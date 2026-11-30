- The build now enforces the constrained tier: the libraries fit to run on a
  microcontroller, today `//sansio/audio_input`, `//sansio/audio_output` and
  `//sansio/xvf3800_ctrl`, listed in `//tools/tier:constrained`. A member may
  depend (through `deps`, `proc_macro_deps` or `link_deps`) only on other
  members and brenn-acoustics' stage protocol crate, `brenn_stage`; anything
  else fails the build before it compiles. A test holds that the check catches
  a library that breaks the rule.
