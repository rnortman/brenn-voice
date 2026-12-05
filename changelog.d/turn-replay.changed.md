- A turn record whose header carries a `turn_tag` longer than the turn
  ledger accepts (8 bytes) is now refused both when written and when read.
- Replaying a turn record whose sample rate differs from its recording's
  now reports the replay as not started (`NotStarted`) rather than
  unbuildable, with the same message.
- Library additions for replay callers: the recorded stream a replay
  presents (`aec_beams_front_end::replay::Recorded`) now carries the pod
  name and the capture period the recording states; `frame_log::Selection::run`
  gives the run and record a selection of files belongs to;
  `turn_lines::RECORD_KIND` names the kind turn records are filed under;
  `turn_ledger::is_tag` checks a ledger tag's shape.
