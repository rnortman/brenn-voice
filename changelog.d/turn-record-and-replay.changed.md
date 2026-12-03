- `serde_json` is built with `float_roundtrip`, so a float in an event line
  reads back to the last bit.
- `//process/aec_beams_front_end` and `//process/wake_scoring_front_end`
  each export `said_line`, which writes one message of their pipeline as its
  line, without figures or deciding.
- `//io/front_end_lines` exports `DISCONTINUITY_EVENT`, the name of the
  discontinuity line's event.
- `//io/brain_lines` exports `ReplyFields`, a reply as `brenn_reply` states
  it, and `FactsFields`, `EndFields` and `GapFields`, an attachment's facts,
  its end and a subscription's gap as the `brenn_*` lines state them, the
  last three read back too, for any line that states one.
- `//io/wake_lines` exports `UtteranceFields` and `DirectionLine`, an
  utterance and a direction as the `utterance` line states them.
- `//io/event_lines` exports `epoch_text` and `parse_epoch_id`, an epoch's
  identity as a line's `epoch_id` states it, written and read back.
- `//sansio/frame_log` exports `is_record_id` and `RECORD_ID_DIGITS`, and
  `SeriesName::stem` and `SeriesName::parse_stem`, the part of a
  recording's file name a series beside it shares.
- A consumer of `//process/aec_beams_front_end`'s `replay_with` answers
  `Replayed::finish_refused`. A refusal it gives there, where the walk
  reached the recording's end, ends the replay `refused`, and the replay is
  not whole.
- A consumer of `replay_with` answers `Replayed::refuser`, what its
  refusals are stated as coming from. A refusal in `replay_ended`'s detail,
  part-way or at the consumer's finish, reads as that, " refused: " and its
  text. The front end's replays still read "the front end refused: ".
