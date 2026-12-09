- A block the front end drops now says why. `front_end_discontinuity`'s
  `cause` is `dropped_queue_full` (the relay's queue had no free place) or
  `dropped_catching_up` (notices of earlier drops or gaps were still waiting
  before it) where it was `not_taken`; a replay also says
  `dropped_by_recorder` for a block the recorder dropped and
  `dropped_cause_not_recorded` for a drop in a recording made before this
  change. `front_end_stopped` carries `blocks_dropped_queue_full`,
  `blocks_dropped_catching_up` and `frames_dropped` where it carried
  `blocks_not_taken` and `frames_not_taken`, and `//sansio/operator_view`
  shows the two counts.
- Recordings are capture schema 3: a dropped block is a `FrontEndDropped`
  record carrying its cause, in place of `FrontEndLoss`. Schema-1 and -2
  recordings are still read; a reader outside this repository that checks
  the schema refuses new recordings until it reads schema 3.
  `frame_log_summary` prints each front-end loss's `cause`.
- API: `//sansio/audio_input` gains `DropCause`.
  `//io/block_relay`'s `Offered::NotTaken` and `Handed::NotTaken` are
  `Offered::Dropped(DropCause)` and `Handed::Dropped(Span, DropCause)`, and
  `Finished` counts drops by cause. The pipelines' `not_taken` is
  `dropped(span, cause, ..)`, and their `Cause::NotTaken` is
  `Cause::Dropped(DropCause)`, as is `front_end_lines::Cause`'s.
  `capture_stream::Block::front_end_lost` is `front_end_dropped`, an
  optional cause, and `Recorder::block` takes an optional `DropCause`; the
  walker's `Step::FrontEndLoss` is `Step::FrontEndDropped` with an optional
  cause, and `CorruptReason::FrontEndLossMismatch` is
  `FrontEndDroppedMismatch`.
