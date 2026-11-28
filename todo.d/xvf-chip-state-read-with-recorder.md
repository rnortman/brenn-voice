The chip's control path was ported for the routing register alone. The legacy read of the chip's whole state before a capture (firmware version and build, gains, beam and routing registers: seventeen registers, read once, bounded by a two-second budget and the stop flag) was not ported. What it produces is the device-state record of a recording's file header, and the recorder writes its header with no device state. Left behind, with their tests: the protocol library's state module (the register table, the one-register read and the whole-state read) and the recorder's device-state reader (resolving the USB device behind the card, the bounded read, the change check after it, the decoding into the header's record). The tests, by name, with what each holds:

The state module's eleven, on a scripted read-only transport:

- `read_one_reports_done_and_fills_the_payload`: a register answered done is one transfer and a filled payload.
- `read_one_reports_a_final_status_with_its_attempts`: a status that is not retried is reported with one attempt.
- `read_one_reports_a_status_after_the_budget`: a register answering retry throughout is reported after the budget's attempts and delays.
- `read_one_tells_a_declined_transfer_from_a_failed_one`: a stall is declined, any other incomplete transfer is failed, each with the transport's error.
- `every_row_fits_the_buffer_and_names_are_unique`: every register fits the control buffer; no name or address is used twice.
- `every_row_states_its_label_and_a_length_its_kind_decodes`: every label carries its register's own address and name; every integer or float register is four bytes.
- `read_state_reads_every_row_in_order`: a whole read asks every register once, in table order, and keeps each payload.
- `read_state_records_refusals_and_goes_on`: a refused or declined register is recorded and the read goes on.
- `read_state_ends_at_the_first_failed_transfer`: an incomplete transfer ends the read, naming its register; nothing later is asked.
- `a_failed_read_keeps_the_readings_before_its_register`: a read that ends early keeps exactly the readings before it.
- `a_read_failing_at_its_first_register_keeps_nothing`: a read that fails at once keeps nothing.

The device-state reader's twenty-four, on a scripted chip, stepped clocks and a temporary sysfs tree:

- `a_flex_whose_chip_answers_is_read_whole`: the device is opened at its address and every register is recorded with its bytes, its decoded value and the read's times.
- `refusals_are_recorded_and_the_read_goes_on` and `a_retry_status_after_the_budget_is_a_refusal_with_its_attempts`: refusals are recorded with status and attempts and the read continues.
- `a_card_not_on_usb_is_not_attempted` and `a_usb_card_of_another_id_is_not_attempted_and_keeps_its_location`: nothing is opened for a card that is not a known chip, and a USB card keeps its location.
- `a_device_sysfs_cannot_describe_is_unavailable_with_no_location`, `a_node_that_will_not_open_is_unavailable_with_the_systems_words` and `a_node_naming_another_device_is_a_changed_device`: each way of not reaching the chip is recorded as its own reason.
- `a_failed_transfer_ends_the_read_and_names_its_register`: an incomplete transfer ends the read and is recorded with its register.
- `a_board_replaced_during_the_read_is_a_changed_device`, `a_board_gone_after_the_read_is_a_changed_device` and `a_board_replaced_during_a_cut_read_is_a_changed_device`: a device that changed under the read is recorded as changed, whatever else happened.
- `a_chip_answering_retry_throughout_is_cut_by_the_deadline`, `slow_answers_are_cut_within_one_transfer_of_the_budget` and `retry_answers_each_taking_the_timeout_end_within_the_stated_bound`: no transfer begins after the two-second budget and the read ends within its stated bound.
- `a_stop_after_some_transfers_keeps_what_was_read_and_asks_no_more`, `a_stop_before_the_read_makes_no_transfer` and `the_stop_is_reported_when_the_deadline_has_also_passed`: the stop flag cuts the read, keeps what was read and takes precedence over the deadline.
- `a_transfer_interrupted_by_the_stop_is_a_stop`, `an_interrupted_transfer_without_a_stop_or_a_failure_during_one_is_a_transfer_failure` and `only_a_transfer_failing_with_eintr_is_interrupted`: only an interrupted transfer under a set stop flag is a stop.
- `a_read_whose_last_transfer_ends_after_the_budget_is_read`: a transfer begun inside the budget completes the read.
- `every_kind_decodes_and_a_non_finite_float_is_null` and `a_non_finite_reading_keeps_its_bytes`: each kind's decoding, and a float that is not finite kept as its bytes with no value.

The recorder's, which need a device state to carry:

- `the_header_and_capture_started_carry_the_same_device_state_for_each_outcome`: for each outcome of the read (read, not attempted off USB or for another USB id, unavailable for each reason, cut short by the deadline or the stop), the file header and `capture_started` carry the same device-state record, and the same device.
- One assertion of `a_capture_told_to_stop_before_its_loop_is_an_empty_stopped_log`, whose other assertions are in the tree: the start line of a capture stopped before its loop states the device state as cut short by the stop.

When the read is ported, each is ported with its assertions kept, or listed in that change with what it used to hold and why it could not be kept. Done when a recording's header carries the chip's state as read and every test named here is in the tree or accounted for that way.
