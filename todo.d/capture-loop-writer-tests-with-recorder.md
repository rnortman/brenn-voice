The capture accounting was ported from the legacy recorder without the recorder's writer: the bounded queue to a writer thread, the measured gap when that queue is full, the free-space floor that ends a recording, the cut back to the last whole item after a failed write, and the stream's opening records. The legacy tests that hold those behaviours were not ported, because they read their results back through the legacy recorder's log walker and summary, which are not in this repository. They are, by name, with what each holds:

- `a_blocked_destination_drops_blocks_into_one_exact_backlog_gap`: every block a full queue refuses joins one gap of exact length, and recorded plus dropped equals delivered.
- `an_overrun_behind_a_full_queue_stays_in_order_between_backlog_gaps`: an overrun while the queue is full stays in order between two backlog gaps.
- `a_late_block_the_queue_drops_announces_no_late_run`: a late block that is dropped starts no late run.
- `a_refused_write_ends_the_log_at_the_last_whole_block`: a torn write is cut back to the last whole block and the log says the write failed.
- `a_refused_end_too_leaves_the_log_unterminated`: when the end is refused too, the log has no end and the report says so.
- `a_failed_sync_after_the_end_is_a_write_failure_and_says_the_end_is_there`: a failed sync after the end is reported with the end in the log.
- `a_free_space_reading_that_fails_is_a_failed_write`: a failed free-space reading ends the log as a failed write.
- `a_destination_under_the_floor_ends_with_destination_full` and `a_destination_that_falls_under_the_floor_mid_capture_ends_where_the_log_does`: free space under the floor ends the log, at its last block.
- `a_destination_that_never_returns_at_stop_is_write_stalled_within_the_bound` and `a_stop_held_in_the_final_sync_is_write_stalled_with_the_end_in_the_log`: a writer held at stop is reported within the stop bound.
- `a_header_the_destination_refuses_is_a_destination_failure`: a refused header is one failure and the stream is stopped.
- `a_copy_taken_mid_run_reads_back_without_error`: a copy of the file taken mid-run reads back.
- `a_wall_clock_step_is_a_step_and_not_a_gap`: a step of the wall clock is reported as a step and is no gap.
- `an_audio_frame_s_time_is_its_first_frame_s_capture_time`: a block's time is its read's time less the frames read and the backlog behind them.
- `the_header_and_capture_started_carry_the_same_device_state_for_each_outcome`: the header and the start line carry one statement of the device's state.
- `the_queue_holds_two_seconds_of_periods` and `the_floor_is_five_seconds_of_capture_and_a_mebibyte`: the queue's capacity and the floor's size.
- `a_file_reports_free_space_and_syncs`, `an_existing_destination_is_refused_and_left_alone`, `a_dangling_link_at_the_destination_is_refused` and `a_record_id_is_32_lowercase_hex_digits_and_not_repeated`: the destination and the record's name.
- Held in part, their assertions on the file: `six_channel_s16_records_every_frame_and_stops_cleanly`, `two_channel_s32_records_every_frame_and_stops_cleanly`, `an_overrun_is_an_unmeasured_gap_at_its_position`, `twenty_timeouts_in_a_row_end_the_stream`, `a_stream_that_dies_ends_the_record_with_stream_died`, `a_late_block_carries_its_backlog_and_each_late_run_is_announced_once` and `a_capture_told_to_stop_before_its_loop_is_an_empty_stopped_log`.

When the recorder arrives, each is re-pointed at it with its assertions kept, or listed in that change with what it used to hold and why it could not be kept. Done when every test named here is in the tree or accounted for that way.
