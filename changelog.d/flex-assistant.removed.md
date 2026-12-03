- `turn_pipeline::Pipeline`'s seven per-input methods (`transcript`,
  `bus_event`, `bus_ended`, `subscribed`, `published`, `voice`, `time`) are
  no longer public; use `Pipeline::take`.
- `aec_beams_front_end::replay::Replayed::finish_refused`; a refusal at
  finish is now the error of `Consumer::finish`.
- `playback_lines::started`, `underrun`, `ended`, `evicted` and the
  `EndReason`, `EvictReason` and `RejectReason` enums are no longer public;
  `playback_lines::event` writes each from the queue's own event.
