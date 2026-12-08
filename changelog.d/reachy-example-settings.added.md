- An example of the assistant's settings for the Reachy Mini,
  `process/flex_assistant/settings.reachy.example.toml`, beside the Flex's.
  It is written for Pollen's six-channel firmware image, run from brenn-os's
  app slot, and is the starting point of a private build's `settings.toml`.
  Where it differs from the Flex's example it says why: the card's name and
  mixer, recording and checkpoint sizes that fit the app slot's storage, a
  reply volume capped so a reply cannot clip the echo reference channel, and
  the speech detector's gain and room reference set for the Reachy's louder
  microphones.
