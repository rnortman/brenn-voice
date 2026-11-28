- `flex_capture` can now record what it captures to a file. Give it
  `--out <PATH>`, `--pod-id <ID>` and `--build-commit <COMMIT>` together and
  it writes one frame log (the repository's recording format) to a new file.
  The log's header records the build as the 40-hex-digit commit you give; the
  process takes your word for it and does not check it. `--out` must be
  UTF-8. Before the card is opened, it refuses a path where something already
  exists (`capture_failed` `destination_exists`, exit 1) and leaves that path
  untouched. It also refuses a path in a directory that is missing or that it
  cannot write (`destination`). Without the three flags, the output is
  unchanged.
- While recording:
  - every event line carries the log's `record_id`, and `capture_started`
    also gives its `path`;
  - if the writer falls behind, a block is dropped and logged as a
    `writer_backlog` `capture_gap` of exact length, rather than stalling
    capture;
  - recording stops by itself when the disk runs low on space or a write
    fails. `capture_failed` has new reasons: `destination_exists`,
    `destination`, `destination_full`, `write_failed` and `write_stalled`.
    If the stream failed as well, the line's `detail` names that error too.
- New `frame_log_summary <log>` tool prints what one frame log holds as one
  JSON line: header, segments, losses, blocks, late runs, end and whether the
  tail is intact. It exits 0 whenever it prints a summary, even for a torn
  log; 1 when the log is unreadable or has no hello; 2 for bad arguments.
- The capture writer refuses to write a log its own reader would reject,
  such as a loss or end that is not at the stream's current position.
