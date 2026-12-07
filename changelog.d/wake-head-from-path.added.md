- `//io/wake_head_files`, a new library that reads openWakeWord wake heads
  from files, keeps each file's SHA-256, and loads the models of the
  compiled-in front and those heads. A file that cannot be read, or a head
  the scorer refuses, is refused naming the head's index and path.
