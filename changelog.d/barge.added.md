- Barge-in: `//process/flex_assistant` now stops its spoken reply when you
  say the wake word over it, or when a new command replaces the turn. The
  reply stops at the loudspeaker at once, queued and not-yet-synthesised
  speech for that turn is dropped, and the assistant's brain is told how
  much of the reply was heard before the cut. Two new required settings:
  a word's `phrase` (what a person says for the word's `name`) and
  `turn.interruption_wait_s` (how long to wait for a follow-up utterance before
  reporting an interruption on its own). Turn records written before this
  change do not read back.
- `//sansio/barge`, a new library holding the rule of the cut: for each wake
  granted while a reply is playing it says `Cut`, naming the reply's owner,
  or `Spared`, when the reply itself said the wake phrase or a prior says
  nobody is present. At most one cut per reply.
- The turn ledger (`//sansio/turn_ledger`) takes interruptions: it estimates
  from the playback reference how much of each clip was heard, and carries
  that to the brain as an utterance's `interrupted` field or as a separate
  `interruption` message.
- New record and log lines: `turn_cut`, `turn_interrupted`,
  `turn_reply_over`, `turn_interruption`, `barge_cut`, `barge_spared`,
  `cut_asked`, `playback_dropped` and `playback_cut_refused`; `turn_say`,
  `turn_gain` and a play's `started` input gain `said` (and `length_us`),
  and `turn_pipeline_started` gains `wake_phrase`.
