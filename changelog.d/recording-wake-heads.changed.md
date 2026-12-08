- `turn_replay` checks the heads it reads against the recording's heads file
  before it replays, by each word's name and digest and not by path: a
  recording with no heads file, as every one made before this release is, and
  heads that differ from the ones it states are refused, exit 2, unless given
  `--unchecked-heads`. A heads file stating no word is no difference: the
  replay goes on and says so once on stderr.
- `aec_beams_replay` with the wake sections checks its heads the same way,
  against the heads file beside the first file of the recording it selects,
  and refuses the same, exit 2, unless given `--unchecked-heads`; one file
  whose name is no series name states no run and is refused too. Without the
  wake sections nothing is checked.
- `//io/run_settings` is built on `//io/run_file`, with its interface and
  behaviour unchanged.
