- `front_end_dropped` on stdout, from every process with a front end: at
  the end of each `capture_level` interval in which the relay dropped a
  block, and once more before `front_end_stopped` for what the last
  interval left, the capture's positions bounding the stretch
  (`since_frame`, `at_frame`), the blocks dropped with the queue full and
  catching up (`blocks_queue_full`, `blocks_catching_up`) and their
  `frames`. `//sansio/operator_view` states it and adds its counts to the
  capture item's as they arrive.
- API: `//process/flex_card`'s `Beside` gains `dropped`, told each
  `front_end_dropped` line's figures, and `gaps`, told how many
  `capture_gap` lines were written in the stretch, each called at the end
  of an interval before its step and once more before `stop`, with bodies
  that do nothing. `//io/front_end_lines` gains `Dropped` and `dropped`.
