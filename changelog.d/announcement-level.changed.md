- Announcements now follow the room's level too: with `volume.auto = true`,
  an announcement plays at a volume set from how loud the room was last heard
  when it is spoken, just as a reply follows the room before the utterance it
  answers. The brain's `<volume/>` marks still apply to announcements.
- The turn record gains an `announcement_level` line for each announcement
  said, whether or not automatic volume is on. A recording made by an earlier
  build that holds an announcement no longer replays to the lines its run
  wrote.
