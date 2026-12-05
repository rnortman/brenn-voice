- A word is now scored by the head its `name` selects in `flex_assistant`,
  `flex_capture` and `aec_beams_replay`. Before, every word was scored by
  `hey_jarvis` whatever its name. A name that is no pinned head (`alexa`,
  `hey_jarvis`, `hey_mycroft`) makes the process exit with status 2, naming
  `word[<i>].name`. `[listening]` is refused only where no word is an
  address, and `channel` is refused on an address word.
- The `turn_pipeline_started` record line states `words` and `routes`, each
  a list of its tables' keys, in place of the single-word fields
  `wake_word`, `wake_threshold`, `wake_meaning`, `wake_level_floor_db`,
  `wake_phrase` and the `route_` fields. A chunk's `wake_score` lines are one
  per word, in word order, each word's fire directly after its score.
- API: `//sansio/openwakeword` scores one head or more over one shared front.
  `OwwGraphs::wake_heads` replaces `wake_head`, and no heads is refused
  (`OwwError::NoHeads`); each chunk emits one `Message<HeadScore>` per head,
  and nothing if any head fails. `OwwStream::new` takes the head count
  (`Default` is gone, a mismatch is `OwwError::Heads`), `OwwStream::arm`
  takes the head, and the refractory period is per head. A head answering
  with other than one value now fails instead of being read at its first.
- API: `wake_scoring_pipeline::ScoringError::Words` is replaced by
  `NoWords`, `DuplicateWord` (with the index of the second statement) and
  `Heads`. Pending-claim limits are counted once per word on each beam, and
  their refusals say the word count (`turn_pipeline::BuildError::Pending`
  gains `words`).
- API: `brain_link::Routes::new` takes the command words and their channels
  beside the routes, refusing an empty or doubled word, a malformed channel
  and a channel a route uses; `Purpose::route` is `None` for a command. The
  turn pipeline refuses a command word with no channel and a channel for a
  word that is no command.
- API: `wake_scoring_front_end::WakeArgs` holds a list of `WordArgs` (name,
  threshold, meaning, floor, phrase); `DecideArgs` keeps only
  `saying_frames` and `source`; `MeaningArg::Command` carries its channel;
  `read` returns the `WakeConfig` and `WakeRead` is gone.
  `turn_front_end::Settings` holds `routes`, and `TurnArgs::wake_phrase` is
  gone.
