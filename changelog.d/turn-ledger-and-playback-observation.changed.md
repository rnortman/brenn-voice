- The front end takes two more required flags, `--reference-block-frames`
  (the block, in frames, over which the reference's level is said; at least
  1) and `--reference-floor` (the mean square, finite and not negative,
  above which a block is active). Neither has a default. `flex_capture`
  takes them with its other front-end flags, all or none, and
  `aec_beams_replay` with its others, all required.
