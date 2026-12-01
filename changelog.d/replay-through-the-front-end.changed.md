- The front end's messages now travel in one envelope from brenn-acoustics'
  stage protocol, `brenn_stage::Addressed`, which carries stream, epoch and
  span. This changes the pipeline's `Said`, `front_end_figures`'
  `DepthMeter` and `front_end_lines`. `DepthMeter` now panics on a message
  from another epoch, as it already did for another stream. The lines'
  JSON is unchanged.
- A front-end loss record is now reported only together with the audio
  frame it names. One whose audio never follows is no longer reported or
  counted in a summary's `front_end_losses`; the walk ends `corrupt` (or
  `torn`) instead.
- `front_end_lines::Started::queue_blocks` is optional. `flex_capture` still
  always sets it, so its line is unchanged. Its usage text now lists
  `--front-end-queue-blocks` after the ten front-end flags; the flags
  themselves behave as before.
