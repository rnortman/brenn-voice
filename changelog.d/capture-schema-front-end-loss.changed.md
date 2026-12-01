- Recordings are now capture schema 2, and a reader outside this repository
  that checks the schema will refuse new files. Schema 2 adds one record,
  `FrontEndLoss`, written just before the audio the front end did not take.
  The reader in this repository accepts schema 1 and 2 and refuses anything
  else.
- API changes that follow from this: `frame_log::capture_stream::Block` gains
  `front_end_lost`. `Recorder::block` takes a `front_end_lost` argument after
  `read_at`; a process with no front end passes `false`. The walker yields
  `Step::FrontEndLoss` before the audio it names, and ends the walk as
  corrupt (`CorruptReason::FrontEndLossMismatch`) if that audio does not
  follow. `Summary` gains `front_end_losses`, which `frame_log_summary`
  prints. A front-end loss is not a gap in the capture and does not change
  `frames_delivered`.
