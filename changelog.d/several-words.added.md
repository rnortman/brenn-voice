- Several wake words in one run. A settings file now takes one `[[word]]`
  table or more and one `[[route]]` table or more, and every word is scored
  on every scored channel, each by its own wake model ("head") at its own
  threshold. A word's `name` picks which pinned head scores it.
- Command words. A word whose `meaning` is `"command"` is complete in
  itself: when it is granted, a message
  `{"type":"command","pod":…,"room":…,"word":…}` is published once, at high
  urgency, on the bus channel the word's required `channel` key names. A
  failed publish is recorded (`brenn_command_publish_failed`) and not
  retried. The record gains a `turn_command` line, and `publish_asked` and
  `published` lines with the purpose `command`.
- Two more of openWakeWord's v0.5.1 wake heads are pinned by checksum beside
  `hey_jarvis`: `alexa` ("Alexa") and `hey_mycroft` ("Hey Mycroft"), as
  `//sansio/openwakeword`'s filegroups `:alexa` and `:hey_mycroft`, each with
  a synthetic test clip.
- `//sansio/openwakeword_graphs` is a new library that embeds the pinned
  model files once, so a binary takes them from it instead of copying them:
  the shared front (`MELSPECTROGRAM`, `EMBEDDING`), the head names
  (`HEADS`), one head's bytes (`head`), and `models`, which loads the front
  and the named heads and refuses an unknown name. `flex_assistant`,
  `flex_capture`, `aec_beams_replay` and `wake_score` use it.
- `wake_score` takes a required `--word <NAME>`, the pinned head to score
  with.
- Settings refusals of a word's or a route's key name the table's index
  (`word[2].channel`, `route[1].replies`); a name stated twice is named at
  its second statement.
