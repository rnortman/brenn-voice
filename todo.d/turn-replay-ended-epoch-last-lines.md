A replay of the record of an epoch that ended stops at the recording's end,
and the record's last lines, what the pipeline said when it was told the next
epoch (the old epoch's flush, its `epoch_ended` discontinuity, the scoring's
resets), are not replayed: the recording does not state the epoch that
followed. No process tells its pipeline a second epoch, so nothing writes
such a record outside a test. Deferred because how a replay learns the next
epoch depends on how a live process that changes epoch records the change.
Done when a replay of an ended epoch's record gives those last lines, held by
a gate test.
