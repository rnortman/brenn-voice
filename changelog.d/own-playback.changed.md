- `//process/flex_assistant` refuses to start without `own_playback.mode`.
- The turn pipeline now refuses a `front_end.reference_block_frames` above the wake
  scorer's lag plus the beams' lag plus one (1 299 frames with four
  microphones), keeps that much more audio less one frame, and reads a
  listening window no further than the playback reference has reached.
- For library users: `wake_policy::Policy::new` and
  `utterance_capture::Rule::new` take the source's own-playback rule
  (`None` for a source that reports no playback);
  `utterance_capture::Utterance` gains `over_playback`; and
  `turn_pipeline::Config` gains `own_playback`.
