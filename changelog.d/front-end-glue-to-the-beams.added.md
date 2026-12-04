- `flex_capture` can now run the audio front end behind the capture: the
  echo canceller on the microphones, using the chip's playback reference,
  followed by fixed beams. The `[front_end]`, `[front_end_lines]` and
  `[relay]` sections turn it on. The front
  end runs on its own thread and the capture never waits for it. A block the
  front end did not take is recorded as a front-end loss. The front end's
  per-frame output goes to a file of its own. If the front end fails or
  stalls, the capture keeps running and the process exits 1.
- `//process/aec_beams_pipeline`, the pipeline `flex_capture` runs, as a
  library: the canceller ahead of the beams, each stream kept in a ring.
  Every output names its stream, epoch and span. When it is told of a gap in
  the capture, of frames it was not given, or of a new epoch, it passes that
  on to each stage and reports it.
- `//sansio/frame_retention`: a ring that keeps one stream's recent frames
  in storage the caller supplies. Stages read from it and write to it
  through the stage protocol. It meets the microcontroller test and is a
  member of the constrained tier.
- `//io/block_relay` hands capture blocks and gaps to a consumer on another
  thread without ever waiting for it. Blocks the consumer did not take are
  reported as lost frames, and a consumer that fails or stalls is reported.
- `//io/front_end_lines` writes a front end's configuration, observations,
  figures, gaps and end as event lines. `//sansio/front_end_figures` computes
  the canceller's depth per microphone and the time spent per block, over an
  interval of frames.
- Smaller additions: `InputBlock::channel_to_f32` converts one channel over
  a range of frames, so a block can be written into a ring across its wrap;
  `event_lines::epoch_id` writes an epoch's identity as 16 lowercase hex
  digits, as a frame log's header does.
