- `turn_watch` (`//process/turn_watch`), a new process that shows a person
  what the voice assistant is doing, or did. Pipe the assistant's standard
  output into it and it follows the run's turn record as it is written,
  tells each event as a plain sentence timestamped in UTC, and keeps a
  health summary of fifteen items, each "unseen", "ok" or in trouble. The
  summary is printed as a block, and one line is printed whenever an item
  changes state. A slow or paused watcher drops lines and says so; it never
  holds the assistant up. A saved file of event lines given as standard
  input is read whole.
- The pieces behind it are libraries others can use:
  `//sansio/operator_view` turns event lines into those sentences and keeps
  the health summary as a value any consumer can read; `//io/line_tap`
  reads lines from a pipe without ever blocking its writer, and its
  `LineReader` reads lines on the caller's own thread where no writer needs
  protecting, such as a file; `//io/line_series` can now follow a series of
  files that is still being written (`Follow`), and find a directory's
  newest run or a run's record (`newest`, `find`).
