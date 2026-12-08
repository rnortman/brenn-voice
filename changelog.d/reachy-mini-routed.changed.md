- The assistant now routes the microphone channels of Pollen's Reachy Mini,
  as it does the reSpeaker Flex's. `//io/xvf_route`, the library that sets
  which signals the XVF3800 voice chip sends on each capture channel, takes
  the Reachy Mini (USB id `38fb:1001`) when its card offers six capture
  channels, and refuses it otherwise, saying why: Pollen's two-channel
  firmware images have the same USB id. The routing written is the same as
  on the Flex: held only until the chip is reset, put back at exit, never
  saved to the chip. The Flex (`2886:0022`) is routed as before.
  - For code using the library: `flex_device` and `require_flex_image` are
    renamed `chip_device` and `require_routed_image`, and those two and
    `open_writer` now take the number of capture channels the card's `hw:`
    device granted. `FLEX_IMAGE_ID` is removed. `//io/xvf3800_usb` names the
    Reachy's id `REACHY_MINI` and adds `KnownId::matches`.
  - In the assistant's output, the `routing_refused` line's reason
    `not_flex` is now `not_routable`.
