- The assistant now decides what to do with sound it hears while its own
  reply is playing, set by a new required setting of
  `//process/flex_assistant`, `own_playback.mode`, `"wake"` or `"mute"`. Under `wake`,
  saying the wake word over a reply cuts the reply. Under `mute`, the device
  ignores wake words and speech while it is playing and for 0.4 s after, so
  nothing said over a reply interrupts it; a command that a reply starts
  over is cut short or lost and has to be said again.
- A new library, `//sansio/own_playback`, holds that setting (the "mode"),
  the 0.4 s tail after playback, and a record of when the device was
  playing, which the wake-word decision and utterance capture both read. It
  is in the constrained tier and allocates nothing.
- Under `mute`, a wake word heard while the device was playing, or within
  the tail after, is not acted on and is logged as `wake_dropped` with the
  reason `own_playback`.
- Utterance capture now knows when the device is playing: a listening
  window opened by a listen request closes when the device starts playing
  over it (`listen_closed` with the reason `playback`); under `mute`, speech
  over the device's own sound is treated as silence; and every `utterance`
  line says `over_playback` (`true`, `false`, or `null` where capture was
  told nothing about playback).
- The start-up lines state the setting: `turn_pipeline_started` gains
  `own_playback` and `own_playback_tail_frames`, and `wake_deciding_started`
  and `listening_started` state their own-playback rule (`null` for none).
- `utterance_capture::Endpointer::check` reports whether the endpointer
  would take a span, without changing anything.
