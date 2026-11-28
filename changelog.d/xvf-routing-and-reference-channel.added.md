- The XVF3800's control protocol (`//sansio/xvf3800_ctrl`): the register
  table, request framing, retry loop and payload decoders the chip on the
  reSpeaker Flex speaks over USB and I2C, behind a transport seam the caller
  implements. It does no I/O.
- The XVF3800's output routing (`//sansio/xvf_routing`): the routing register
  `AUDIO_MGR_OP_ALL` read, written and read back, and a guard that puts the
  earlier routing back, over any transport; the packing register; and what a
  routing says the Flex's first two capture channels carry, checked against
  the roles a capture was given.
- USB control of the XVF3800 (`//io/xvf3800_usb`): vendor control transfers
  on a Linux usbfs node with no USB library, the device found from sysfs, and
  a reader that cannot write.
- Routing the reSpeaker Flex (`//io/xvf_route`): the Flex's USB device behind
  a sound card, and a writer that sends one write only, twelve bytes to the
  routing register.
- Routing lines (`//io/route_lines`): the chip's routing around a capture as
  event lines, `routing_read`, `routing_written`, `routing_refused`,
  `routing_restored` and `routing_restore_failed`.
- `alsa_pcm::SYS`, the sysfs root that `usb_device_dir` resolves a card
  through outside tests.
