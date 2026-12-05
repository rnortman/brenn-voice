- Library API: `RouteChannels` (`//sansio/brain_link`) and
  `ContractChannels` (`//sansio/brain_codec`) gain an `announcements`
  field, so callers building them by struct literal must set it. Speech
  being played is now owned by a turn or an announcement
  (`announcements::Owner`) rather than always a turn, across the turn
  pipeline, the turn front end and `//io/turn_lines`.
- Record lines for gain, cuts and barge-in (`turn_gain`, `cut_asked`,
  `barge_cut`, `barge_spared`, voice `turn_input`) name an announcement's
  play by `announcement` instead of `turn`. Lines for turns are unchanged
  and older records still read.
