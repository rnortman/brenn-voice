- Announcements can now end in `<listen/>`: once the announcement has been
  played in full and its sound has died away, the device keeps listening so
  the person can answer without saying the wake word. It listens in the
  direction the wake word was last heard from; if no wake word has been heard
  yet, or someone is already talking to the device, it does not listen.
- The session record gains two lines: `announcement_listen`, when an
  announcement opens a listening window (with where and when it listens), and
  `announcement_forgone`, when an announcement asked to listen but could not,
  with the reason (`nowhere` or `engaged`).
- A new library, `//sansio/audible_end`, that tells when speech the device
  was asked to say has actually finished sounding, judged from the playback
  signal going quiet. The reply-tracking in turns now uses it too, with no
  change in behaviour.
