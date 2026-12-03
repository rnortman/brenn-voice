- A turn — one exchange of wake, utterance, transcript and reply — can now
  be recorded and replayed. `//process/turn_front_end` provides `Record`,
  which writes every message of the turn pipeline beside the continuous
  audio recording, and `replay`, which feeds a recording and its turn
  record through a fresh turn pipeline, hands each outside input back at
  the point it was taken (across a capture break too), and writes the
  replay's own record for comparison with the live one. A turn record that
  does not match its recording is refused.
- The turn's record is bounded: `//io/line_series` writes event lines as a
  series of files under a required byte budget, rolled between lines and
  pruned oldest first, and reads one run's files back in order.
- `//io/turn_lines` writes and reads back the turn record's header and
  outside inputs, and writes lines for the turn pipeline's requests and the
  turn ledger's messages.
