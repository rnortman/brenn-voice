- Wake-word heads with a long window now load. A head (the small model that
  scores one wake word in `//sansio/openwakeword`) whose window is longer than
  41 embeddings, about 4 seconds of audio, was refused at load; it now loads and
  reports that it is warming up until its window is full, after a start and after
  every reset, then scores normally. Heads with a window of 41 or less behave
  exactly as before. For library users: the constant `WAKE_READINESS_SAMPLES` is
  replaced by `readiness_frames(window)`, since the time to a head's first score
  now depends on its window.
