- The front end now reports when the playback reference (the captured copy
  of what the speaker plays) holds audio: for each block of the reference,
  its mean square and whether that is above a floor, addressed to the
  capture's stream, epoch and span. With `front_end_lines.detail = "messages"` each
  block is a `front_end_reference` line, and `front_end_started` states the
  block, the floor and the stage's lag under `reference`. A live run and its
  replay write the same reference lines.
- `//sansio/turn_ledger`, the turn ledger: the library that tracks one
  conversational turn at a time, from wake to end. It asks for the wake
  nudge, the transcription and the dispatch to the brain, takes the brain's
  replies (a chain of up to 16, each wait bounded, with a notice asked for
  after a failed publish or a reply that never came), counts what became of
  each thing it asked to be said, and ends a turn once its speech is settled
  and the playback reference has been quiet long enough, or a wait has
  passed. It then says where the reply was last audible and, when the reply
  asked to keep listening and played whole, asks to listen again. A new
  dispatch while a turn is open supersedes it. No process runs it yet.
