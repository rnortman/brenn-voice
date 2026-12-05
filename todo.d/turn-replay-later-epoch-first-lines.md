A replay of a later epoch's record starts at that record's first checkpoint,
and the lines before it, what the pipeline said at the epoch's capture calls
before that checkpoint, are not replayed: told a new epoch, the capture stands
at no index until its first call, a checkpoint is taken only where it stands
at one, and a replay refuses a restored pipeline that does not stand at its
checkpoint's frame. No process tells its pipeline a second epoch, so nothing
writes such a record outside a test. Deferred because where a later epoch's
first checkpoint is taken, and what its `at_frame` is where the capture stands
at no index, depend on how a live process that changes epoch takes its
checkpoints. Done when a replay of a later epoch's record gives the record's
lines from its header on, held by a gate test.
