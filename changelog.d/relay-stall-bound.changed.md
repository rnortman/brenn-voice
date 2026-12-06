- Breaking settings change: the `[relay]` section of `flex_assistant`'s and
  `flex_capture`'s settings now requires `stall_frames`, counted in capture
  frames; settings without it are refused at start. If the audio front end
  takes no audio for that long, it is given up as stalled:
  `flex_assistant` ends the run with exit status 1, while `flex_capture`
  keeps recording and exits 1 when stopped. Choose a figure well above the
  front end's longest processing call; the example settings use 160000
  (ten seconds at 16 kHz).
- Library API: `block_relay::Relay::start` takes `stall_frames` and can end
  with `End::Stalled`; `flex_card::read_queue` is renamed `read_relay` and
  returns `RelayArgs`, carried by `flex_card::Front` as `relay`.
