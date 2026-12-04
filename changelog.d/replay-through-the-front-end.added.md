- Replay: a new process, `aec_beams_replay`, runs a recording made by
  `flex_capture` back through the same front end (the echo canceller and
  fixed beams) and writes the same front-end lines the live run wrote. It
  takes the front end's settings as the same `[front_end]` section
  `flex_capture` takes,
  and reads the stream's rate, format, channels, clock and epoch from the
  recording itself. On standard output it says what it replays, where its
  output stops matching the live run, and how it ended. It refuses a
  recording with files missing between two that are present.
- A recording split across rotated files is now read as one recording. A
  file closed by rotation is reported as rolled, no longer as cut short.
  Files missing at the start or in the middle are named, and every join
  between files is checked. `frame_log_summary --recording [--run <N>]
  <dir | log...>` prints the summary of a whole recording; a single file is
  summarised as before.
- `//process/aec_beams_front_end`, a new public library holding the front
  end's glue that `flex_capture` and `aec_beams_replay` share: the reader of
  its sections, building the pipeline from them, and turning what the
  pipeline reports into lines and figures. It also has the replay itself
  (`replay::replay`).
- Smaller additions: `frame_log_file` reads a recording by path without
  taking the recorder's lock (`list`, `select`, `walk_recording`,
  `summarize_recording`); `frame_log::capture_stream::recorded_stream`
  rebuilds a recorded stream's description; `event_lines::Lines::failed`
  reports a failed write, and a replay whose lines stopped being written is
  reported as incomplete; `front_end_lines::open_lines_out` opens the lines
  file for appending; `wire_frames::wire::Hello` is `Clone`.
