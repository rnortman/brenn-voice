- `ReplyPlayback::cut` now stops everything held of the owner named: its
  running play is cut (or evicted, if the device had taken none of it) and
  every waiting play of it is evicted, whatever else is running. It is
  refused only after the stream died, when the owner's running play may not
  be interrupted, and with the new `CutRefused::NothingHeld` when nothing of
  the owner is held. `CutRefused::NotPlaying` and `CutRefused::WrongOwner`
  are removed.
