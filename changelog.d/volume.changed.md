- `flex_assistant` now requires `--playback-mixer` and sets the card's
  playback mixer at start. The mixer is not restored on exit.
  (`flex_capture` accepts the flag optionally.)
- `--reply-gain-db` is removed in favour of the volume flags;
  `turn_pipeline_started` now lists the nine volume settings in place of
  `reply_gain_db`.
- API changes for library users: `brain_codec::ContractVolume::new` takes
  a `ContractLevels` as its last argument; `turn_ledger::Said::Say` carries
  the reply's `db` and `Ledger::decided` takes the reported volume state;
  `turn_pipeline::Config` takes a volume state; `flex_card::CardArgs` gains
  `playback_mixer`.
