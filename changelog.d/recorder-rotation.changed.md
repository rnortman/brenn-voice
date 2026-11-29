- `flex_capture` now always records, and records into a directory as a series
  of files held under a byte budget instead of into one file. `--out` is
  gone; `--record-dir <DIR>`, `--record-budget-bytes <N>`,
  `--record-file-bytes <N>`, `--pod-id <ID>` and `--build-commit <COMMIT>` are
  all required. The two sizes are plain decimal byte counts, no suffixes; a
  file size under 524,360 bytes, or a budget under two file sizes, is refused
  on the command line (exit 2). The directory must already exist, be
  writable, and not be in use by another recorder; otherwise the capture
  fails before the card is opened (`capture_failed` `destination`, exit 1).
- A recording is a series of whole frame logs named
  `<run>-<record_id>-<seq>.flog`, which sort in the order written. Every file
  of a run carries the same `record_id`, and each later file names the one
  before in its header's `rolled_from`. A file is closed before it can pass
  the file size, and the oldest recordings in the directory, earlier runs'
  included, are deleted before the next file is created, so the directory's
  recordings never sum to more than the budget. Files in the directory that
  are not named as recordings are neither counted nor touched. A file closed
  by a roll has no end of its own and reads as `unterminated`.
- Event lines: `capture_started` no longer has `path`; it gives `dir`, the
  first `file`, `budget_bytes`, `file_bytes`, and what the directory held
  before the run deleted anything (`found_files`, `found_bytes`). New lines:
  `capture_rolled` (`closed`, `closed_bytes`, `opened`, `at_frame`) at each
  new file, and `capture_pruned` (`file`, `bytes`) at each deletion; a
  deletion made before the capture starts is reported before
  `capture_started`, without a `record_id`. `capture_failed` loses the reason
  `destination_exists` and gains `roll_failed` and `prune_failed`.
- `//io/capture_recorder` records into a directory through the `SeriesDir`
  trait, with `RecordDir` as the real directory, `open_series` to open a
  series and `SeriesEvent` to report rolls and deletions. `RecordDir` lists,
  creates and deletes in the directory it locked, wherever its path leads
  later. `open_series` refuses a recording whose head would be refused
  (`SeriesError::Recording`, `capture_failed` `params`) before it lists,
  deletes or creates anything. `check_absent`,
  `create` and `DestinationError::Exists` are removed, and
  `DestinationError::Create` is renamed `DestinationError::Refused`.
