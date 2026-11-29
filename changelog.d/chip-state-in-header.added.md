- `flex_capture` now records the XVF3800 chip's state in every recording:
  before the stream starts it reads the chip once (firmware version, routing
  and gains, seventeen registers in all) and states what it read, or why it
  could not, in the header of every file it writes and in its
  `capture_started` line. The read delays the start of capture by at most
  3.01 s and a stop signal cuts it short. No outcome of the read stops the
  capture; a read that failed or was cut short is also reported on stderr.
- New library `//io/xvf_device_state` reads the device behind a sound card
  once: its USB location and, for an XVF3800, the chip's state. A card not on
  USB, another USB device, a sysfs failure, a device node that will not open
  and a board replaced during the read are each reported as their own outcome
  (`xvf_device_state::read_device`).
- New library `//sansio/xvf_state` reads the chip's state under a bound over
  any read-only transport: no transfer begins once a stop flag is set or two
  seconds have passed, and the result is the header's device state: `read`,
  `cut_short` or `unavailable` (`xvf_state::read_bounded`,
  `xvf_state::decode`).
- `//sansio/xvf3800_ctrl` gains `xvf3800_ctrl::state`, a single pass over the
  seventeen registers in which each yields its value or the chip's refusal.
- The recording writer's `capture_stream::Recording` carries a
  `device_state` for every file of a series, and `capture_lines::Recorded`
  carries it beside the series' `record_id`.
- `xvf3800_usb::ReadError::interrupted` says whether a control transfer failed
  because a signal interrupted it.
