- `//process/flex_assistant`, the first voice assistant process on a
  reSpeaker Flex: it records every channel, runs the turn pipeline (wake,
  utterance, transcription, brenn over its bus, synthesis) behind the live
  capture, with the turn's record beside the recording, and plays each reply
  through the card. Transcription, synthesis and the bus run on threads of
  their own, so capture never waits for them. It stops by itself when the
  bus ends, and says why in its lines (`assistant_stopping`).
- `//process/flex_card`, a library holding what every process that owns a
  Flex shares: the reader of the card's, the recording's and the relay's
  settings, the recording's header, the
  capture loop (`flex_card::run`) and a whole card session
  (`flex_card::session`), which opens the record directory, the card, its
  playback device and the chip's routing in order and puts the routing back
  afterwards. `//process/flex_capture` now runs through it.
- `//process/turn_front_end` gains what a live turn needs: reading a
  live turn's sections into `Settings` (`Settings::read`) and building the pipeline from them; `Live`,
  which runs the pipeline behind a live capture and writes its record;
  `serve`, the worker threads that answer the pipeline's requests; and
  `Replies`, the reply player, which plays each synthesised clip through the
  playback queue without blocking capture and keeps clips the queue cannot
  yet take, so a long answer plays whole. A transcription or synthesis
  request is recorded when it is asked, so one that hangs shows as a request
  with no answer.
- `//sansio/flag_words`, a small library that scans a command line for the
  flags a process knows, with the same refusal wording in every process.
  `//process/flex_capture` and `//process/flex_assistant` use it.
- New lines in the processes' line logs: `turn_pipeline_started` (the live
  pipeline's whole configuration, naming the token file and never the
  token), `turn_record_pruned` (a record file deleted to keep within its
  byte budget), and each playback-queue event plus `speech_not_synthesised`
  from `//io/playback_lines`.
- `//io/brain_bus` gains `Calls`, which makes each bus call on its own
  thread, and `Reader`, a thread that hands each bus event to a closure.
- `bus_attachment::Params::from_files` reads the bus token from a file,
  refusing one other accounts can read, with an optional certificate file;
  `//process/brain_probe` uses it.
- Smaller additions: `//process/aec_beams_front_end` exposes
  `read_pipeline`, `read_lines` and `pipeline_config`;
  `capture_recorder::Series::run`; and, for tests, `//tools/scripted_card`
  (a scripted playback device) and `Server::reject_from_now` in
  `//tools/loopback_bus`.
