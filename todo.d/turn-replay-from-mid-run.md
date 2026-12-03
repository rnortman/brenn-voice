A turn replay starts only at a run's start and only in a pipeline's first
epoch, so a run longer than its recording's budget holds, and every epoch of
a pipeline after its first, cannot be replayed; and a replay of an epoch that
ended does not say what the next `epoch_began` said of it. A fresh pipeline
lacks the stages' learned state, the subscriptions, any open turn and the
token counter the live pipeline carried in, and saving and restoring that
state is not designed. Done when a replay that starts at a later file gives
the live run's lines from a stated index on, a later epoch's record is
replayed likewise, and each is held by a gate test.
