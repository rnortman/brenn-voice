- `flex_assistant`'s alert for a run in which a thread panicked is titled
  `stopping: a thread panicked`, its body the first panic's thread, place
  and message, where it was `stopping: exit status 1`; it comes before the
  alerts of the failures the session ended on.
- API: `//io/panic_flag`'s `install` takes the function each panic is
  handed to, called before the hook installed before it, and returns a
  `Flag`, which keeps the first panic, where it returned an `AtomicBool`.
