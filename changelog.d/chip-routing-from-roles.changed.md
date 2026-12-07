- The reSpeaker Flex processes (`flex_capture`, `flex_assistant`) now set the
  XVF3800 chip's output routing themselves from `card.roles`, the list that
  says what each channel carries. Channels 0 and 1 may each be `beam0`,
  `beam1` or `reference`. When the chip holds a different routing, the
  process writes the one the roles call for, leaving the chip's other four
  routing slots alone, and puts the earlier routing back at exit. Before,
  a mismatch was refused at start unless `card.op_all` spelled out the
  routing as raw register bytes.
- A role list the chip cannot route (a role it cannot put on channel 0 or 1,
  or fewer than two roles) is refused when the settings are read, naming the
  channel and role, with exit status 2 and before any device is opened.
- The recording header's `device_control.performed` is true when a routing
  was written.
