# brenn-voice

brenn's voice pipeline, built as libraries others can use: capture, the audio
front end, voice activity and wake-word detection, and thin processes that put
them together on a particular platform.

## Charter

- **Three layers.** Sans-I/O, platform-independent libraries under `sansio/`;
  I/O libraries under `io/`; thin processes for specific platforms on top.
  Code is sans-I/O until it has to do I/O.
- **Libraries others use.** Every capability is a public Bazel target that
  code outside this repository can depend on.
- **No forced transport.** No library makes its caller move data a particular
  way, and samples pass from an I/O library to a sans-I/O library without
  being copied through a pipe, a socket or a byte stream.
- **Built to integrate.** The algorithms accept priors from elsewhere and emit
  observations for consumers outside this repository.
- **Not production firmware.** Firmware for production devices is built
  elsewhere, with this repository as a source of libraries.

## Status

The libraries and the processes:

- `//sansio/audio_input`, a sans-I/O library: the input block, which is what
  an I/O library hands a sans-I/O one. A block borrows a source's own samples
  and says what each channel is and where in the stream the block starts;
  lost samples are reported as gaps beside the blocks. It also counts a
  capture stream's position, gaps, late blocks and stalls, converts blocks to
  planar `f32`, whole or one channel over a range, converts `f32` at that
  scale back to S16 at a gain, counting what saturates, gains S16 samples in
  place with the same rounding and saturation, and reads each channel's
  level.
- `//sansio/frame_retention`, a sans-I/O library: a ring of one stream's
  frames in storage its caller supplies, read and written through
  brenn-acoustics' stage protocol. Handing out room ends the holding of the
  frames it overwrites, so what it says it holds is always true; at a loss or
  a new epoch its owner restarts it.
- `//sansio/front_end_figures`, a sans-I/O library: figures over an interval
  from what the front end says: the echo canceller's depth per microphone
  from its observations, the blocks it adapted on apart from those it held
  on, and the time spent per block with the slowest. The depth meter takes
  and emits messages under their full address (brenn-acoustics'
  `brenn_stage::Addressed`: stream, epoch and span), and an interval holds
  one stream in one epoch.
- `//sansio/audio_output`, a sans-I/O library: the seam frames are written
  through to a device, which never waits; one channel put on both of a
  frame, and which channel counts a stream can play; and one play of frames it borrows or owns, turned one call to the
  seam at a time with its caller owning the pacing.
- `//sansio/reply_playback`, a sans-I/O library: what is waiting to play
  through one playback stream, in what sequence, and each play's start, end
  and cut. A clip is frames made for the stream's rate and channel count, one
  channel put on both of two, with a gain in decibels applied once and the
  samples it saturated counted. The queue takes a clip at any moment, at most
  a bound waiting beyond the one playing, and plays them first in, first out
  through `//sansio/audio_output`'s seam, each ending when the device has
  played it and the stream is idle. A cut names an owner and everything held
  of it goes, its running play cut and its waiting plays evicted, the rest
  kept; it is refused when the owner's running play may not be interrupted
  and when nothing of the owner is held. A stop ends everything. It says each
  start, underrun, end, eviction and death as an event naming the play and
  its owner. Its turns, queueing, cuts and stops allocate nothing; it is not
  in the constrained tier. `//process/flex_capture` plays through it.
- `//sansio/wav_frames`, a sans-I/O library: the bytes of a WAV file as
  frames for a stream of a stated rate and channel count, a one-channel file
  put on both channels of a two-channel stream; nothing is resampled or
  converted.
- `//sansio/silero_vad`, a sans-I/O library: the Silero voice activity
  detector on ONNX Runtime, a stage on brenn-acoustics' stage protocol. It is
  given the model as bytes and a span of a one-channel stream of 16-bit
  samples, and emits a speech probability per 512-frame chunk, stamped with
  the chunk's span. The model is bundled, and embedded as `GRAPH`. Its
  timing, `SILERO_TIMING`, states a context of five chunks and the state it
  is for.
- `//sansio/openwakeword_embeddings`, a sans-I/O library: openWakeWord's
  front on ONNX Runtime, a stage on brenn-acoustics' stage protocol. It is
  given the front's two graphs as bytes, the mel-spectrogram and embedding
  graphs, and a span of a one-channel stream of samples, and emits one
  96-value embedding per 1280-sample chunk, stamped with the chunk's span.
  Loading the front computes the cold seed, the 41 embeddings of a fixed
  noise clip that a history of embeddings starts from. It allocates on every
  chunk and is not front-end code.
- `//sansio/openwakeword`, a sans-I/O library: openWakeWord's wake heads on
  ONNX Runtime, a stage on brenn-acoustics' stage protocol. It is given one
  wake head or more as bytes, with the seed of the front whose embeddings it
  will be handed, and the front's embeddings one message per chunk, and
  emits a message per chunk and head, warm-up or score, stamped with the
  chunk's span. Each head takes the window of embeddings its graph declares,
  one or more; the stream keeps a ring of as many as the longest head loaded
  takes and hands each head the most recent of them it takes, so a head
  scores the same whatever is loaded beside it. A head of a window over 41,
  longer than the cold seed, says a warm-up after a start or a reset until
  its window is full. As a separate step given a
  threshold, a score becomes a fire, which states where the word ends and
  the span of audio the firing score read, which is the head's own reach
  back. A scorer for a head of another kind takes the same embeddings, and
  the front runs once whatever stands behind it. The graphs are fetched, not
  bundled.
- `//sansio/openwakeword_graphs`, a sans-I/O library: openWakeWord's front,
  the mel-spectrogram and embedding graphs of the release this repository
  pins, compiled in. It holds no wake head: a head is a file a setting
  names, read through `//io/wake_head_files`. A binary that depends on it
  carries the two graphs and their CC BY-NC-SA 4.0 licence; a dependant
  that brings its own graphs of the front depends on
  `//sansio/openwakeword_embeddings` and `//sansio/openwakeword` alone.
- `//sansio/wake_claim`, a sans-I/O library: a wake claim, one scorer's
  statement that a word was heard on one channel of a stream, with its score,
  the channel's level over the claim's span, where the channel listens and
  where the word ends; the body of an addressed message. Plain data, `no_std`
  and with no dependency.
- `//sansio/wake_policy`, a sans-I/O library and a stage on brenn-acoustics'
  stage protocol: what one source's wake claims mean. The per-word policy is
  data: a word is a command complete in itself, or an address with a route,
  and may have a level floor. It takes claims and the caller's statement of
  how far they have been handed in, and says at most one wake request per
  saying (the claims of one word whose spans end within a window of each
  other), keeping the highest score, and reports every claim it does not act
  on with the reason: the device's own playback sounding where the word
  ended, under the `mute` mode, below the floor, another claim of its saying
  kept, or late. It takes the playback statement block by block and keeps it
  under `mute`. Its state is fixed arrays; it allocates nothing.
- `//sansio/own_playback`, a sans-I/O library: what sound heard over the
  device's own playback does, as a mode of two values (`wake`, the wake word
  heard over a reply is acted on; `mute`, nothing heard while the device
  sounds or in the tail after does anything), the tail, and the playback
  statement (whether the reference held playing audio, block by block) kept
  as runs of playing audio, so a reader can ask whether the device played
  or sounded in frames already passed. The wake policy, utterance capture
  and Barge's speech rule read it; under `mute` no reply can be cut by
  speech. Plain data; it allocates nothing.
- `//sansio/room_level`, a sans-I/O library and a stage on brenn-acoustics'
  stage protocol: the room's level before an utterance, or as last heard. It
  keeps the last minute of 100 ms level readings of one unprocessed
  microphone, sets aside those over which the device sounds, by the playback
  statement under the own-playback rule, and those over speech addressed to
  the device, and says, for an utterance a wake word opened or one heard in a
  listen window, the median of the newest 10 s of room before it, its age,
  the speech's own level and a survey of what was set aside; for speech that
  answers no utterance, the same of the room up to the last reading taken,
  with no speech level; with no room heard, the last
  level read, carried and aged on the host's clock. Its state is fixed
  arrays; it allocates nothing after it is made.
- `//sansio/speech_probability`, a sans-I/O library: how likely a span of
  one channel of a stream holds speech; the body of a speech scorer's
  message. Plain data, `no_std` and with no dependency.
- `//sansio/utterance_capture`, a sans-I/O library and a stage on
  brenn-acoustics' stage protocol: where an utterance starts and ends. A
  granted address, a request to listen after a turn's reply or an
  announcement, or a run of speech that cut a reply (a barge, its window
  reaching back one preroll before the run and not closed by the reply's
  sound), opens a listen window on a stream and channel, starting no earlier
  than the earliest frame its caller can still read; speech probabilities of it are endpointed
  by the legacy listener's rule, re-expressed in frames, and the stage says
  an utterance as the address of its audio (stream, span, channel) with the
  direction and route that opened the window, withdraws and settles it, holds
  a wake word said alone and waits for the command after it, and says when a
  window closed with nothing heard. Given the source's own-playback rule, it
  takes the playback statement block by block, kept whether or not a window
  is open: a window a listen request opened closes when the device plays
  over it (`playback`), under `mute` speech over the device's sound and its
  tail is read as silence, and every utterance says whether the device
  played over it. The turn's decline of an utterance gives back the wait
  it spent, from where its window stopped reading: a wake's wait for a
  command, dated once from the end of its first command, or a listen
  window, to the deadline it had. A request to listen opens nothing over a
  wake's window that waits at least as long, and says so. An utterance is
  settled `release_frames` and then `continuation_frames` after its run of
  speech ended, the sum a process states as `listening.end_silence_frames`;
  nothing ends that wait early.
  The rule is data; its state is plain data
  and it allocates nothing. The rule states how long an utterance's audio must
  stay readable, from its start to its settling, as `Rule::hold_frames`: 1 128
  892 frames, 70.6 s at 16 kHz, for the ported figures and the speech
  scorer's 512-frame probabilities. Nothing in a process calls it yet.
- `//sansio/source_failure`, a sans-I/O library: the failure of a source,
  one of four kinds (unreachable, timed out, refused, unreadable) with a
  detail, and the failure for an answer whose status was not a success. The
  transcriber's and the synthesiser's seams name it.
- `//sansio/transcript`, a sans-I/O library: the transcriber's seam. It
  takes the audio of one request, frames of one channel at a stated rate,
  and a source answers with a transcript and the confidence the source
  gives, or with a failure of `//sansio/source_failure`. It names no
  transport, no stream key and no turn.
- `//sansio/openai_transcription`, a sans-I/O library: the request and
  the reply of an OpenAI-compatible `/v1/audio/transcriptions`, as speaches
  serves it, as bytes. It builds the multipart body round the audio as a
  WAV, and reads a `verbose_json` reply into a transcript with a confidence
  summed up over the reply's segments.
- `//sansio/synthesis`, a sans-I/O library: the synthesiser's seam. It
  takes text with at least one character that is not white space, and a
  source answers with one whole clip of frames at the rate and channel count
  it states, or with a failure of `//sansio/source_failure`. It names no
  transport, no stream key and no turn.
- `//sansio/openai_speech`, a sans-I/O library: the request and the reply
  of an OpenAI-compatible `/v1/audio/speech`, as speaches serves it, as
  bytes. It builds the JSON body round the text, and reads a WAV reply into
  one channel of frames at the rate asked for, refusing any other shape
  without resampling.
- `//sansio/transcript_gate`, a sans-I/O library: whether a transcribed
  utterance becomes a turn. A failure, text that trims to nothing and a
  confidence past the rule's bounds are declined, with the reason; anything
  else is dispatched. Where the rule's `notice_failed_wake` is on, a
  failure of a wake's utterance is a notice instead: a turn the device
  answers itself, with nothing dispatched. The decision carries what opened the utterance's
  window, a wake, a listen request or a barge, and the utterance's address;
  only a wake's failure can be a notice. It holds
  no state and allocates nothing. Nothing in a process calls it yet.
- `//sansio/wake_arbiter`, a sans-I/O library: which source answers a wake.
  It takes wake requests, each from one source and under its full address,
  and says a grant or a refusal carrying the request whole. The arbiter for
  one source grants its requests at once; none among several sources is
  built. It is not a stage: it reads no frame.
- `//sansio/barge`, a sans-I/O library: whether a wake granted, or speech
  heard, while the device is replying cuts the reply. Told what each reply
  in progress asks to be said and when it is over, it says for a grant over
  one a cut naming the reply's owner, or a sparing when the reply's own
  words said the granted word's phrase or a prior says nobody is present;
  one cut per reply, by either rule. The speech rule: each reply has a value,
  `off` or `cut`, its own `<barge/>` mark's where it carries one and
  otherwise the configured one; while it is `cut` under the `wake` mode, and
  its caller has said where a talker over it is heard (the ear), speech
  probabilities at or above a threshold, consecutive, each over a span in
  which the device plays, form a run, and a run as long as the sustain cuts.
  "Plays" is the playback statement's: a run of playing audio, a pause of at
  most the tail (0.4 s) between two stretches included, so speech that began
  before a play or goes on across a longer pause sustains itself again over
  what follows. A mark governs its own reply and no other. A reply here is
  whatever one owner asked to be said: a turn's answer or an announcement.
  It is not a stage: it reads no frame, and keeps the playback statement
  handed to it.
- `//sansio/announcements`, a sans-I/O library: when speech nobody asked
  for is said. It takes each announcement read on a route's announcements
  channel, with the message it came in and a deadline on its caller's
  clock, and keeps it waiting, at most `PORTED_WAITING` (4) beyond the one
  in progress, dropping one more as backlogged. At each reading its caller
  offers it, it first drops every waiting announcement past its deadline,
  unsaid, then brings up the oldest waiting once nothing is in progress and
  the device is not engaged with a person: no capture window open, no
  settled utterance awaiting its decision, no turn open. It then asks for
  the announcement's text to be said, owned by the announcement and not by
  a turn, with its `<volume/>` mark's gain for that speech. One is in
  progress at a time, across every route. A turn that begins cuts the one in
  progress; a wake's cut, by way of Barge, interrupts it; what became of its
  play ends it, and nothing cut or lost is said again. An announcement whose
  body carries `<listen/>`, played whole and not interrupted, asks to listen
  where its caller last told it a person was heard: it follows the playback
  reference with `//sansio/audible_end`, by the figures a turn's reply ends
  under, and once the announcement's audio is over asks capture to listen,
  with the audible span, unless the device is engaged by then; told of no
  place, it forgoes the request. It names the owner of a play, a turn or an
  announcement, for every library that carries one. It is handed readings of
  the host's clock and blocks of the reference, reads no clock and no frame
  of its own, and allocates.
- `//sansio/xvf3800_ctrl`, a sans-I/O library: the control protocol of the
  XVF3800, the chip on the reSpeaker Flex, over any transport, and the read
  of its state: firmware identity, routing and gains, seventeen registers in
  one pass.
- `//sansio/xvf_routing`, a sans-I/O library: the chip's output routing,
  which decides what the capture channels carry; read, written and read back,
  put back; what a routing says each of the first two capture channels of
  the Flex's six-channel image, and of Pollen's Reachy Mini six-channel
  image, carries; and the routing that puts the roles given for those two
  channels on them, the other four slots kept as the chip holds them.
- `//sansio/xvf_state`, a sans-I/O library: the chip's state read under a
  bound, over any transport: no transfer begins once a stop flag is set or a
  two-second budget has passed, and the outcome, read, cut short or failed,
  is stated as the frame log header records it.
- `//sansio/flag_words`, a sans-I/O library: a process's command line
  scanned for the flags it knows, each taking the next word as its value,
  into one slot per flag, with the refusals of a word that is not a flag it
  knows, a flag given twice, a flag with no value and a flag required and
  not given, in the same words for every process that uses it; a group
  given in part refused, and a value read as a decimal. A flag the caller
  names as one that may be given more than once is taken any number of
  times, its values kept in the order given, and is not refused as given
  twice. A flag the caller names as a switch takes no value and is given at
  most once.
  `//process/flex_capture` scans its own flags and `--settings` through it,
  and `//process/flex_assistant` its `--settings`.
- `//sansio/settings`, a sans-I/O library: a statement of a run's settings,
  a TOML document whose top-level tables are sections, each handed once to
  the reader that understands it. A reader takes each key by name as one
  kind of value (a string, a count that fits its type, a finite number,
  `"none"` or a number, true or false, an array of these); a key absent or
  of another kind is refused naming its path, `front_end.retain_frames` or
  `word[0].threshold`, with its value as TOML writes it. A key its reader did
  not take, and a section no reader took, are refused, but for a section the
  process names to be set aside, which is taken and read by nobody whatever
  it holds. Before any section is read, one key, `section.key` or
  `section[index].key`, is given a value written as one TOML value, as a
  command line overrides a key of the file; the key is then judged by its
  section's reader as a key of the file is; the section of such a key path
  is given on its own, in the same reading. Nothing has a default.
- `//sansio/wire_frames`, a sans-I/O library: the frames a recording holds
  and their encoding, the device–host connection frames and the wide frame
  that carries a capture.
- `//sansio/frame_log`, a sans-I/O library: the frame log's format, the one
  the legacy recorder writes: a header that describes the log and stamped
  records, written to any `Write` and read from any `Read`; a capture's
  stream framed and written as a log; and a log read back, checked against
  the stream's rules and summarised. A capture is recorded as a series of
  whole logs, `<run>-<record_id>-<seq>.flog`, which sort in the order written
  and share one `record_id`, each later file naming the one before in
  `rolled_from`. A file is closed once fewer than five largest records' room
  is left under the file size, so no file passes it; the budget is kept by
  deleting the oldest closed files before the next is created, so the closed
  files, the one being closed and a whole file more never pass it. A file
  size is at least eight largest records, 524,360 bytes, and a budget at least
  two files. A capture's header states, under `timebase`, the recorded
  stream's key, its clock's identity, the identity of the epoch every frame
  index in the file counts in, with the wall time it was first seen, and the
  host boot every monotonic reading is in; the stream's nominal rate is the
  hello's. A recording is read as one across its files: the files of one run
  ordered by `seq`, what their names say is missing before and between, and
  every join checked as each file is opened (the header's `record_id`,
  `rolled_from` and `timebase`, the hello and the description equal to the
  first file's, and the next file's first index where the file before ended);
  a refusal ends the walk after everything valid before it. A recording's
  summary states each file and how it closed, `rolled` among them, what is
  missing, and a file's summary figures over the whole recording. A file
  another series keeps beside a recording is named
  `<run>-<record_id>-<seq>.<kind>` and that series' extension, the recording's
  stem and a kind of lowercase letters and underscores, so that a recording's
  run and `record_id` find it.
- `//sansio/bus`, a sans-I/O library: what crosses an attachment to brenn's
  bus, as values: a hold, a text publish and its urgency, a delivery and its
  body, an attachment's facts and events, where an attachment stands and why
  one ended, and why a call failed, with whether a failed publish may have
  landed. It checks a channel name's shape, and names no type of brenn's.
- `//sansio/brain_codec`, a sans-I/O library: the bodies exchanged with the
  brain. It renders a wake, an utterance and an interruption as JSON, the
  three reports of what became of the brain's messages, `dropped`, `missed`
  and `restarted`, and the contract document that tells the brain what to
  send back; it reads a reply into speech and the marks lifted out of it
  (what turn it answers, a continuation, a request to listen, cues, volume,
  what speech over the reply does (`<barge speech="cut"/>` or `"off"`), how
  long the message stays worth acting on (`<lifetime s="N"/>`), and anything
  unknown), never failing. The contract states a message's default lifetime
  and the limit a marker is held to and, where its caller sends them, the
  three reports. A turn is named by a short token. An utterance carries
  `via`, what opened the window it was heard in: `wake`, `listen` or
  `barge`, the last with no wake word over a reply it cut. The contract's
  barge section, where its caller gives one, states the configured value,
  that a mark governs its own reply only, and whether the pod is deaf over
  its own playback. The contract's volume
  section states whether the caller's utterances carry a measured level;
  one that measures none tells the brain that the room is not measured. The
  turn pipeline's contract says that every utterance carries one.
- `//sansio/reply_volume`, a sans-I/O library: the volume state of one pod.
  It holds the operator's bounds, the standing volume and the automatic
  policy, refuses a start outside them, applies a message's volume mark whole
  or not at all, less each standing attribute a message published later
  already set, and says what it did, resolves the gain of one play from the
  standing volume, the play's own override and the room's level where one is
  given, with the reason the automatic term is what it is, and reports the
  state an utterance carries. It allocates nothing in any operation. The
  turn pipeline holds one: the mark of every reply and announcement the
  brain link reads, taken or refused, goes to it when it is read, each thing a turn
  asks to be said is asked for at the gain it resolves against the level
  `//sansio/room_level` said of the turn's utterance, an announcement's
  against the room as last heard when it comes up, and each utterance
  carries its state.
- `//sansio/brain_link`, a sans-I/O library: the brain link's own knowledge
  for a table of routes, each its channels: the replies channel and, where
  the route names one, the announcements channel, each held on its own and
  asked for again when it is not held; the contract document it publishes at
  each attachment until one is accepted, and the `restarted` report its
  caller hands it, published on every route the same way; where each
  outbound body goes and at what urgency, a `dropped` and a `missed` report
  to the route's utterances channel among them; and what each delivery and
  each call's outcome becomes.
  A text on a replies channel is a reply and one on an announcements channel
  an announcement, whatever its markup. Every hold resumes from the last
  row read, so what was published while it was down arrives, up to its push
  depth. Each message is given an age, from its publish or its scheduled
  release to the host's reading, and a lifetime, its `<lifetime/>` marker's
  held to a limit or a default; one older than its lifetime is refused, as
  is every row of a hold's first span of the run, which an earlier run may
  have acted on, and a row whose id it has read before is dropped. Where a
  later span may have lost rows it says so. It asks its caller for every
  subscribe and publish and says what happened; it holds no decision about
  a turn or an announcement.
- `//sansio/audible_end`, a sans-I/O library: when the audio of what a
  holder asked to be said is over on the playback reference. It keeps the
  span over which the reference was active, the inactive frames counted once
  everything the holder asked is settled, and the first reading at which it
  was, and says the audio is over once that count reaches `quiet_frames` or
  `audible_wait` has passed since that reading. The holder chooses which
  blocks are its own, says when it is settled, and decides what follows;
  the turn ledger holds one for a turn's reply. It reads no frame and no
  clock, and allocates nothing.
- `//sansio/turn_ledger`, a sans-I/O library: the one open turn, from the
  utterance that begins it to the end of its reply's audio. It takes grants,
  the gate's decisions, the brain's replies, what
  became of each thing it asked to be said and the playback reference's
  blocks, with time as an argument, and says what follows: the wake nudge,
  the dispatch, each segment and what to say of it, how
  the brain's part ended with a notice after a failure, where the reply was
  last audible, how the turn ended and, when the reply asked and played
  whole, a request to listen again. A turn's token is a tag of the run and a
  count. A dispatch while a turn is open supersedes it, and interrupts it
  and asks for its speech to be cut when its reply is in progress. The
  gate's notice for a failed wake is a turn of its own that supersedes the
  same way, dispatches nothing, and asks for the `untranscribed` notice to
  be said. It
  takes an interruption of a turn whose reply is in progress, estimates
  from the reference what of each play was heard when the turn ends, and
  hands the estimate to the next dispatch, or says it alone after a decline
  or a wait.
- `//sansio/transcript_requests`, a sans-I/O library: which utterances'
  transcripts are asked for, which are forgone, and when a transcript is
  ready to be decided on. Each utterance capture says is asked for at once;
  one whose audio cannot be lent is unmade, asked of nobody; one capture
  withdraws is forgone, a request whoever transcribes need not send. Answers
  come in the order asked: an answer passes over the forgone requests ahead
  of it as unanswered, a forgone request's own answer is stale, an answer
  before its utterance settled is held until capture settles the utterance
  or withdraws it, which drops the answer, and an utterance settled with
  its answer is due, taken for the gate with that answer by whoever holds a
  reading of the host's clock. It compares addresses for equality only,
  reads no frame and no clock, and allocates. `//process/turn_pipeline`
  runs it.
- `//sansio/wake_hint`, a sans-I/O library: which configured word's phrase
  goes to the speech-to-text service with an utterance, or none. It is told
  every claim of the wake scorer and keeps each word's latest saying, its
  first and last claims' ends no more than `saying_frames` apart, and
  whether another word was claimed near it. An utterance is sent with a
  phrase when its opening is a grant and its span starts at or before the
  grant's wake end (the utterances of a grant's first window: never a listen
  window's, a barge's or a window given back after a decline); exactly one
  word's latest saying holds that wake end, and that is the opening word;
  no other word was claimed within the contest distance of that saying
  while it was the word's latest; and no other word's latest saying lies
  within the window of the wake end, either side. The phrase is the
  opening word's, as configured. The window is
  `min(saying_frames, wake_tail_frames + release_frames − claim_lag_frames)`,
  the frames after a wake end up to which every claim is in hand when
  capture says the utterance, and the contest distance
  `max(window, ⌈saying_frames / 2⌉)`; `claim_lag_frames` is the wake
  scorer's 1 280. Under the two example files:

  | Example settings | `saying_frames` | `wake_tail_frames` | bound | window | contest distance |
  |---|---|---|---|---|---|
  | `flex_assistant` | 8 000 | 4 800 | 7 616 | 7 616 (0.476 s) | 7 616 |
  | `aec_beams_replay` | 6 400 | 8 000 | 10 816 | 6 400 (0.4 s) | 6 400 |

  The bound is `wake_tail_frames + release_frames − claim_lag_frames`, with
  `release_frames` 4 096 in both.

  So a command word run together with the wake word, ending within the
  window of its end, withholds the phrase, and one said later in the
  command does not. It holds two things: it never answers with a word
  other than the one whose claim the opening's wake end is, and it answers
  no phrase for a grant's first window where a second word's claim ending
  within the window of the wake end was handed in before the question.
  Both hold under one assumption, that claims of one stream are handed in
  by their wake ends to within the window: a showing of at most one of the
  scorer's chunks hands them in order exactly, and one of `n` chunks out of
  order by at most `n − 1`. Its known limits are all on the side of no
  phrase: the opening word claimed again more than `saying_frames` after
  its saying began, before the utterance is said, replaces the saying and
  no phrase is sent; a second word's claim near some claim of the opening
  word's saying and not near the kept one withholds the phrase; and where
  the window is below half of `saying_frames`, a second word's claim beyond
  the window and within the contest distance, in hand when the utterance is
  said, withholds it. It reads no frame and no clock, compares stream and
  epoch only, saves and restores its state, and allocates when built and
  not after. `//process/turn_pipeline` and
  `//process/wake_scoring_front_end` run it.
- `//sansio/alert_policy`, a sans-I/O library: which of a process's
  troubles is an operator alert, at what severity, with what title and
  body. A service's kind of trouble alerts on its first failure and again
  no sooner than a stated time later, stating how many went unalerted
  between; something that should not happen, the front end dropping audio,
  the capture losing it, stdout lost, a reply underrunning, a checkpoint not
  written or the chip's state not read, alerts once a run; a loss of the bus is alerted
  at the attachment after it, with how long it lasted; every ending on a
  failure is critical, and a bare exit status is alerted only when nothing
  before it said why. It answers every trouble it takes, raised or not and
  why not. It takes the time as an argument and allocates.
- `//sansio/operator_view`, a sans-I/O library: event lines, from a
  process's stdout and its turn record alike, turned into lines a person
  reads, each with its time in UTC and its family, and the run's health kept
  from them: fifteen items, each unseen, ok or in trouble with its figures,
  as a value and as text, with a line written whenever a state changes. The
  lines that come at the rate of the audio, and the steps between two that
  matter, are read into the health and not shown. The transcription item
  counts the transcripts asked, forgone because speech resumed, heard,
  failed and declined; a forgone request's stale answer and a transcript in
  hand that ends its utterance are told. Each line the card, the
  capture, the wake words, listening, the turns, the brain link, the bus,
  speech, playback, announcements, the record, alerts and the stop write is
  told as a sentence, a span of frames as seconds once the rate is known
  and a transcript or a reply whole; a line of any other name is shown
  plain, its fields in the order of their keys. A line it cannot read is
  shown and flagged, never hidden, and a new record id starts the health
  over. It reads no clock and names no line library, and allocates.
- `//io/alsa_pcm`, an I/O library: opens ALSA PCM devices, names the sound
  cards present, reads the kernel's clocks, captures a stream as input blocks
  and gaps, and plays frames through a playback stream that never holds its
  caller.
- `//io/alsa_mixer`, an I/O library: the playback elements of one sound
  card's simple mixer, found by name, checked against their range before
  any write, set with their playback switches on, and read back through a
  mixer opened anew. It names no type of the `alsa` crate in its interface.
- `//io/xvf3800_usb`, an I/O library: reads the XVF3800 over USB control
  transfers, with no USB library.
- `//io/xvf_route`, an I/O library: finds the chip behind a sound card and
  writes its routing, and nothing else, on two images: the reSpeaker Flex's
  six-channel USB image, `2886:0022`, and Pollen's Reachy Mini six-channel
  USB image, `38fb:1001` with six capture channels. Pollen's two-channel
  images share that id, so the caller hands in the channel count granted to
  its capture of the card's `hw:` device, and every other device is refused.
- `//io/xvf_device_state`, an I/O library: finds the USB device behind a
  sound card and, for an XVF3800, reads its chip's state under the bound,
  recording a card not on USB, another USB id, a node that will not open and
  a board replaced during the read each as its own outcome; no outcome
  refuses the capture.
- `//io/event_lines`, an I/O library: JSON event lines, one per event.
- `//io/capture_lines`, an I/O library: a capture's events as event lines,
  naming the directory, files and budget of a recorded capture and the device
  state its headers state, each file it rolls to and each it deletes.
- `//io/route_lines`, an I/O library: the chip's routing around a capture as
  event lines: read, worked out from the capture's roles and written where
  the chip holds another, then put back. A refusal and a routing not put
  back are returned to the caller with the reason and the detail their
  lines state.
- `//io/playback_lines`, an I/O library: the plays of a queue through a
  playback stream as event lines, each naming its source, a file or speech,
  and placed by the capture's position: each start, underrun and end, each
  play evicted or rejected, a failure, and each text synthesised or not,
  a text synthesised with the gain its clip was made at and the count of
  samples that gain saturated. It turns each of `//sansio/reply_playback`'s events and refusals into its
  line, so every process that plays through the queue writes the same.
- `//io/front_end_lines`, an I/O library: what a front end did as event
  lines: its configuration, the playback reference's level and activity
  block by block, the canceller's observations, depth and time over
  intervals, each discontinuity the stages were told of with what they
  flushed, and how it ended. Every line about frames carries stream, epoch
  and span, taken from the message's `brenn_stage::Addressed` envelope.
- `//io/wake_lines`, an I/O library: what a wake scoring said as event
  lines: its configuration (`wake_scoring_started`), each chunk's score
  (`wake_score`), each claim (`wake_claim`) and each crossing of the single
  microphone (`wake_crossing`), samples saturated under the gain
  (`wake_clipped`) and each reset (`wake_reset`); and what a wake policy
  and an arbiter said: their configuration (`wake_deciding_started`), each
  request (`wake_request`), each claim not acted on with its reason
  (`wake_dropped`), each grant (`wake_grant`) and each refusal
  (`wake_refusal`); and what the transcribing said: its configuration,
  `language`, `null` when not stated, `wake_phrase` and the wake hints'
  window, `hint_window_frames`, among it
  (`transcribing_started`), a settled utterance the ring no longer held
  (`utterance_unread`), each transcript with its confidence (`transcript`)
  or failure with its kind (`transcript_failed`), each with `hint_word`, the
  word the wake hints answered for the utterance or `null`, whose phrase is
  sent as `wake_phrase` says and not at all under `none`, and the transcript gate's
  decision (`transcript_gate`). Every line about frames carries stream,
  epoch and span, taken from the message's envelope. It states which of its
  lines two runs that cut the same frames differently agree on.
- `//io/pcm_lines`, an I/O library: the grant of a stream of either
  direction, as `capture_started` and `playback_started` both carry it.
- `//io/stop_signal`, an I/O library: SIGINT, SIGTERM and SIGHUP set a flag.
- `//io/panic_flag`, an I/O library: a panic on any thread is handed to the
  process's function, then to the panic hook installed before it, and then
  raises a flag that keeps the first panic's thread, place and message.
- `//io/frame_log_file`, an I/O library: frame logs as files, written,
  rolled from one file to the next, and read back and summarised by path; a
  recording selected from a directory (its only run, or the run named) or
  from its files, then walked or summarised as one. A directory is listed
  without the recorder's lock, so one being written can be read: its last
  file as far as it was written, a file deleted after the listing a failed
  open; and the first frame index a recording's surviving files state.
- `//io/capture_recorder`, an I/O library: records a capture as a series of
  frame logs in a directory, held under a byte budget by deleting the oldest
  recordings first, earlier runs' included, and touching no other file. It
  writes on a writer thread behind a bounded queue, so a slow destination or
  a roll costs measured gaps in the log and never a held-up capture; it ends
  the log itself when the destination runs low, a write fails, or a roll or a
  deletion fails. A directory is held by one recorder at a time.
- `//io/line_series`, an I/O library: event lines written as a series of
  files of one kind, `<run>-<record_id>-<seq>.<kind>.jsonl`, rolled between
  lines and held under a required byte budget by deleting the oldest files
  of that kind first, earlier runs' included, and touching no other file, so
  a series can share a recording's directory, each file it deletes handed to
  its caller with its length; and one run's files selected and read back
  line by line, a torn last line left out. A run whose oldest files are gone
  is selected from its first file present, which the selection states; a
  file missing between two present is refused. One writer per directory and
  kind is the caller's to keep. A series still being written is followed
  beside its writer, without a lock or a wait: the newest run or a named
  one, line by line as each lands, across rolls and into a later run, files
  deleted ahead of the reader and a file torn by a writer that died each
  said and passed over; and the newest run, or a named run's record id,
  found in a directory.
- `//io/line_tap`, an I/O library: lines read from a pipe, or any reader, on
  a thread of their own that never waits on its holder, so the pipe's writer
  is never held up; what a full hold or a line over its bound drops is
  counted and said before the next line handed, and the end of the input is
  never dropped; and the same lines, under the same rules, read on the
  caller's thread with nothing dropped for room (`LineReader`), for an
  input such as a regular file that has no writer to hold up.
- `//io/state_series`, an I/O library: saved states written as whole files
  of one kind, `<run>-<record_id>-<seq>.<kind>.state`, beside a recording.
  Each file is written under a temporary name and renamed into place, so a
  file under a series name is whole; before each write the oldest files of
  the kind are deleted, earlier runs' included, until those left and the new
  one fit a required byte budget, each deletion handed to its caller with
  its length, and a file longer than the budget alone is refused. A series
  is opened for one run, above every run of its kind in the directory, and
  refuses a run that is not, naming the highest run's file; opening it
  deletes the temporary files a cut-short write left. One run's
  files are listed with their lengths and read back. It touches no file of
  another kind, and one writer per directory and kind is the caller's to
  keep. The whole-file write and the deletion of what a cut-short write
  left are public on their own, without a budget, for a kind kept beside a
  recording under another extension; `//io/run_file` writes through
  them.
- `//io/block_relay`, an I/O library: hands a capture's blocks and gaps to a
  consumer on a thread of its own and never waits for it. A block the bounded
  queue cannot take, or that would overtake an event still waiting, is not
  taken, and the consumer is handed a loss of exactly its frames in its place;
  a consumer that fails, at a block or at its finish, or never returns ends
  the relay and is reported, and the capture goes on.
- `//io/http_post`, an I/O library: one endpoint of a service over plain
  HTTP. It posts bytes and reads the reply under a cap, within a budget to
  connect and a budget in all, and maps every way that fails onto a
  source's failure. It links no TLS stack, so it takes `http` URLs only,
  refuses a URL that holds user information, and uses no proxy.
- `//io/http_transcriber`, an I/O library: a transcriber over plain HTTP. It
  posts an utterance's audio to an OpenAI-compatible
  `/v1/audio/transcriptions`, as speaches serves it, through
  `//io/http_post`, and reads the reply.
- `//io/http_synthesiser`, an I/O library: a synthesiser over plain HTTP. It
  posts text to an OpenAI-compatible `/v1/audio/speech`, as speaches serves
  it, through `//io/http_post`, and reads the WAV reply as frames at the rate
  asked for.
- `//io/secret_file`, an I/O library: a secret read from a file, trimmed and
  never empty, refused if its mode lets other accounts read it (or, for a
  read-only payload, write it); its debug form shows only its length.
- `//io/settings_file`, an I/O library: a settings statement read from a
  file whole, as UTF-8, and parsed by `//sansio/settings`; every refusal
  names the path. The text it was parsed from is handed back beside it on
  request, from the same read.
- `//io/run_file`, an I/O library: one whole file a run keeps beside its
  recording, of a kind and an extension its caller names, saved once as
  `<run>-<record_id>-0000000000.<kind><extension>` and found again by the
  recording's run and `record_id`. The bytes are written by
  `//io/state_series`' whole-file write, under a temporary name and renamed
  into place, so a file under that name is whole; a file
  already there is refused, and so is a run with no recording file in the
  directory, before anything is written. A file lives as long as some file of its
  recording: each save deletes every other file of its kind whose run and
  `record_id` have no recording file left in the directory, and the
  temporary files of its kind a cut-short save left. It parses nothing, is
  under no byte budget, touches no file of another name or kind, and one
  writer per directory and kind is the caller's to keep.
- `//io/run_settings`, an I/O library: the text of the statement a run was
  given, saved once beside its recording as
  `<run>-<record_id>-0000000000.settings.toml` through `//io/run_file`, and
  found again by the recording's run and `record_id`. It moves the text and
  parses nothing; a copy it finds that is not UTF-8 is refused.
- `//io/run_heads`, an I/O library: the statement of the wake heads a run
  scored with, saved once beside its recording as
  `<run>-<record_id>-0000000000.heads.json` through `//io/run_file`. One
  JSON document: for each word, in the order stated, its `name`, its head's
  `model` as the statement wrote it, the `path` the run read it from (that
  made absolute against the working directory, no link resolved) and the
  `sha256` of the bytes that scored; an empty list where the run scored no
  wake word. A file that is not that document is refused naming its path. It
  joins a run's words with their digests, and checks a run's statement
  against the heads a later scoring of its recording uses: the same where
  every name and digest is equal, `model` and `path` not compared; a
  difference naming the first word that differs, or the two counts; no
  statement at all; or a run that scored nothing, which nothing differs
  from.
- `//io/wake_head_files`, an I/O library: openWakeWord wake heads read from
  files, each whole and once, with each file's SHA-256, and the front of
  the two graphs from `//sansio/openwakeword_graphs` with those heads built
  over its seed, loaded as often as asked from the bytes read. A file that cannot be
  read, and a head the scorer refuses at load, its bytes no graph or the
  graph not a head's shape, is refused naming the head's index and path.
- `//io/bus_attachment`, an I/O library: an attachment to brenn's bus as a
  remote, over brenn's blocking client, with TLS on rustls. It holds the
  attachment up and reconnects, subscribes and unsubscribes, publishes text,
  and hands over deliveries, every attachment and detachment, and where it
  stands, and raises an operator alert of a stated severity with a title and
  a body on a live attachment granted the alert plane; an alert handed off
  is not confirmed, and none is held across a detachment. Its parameters
  are read from a token file, refused if other accounts can write it, and an
  optional certificate file.
- `//io/brain_bus`, an I/O library: the brain link carried over an
  attachment. Each call the link asks for runs on a thread of its own, so a
  slow answer holds up no read; its caller pumps it. For a caller that holds
  the link elsewhere, its two halves stand alone: `Calls`, each call on a
  thread of its own with its answer handed to the caller's closure, and
  `Reader`, one thread handing every event and then the end to the caller's
  closure.
- `//io/alert_bus`, an I/O library: a process's troubles raised as operator
  alerts on an attachment. One thread takes each trouble sent to it, asks
  `//sansio/alert_policy`, raises what the policy says, one alert at a time
  in the order sent, and hands back what became of each trouble, raised or
  not; its lines, `alert_handed_off`, `alert_not_handed_off` and
  `alert_not_raised`, carry the whole alert.
  Finished, it tries every alert still queued before it joins.
- `//io/brain_lines`, an I/O library: what the brain link says, as event
  lines: an announcement read as `brenn_announcement`, a message refused as
  `brenn_delivery_refused` with its reason, `replayed` or `expired`, its age
  and its lifetime, a stretch that may have been missed, or messages the
  bus dropped while attached with their count, as `brenn_missed`,
  a row dropped as `brenn_delivery_dropped` with its reason, `seen`
  among them, and the publish of a report, `brenn_restarted_published` or a
  failure such as `brenn_dropped_publish_failed`.
- `//io/turn_lines`, an I/O library: the turn's record as event lines. Its
  header, `turn_record_started`, and each outside input the turn pipeline
  took, `turn_input`, with its frame stamp and its reading of the host's
  clock, are written and read back equal, transcripts and deliveries whole
  and floats to the last bit; so is `turn_checkpoint`, a checkpoint's
  place: the header restated, the checkpoint's number, the file its state
  was handed to, the capture index and the count of discontinuities it
  stands at, and the state's length. Any other line reads back as its
  event name.
  It also writes the lines for the turn pipeline's requests to transcribe,
  to forgo a transcript, to subscribe and to publish, an utterance not lent
  and a listen not placed, one line for each message of the transcript
  requests, `transcript_ask` to `transcript_ready`, and
  one line for each message of the turn ledger, replies and the utterance
  bodies published whole; one line for each message of the announcements
  stage, `announcement_taken`, `announcement_dropped`,
  `announcement_expired`, `announcement_began`,
  `announcement_say`, `announcement_cut`, `announcement_interrupted`,
  `announcement_ended`, `announcement_listen` and `announcement_forgone`;
  every line that names a play's owner names it by
  `turn` or by `announcement`, never both; and, for the process's own lines, a file of the
  record deleted to keep its budget, a checkpoint file written, deleted to
  keep its budget or not written, and a live pipeline's whole
  configuration, `turn_pipeline_started`, with the token file's path and
  never the token, `assistant_stopping`, a process stopping its
  capture of its own accord, with why, `assistant_not_started`, a process
  ending before its session, with why, the refusal and the exit status, and
  `assistant_panicked`, a thread's panic, its name, place and message. A
  request to transcribe is recorded as the utterance's address, never its
  samples.
- `//process/flex_capture`, a process: captures every channel of an XVF3800
  card whose routing `//io/xvf_route` writes, a reSpeaker Flex on its
  six-channel USB image or a Reachy Mini on Pollen's, and reports the stream's gaps, late runs
  and levels as event lines until told to stop. It routes the chip to the
  roles it is given for channels 0 and 1, writing only where the chip holds
  another routing, and puts the earlier routing back after. Before the
  stream starts it reads the chip's state once, within 3.01 s, and states
  what it read, or why it could not, in every file's header and in
  `capture_started`; no outcome of that read stops the capture. It always
  records the capture, as a series of frame logs in the directory it is given,
  under the byte budget and the file size it is given, and reports each new
  file and each deletion as event lines. Its settings are a statement, a
  TOML file given with `--settings <FILE>`: `[card]` and `[recording]`,
  `//process/flex_card`'s, required, and the sections below where given; a
  section or key it does not read is refused, exit 2. It is told the
  stream's key and its clock's identity, `recording.stream_key` and
  `recording.clock_id`, the same at every start;
  it mints a new epoch identity at each start and reads the host's boot
  identity, and every header states all four. Given a WAV file, it plays it through the card it
  captures from, once or at stated times, and reports each play as event
  lines. Given a text and a text-to-speech service, `--say`, `--say-url`,
  `--say-model` and `--say-voice`, all or none, it synthesises the text
  once through `//io/http_synthesiser` before the capture opens and plays
  it the same way at `--say-at`'s times. The file's plays and the text's go
  through one `//sansio/reply_playback` queue, in the order of their
  starts: a start reached while a play runs waits its turn, two at most.
  Given the front end's sections, all or none, it runs
  `//process/aec_beams_pipeline` behind the capture through
  `//io/block_relay`, on a thread of its own that the capture never waits
  for. Two of the sections, and their reader, are
  `//process/aec_beams_front_end`'s: `[front_end]`, `cancelled_stream_key`
  and `beams_stream_key`, `canceller_partitions` and `canceller_drift`,
  `array_mics` and `array_spacing_frames`, `beam_angles_deg`,
  `retain_frames`, `reference_block_frames` and `reference_floor` (the
  block over which the reference's level is said, and the mean square
  above which a block of it is active), and `[front_end_lines]`, `detail`
  (`"summary"` or `"messages"`) and `out`; the third, `[relay]`,
  `queue_blocks` (at least 2) and `stall_frames` (above 0), is `//process/flex_card`'s. A block the relay drops is not handed to the
  front end, and its `front_end_discontinuity` says why:
  `dropped_queue_full`, the queue had no free place, or
  `dropped_catching_up`, notices of earlier drops or of the capture's
  gaps were still waiting for a place before it, and a block is taken only
  after them, though it may itself have found a free place.
  `front_end_stopped` counts the two, `blocks_dropped_queue_full` and
  `blocks_dropped_catching_up`, and their `frames_dropped`. While the
  capture runs, `front_end_dropped` states the drops at the end of each
  `capture_level` interval in which the relay dropped a block, and once
  more before `front_end_stopped` for what the last interval left: the
  capture's positions bounding the stretch, `since_frame` and `at_frame`,
  the blocks dropped with the queue full and catching up,
  `blocks_queue_full` and `blocks_catching_up`, and their `frames`. The
  recording keeps each dropped block's audio with its cause beside it, in
  capture schema 3. `front_end_started`, `front_end_dropped`,
  `front_end_failed` and `front_end_stopped` go to stdout with the capture's
  lines; `front_end_depth`, `front_end_discontinuity`, `front_end_time` and,
  with `messages`, a `front_end_observation` per microphone per block and a
  `front_end_reference` per block of the reference's go to the file
  `front_end_lines.out` names, appended to. A front end for which no
  block is taken for `relay.stall_frames` frames of offered blocks, because
  it is blocked or does not keep up with the capture, is given up, its
  thread left to itself: `front_end_failed` says so with the figure, and
  `front_end_stopped` ends `stalled`. The figure is to be well above the
  front end's longest call, since the catching up after a call is counted
  with it; the example's 160000 is ten seconds at 16 kHz.
  A front end that fails, stalls at the stop or is given up leaves the
  capture and its record running and makes the exit status 1. Given `[wake]` and one `[[word]]` or more too, together and only with
  the front end's sections, it scores every beam and microphone `wake.mic` for
  each word, by the head in the file the word's `model` names (a head that
  cannot be read or is refused exits 1 before anything is touched, naming
  `word[<i>].model` and the path), through `//process/wake_scoring_front_end`, on the front end's
  thread: `wake_scoring_started` follows `front_end_started` on stdout, and
  `wake_score`, `wake_claim`, `wake_crossing`, `wake_clipped` and
  `wake_reset` go to the lines file among the front end's lines, at the point
  each was said; `front_end_time` then includes the scorers. A wake
  configuration that cannot run, a retention that cannot take one 20 ms
  period among them, is a usage error, exit 2. A scoring failure
  fails the front end as any failure does. Every run saves beside its
  recording the heads it scores with, `<run>-<record_id>-0000000000.heads.json`
  through `//io/run_heads`, once the recording's series is open and before
  the front end starts: each word's name, its `model` as stated, the
  absolute path the head was read from and the SHA-256 of the bytes read,
  or, without the wake sections, an empty list, as the run scores no wake
  word. It is under no budget and is deleted by a later run's save once no
  recording file of its run is left; a run that cannot save it is
  `capture_failed`, reason `open`. Given `[deciding]` of
  `//process/wake_scoring_front_end` too, only with `[wake]`, it decides the beams' claims into wake requests and has each
  ruled on by the arbiter for its one source: `wake_deciding_started`
  follows `wake_scoring_started` on stdout, and `wake_request`,
  `wake_dropped`, `wake_grant` and `wake_refusal` go to the lines file.
  Given `[listening]` too, only with `[deciding]`, each granted address opens a window of
  `//sansio/utterance_capture` on the granted beam, read by the speech
  scorer from the beams' ring: `listening_started` follows
  `wake_deciding_started` on stdout, and the ten kinds of
  `LISTEN_EVENTS` go to the lines file; an utterance ends in its line.
  Without them a grant ends in its line. A live run and
  `//process/aec_beams_replay` over its recording with the same sections write
  the same `wake_score`, `wake_claim`, `wake_crossing`, `wake_clipped`,
  `wake_reset`, `wake_request`, `wake_dropped`, `wake_grant`,
  `wake_refusal`, `front_end_reference`, `front_end_observation`,
  `front_end_depth` and `front_end_discontinuity` lines, in order, without `ts_ms`, but where the
  replay's limits stand: a recording whose first files were pruned, blocks
  the recorder dropped, and a front end that failed or did not stop
  cleanly. The lines file is never rotated and is outside
  `recording.budget_bytes`: with the wake sections it takes a `wake_score` line
  for every 1280-frame chunk of every scored channel, 75 lines a second with
  five beams and one microphone at 16 kHz, whatever `front_end_lines.detail`
  says. It reads no `[transcription]`. Its own flags, `--play`,
  `--play-at`, `--say`, `--say-url`, `--say-model`, `--say-voice` and
  `--say-at`, stay on its command line; `process/flex_capture/settings.example.toml`
  is a whole statement, commented key by key. The binary embeds openWakeWord's front, its two graphs, through
  `//sansio/openwakeword_graphs`, reads each word's head through `//io/wake_head_files`, and links ONNX
  Runtime, so it starts only where `libonnxruntime.so.1` is found through
  its runfiles and a C++ runtime is installed, with or without the wake
  sections. Its account
  must be able to open the chip's USB device node,
  `/dev/bus/usb/<bus>/<address>`, read-write.
- `//process/flex_assistant`, a process: a voice assistant on a reSpeaker
  Flex. It owns the card through `//process/flex_card`'s session, as
  `flex_capture` does, and records every channel; behind the capture it
  runs `//process/turn_pipeline` through `//process/turn_front_end`'s
  `Live`, which writes the turn's record beside the recording, and its
  workers answer the pipeline's requests on threads the capture never waits
  for: a transcriber and a synthesiser over HTTP and brenn's bus. Beside the
  capture it plays each reply through the card, and stops it there when
  the wake word is granted over it or a new command supersedes its turn.
  It speaks only when spoken to, except for what the brain publishes on the
  route's announcements channel, where one is set: such an announcement is
  said once nobody is talking to the device or being answered, and is cut
  by the wake word or by a turn that begins. A reply, or an announcement,
  that ends in `<listen/>` keeps the microphone open for
  `turn.listen_wait_frames` once its audio is over, so the person can answer
  without the wake word; an announcement's listens where the wake word was
  last heard, and not before one has been. A reply published for no turn
  pending is dropped and never said; the announcements channel is where
  speech nobody asked for goes. Every `turn_record.checkpoint_every_frames`
  it saves its pipeline's whole state beside the record through
  `//io/state_series`, a checkpoint a replay can start from.
  Its settings are one statement, given with `--settings <FILE>`, every
  section of it required, each a library's; a command line or a statement
  not understood, or a configuration the pipeline refuses, is exit status 2
  before anything is opened, and a bus that will not attach within
  `bus.first_attach_ms` is
  exit status 1 before the card is looked for. A pipeline that ends, a
  playback stream that dies and a bus attachment over for good each stop
  the capture with exit status 1, the last after `assistant_stopping`.
  Once the bus is attached, its troubles are raised as operator alerts on
  the attachment through `//io/alert_bus`, as `//sansio/alert_policy`
  decides, under `[alerts]`. It
  and `flex_capture` cannot hold the card together. It embeds openWakeWord's
  front, reads each word's head from the file its `model` names, and links
  ONNX Runtime, as `flex_capture` does.
- `//process/frame_log_summary`, a process: prints what one frame log holds
  as one JSON line, or with `--recording [--run <N>] <dir | log...>` what one
  recording holds, read across its files.
- `//process/wake_score`, a process: runs `//sansio/openwakeword_embeddings`
  and `//sansio/openwakeword`, through `//process/wake_scoring_pipeline`'s
  `ChannelScorer`, over one named channel of a recorded 16 kHz, 16-bit frame log, optionally at a gain,
  scored by the wake head in the file its required `--head <FILE>` names
  (none exits 2; a file that cannot be read, or a head the scorer refuses at
  load, exits 1 naming the path, before the recording is opened), and prints as event lines every score, every fire at the threshold it is
  given, every restart of the scorer at a loss or a jump, and a summary, each
  position a frame index of the recording. Its first line, `stream`, states
  the recorded stream's key, clock, nominal rate, epoch and host boot and the
  channel scored, so the lines together give the full address of what was
  scored; a recording whose header states no `timebase` is refused. Its
  threshold and gain are read by the checks the wake sections' reader
  makes, so a gain
  whose factor is not finite and above zero is refused, and its samples are
  gained by `//sansio/audio_input`. It embeds openWakeWord's front, its
  two graphs, through `//sansio/openwakeword_graphs`, and reads the head
  through `//io/wake_head_files`. It finds no run and compares the head with
  nothing: the heads a run scored with are stated in its heads file,
  `<run>-<record_id>-0000000000.heads.json` beside the recording, each
  word's name, `model`, absolute path and SHA-256, which say where the head
  to give `--head` is found and whether the file found is it.
- `//process/aec_beams_replay`, a process: replays a recording
  `flex_capture` made through the front end, given a statement with
  `--settings <FILE>`, `[--run <N>]`, `[--unchecked-heads]` and the
  recording as `frame_log_summary --recording` names one. `[front_end]` and
  `[front_end_lines]`, `//process/aec_beams_front_end`'s, are required; a
  section it does not read, `[card]`, `[recording]` and `[relay]` among
  them, is refused, exit 2. `process/aec_beams_replay/settings.example.toml`
  is a whole statement, commented key by key. The front end's
  `front_end_reference`, `front_end_observation`, `front_end_depth` and
  `front_end_discontinuity` lines go to the file
  `front_end_lines.out` names, and are a live run's line for line with
  `ts_ms` removed; stdout carries `replay_started`, `front_end_started`
  without `queue_blocks`, `replay_limit` and `replay_ended`. A recording with
  files absent between two present ones is refused. What a replay cannot
  reproduce: a live front end that failed, and a relay or recorder that
  stalled at the stop, leave no mark in the recording, so the replay goes on
  past where the live lines end and cannot say so; after a `writer_backlog`
  loss, which a `replay_limit` states, the replay differs. A drop's cause is
  the live run's as the recording states it; a block the recorder dropped
  is `dropped_by_recorder`, and a drop in a recording of capture schema 1
  or 2, which states no cause, is `dropped_cause_not_recorded`, where the
  live run's line said its cause. After a missing
  prefix, also stated, the replay starts at the first surviving index and
  differs from the live run to the end, whatever the canceller learns: every
  discontinuity line is the live run's in count, order, cause, stream, epoch,
  span and `frames`, and its flushed spans are too but at the first
  discontinuity and at any before the replay's first audio; observation
  spans differ until the first loss after the first surviving index, because
  the canceller's block grid starts where its input starts; observation
  figures and depth
  lines differ to the end; reference lines differ until the first
  discontinuity after the replay's first audio, for the same reason, and
  are the live run's whole from it on. Such a replay is compared with its
  live run on its discontinuity lines, and on its reference lines from that
  discontinuity. With `[wake]` and one `[[word]]` or more of
  `//process/wake_scoring_front_end`, given together, it scores every beam
  and one captured microphone for each word, by the head in the file the
  word's `model` names (a head that cannot be read or is refused exits 1,
  naming `word[<i>].model` and the path). The heads read are checked
  against the run's heads file, through `//io/run_heads`, once the
  recording is selected and before it is walked, as `turn_replay` checks
  them: by each word's name and digest in word order and not by path. The
  heads file is looked for beside the selection's first file, under the run
  and `record_id` its name states. Heads that differ, in count, name or
  digest, are exit 2, naming the word and both heads' paths and digests; a
  recording with no heads file, as every one made before the file was saved
  is, is exit 2, naming the run and the file; one file whose name is no
  series name states no run, and is exit 2; a heads file that cannot be read
  or is malformed is exit 1. A heads file stating no word, as a
  `flex_capture` run without the wake sections saves, is no difference: the
  replay scores and says once on stderr that the run's heads were none.
  `--unchecked-heads` skips the check, and the heads file is not opened;
  without the wake sections nothing is checked and the flag changes
  nothing. `wake_scoring_started`
  follows `front_end_started` on stdout, and the wake lines go among the
  front end's, each `front_end_discontinuity` followed by one `wake_reset`
  per scored stream. A beam's fire is a `wake_claim`, the microphone's a
  `wake_crossing`. With `[deciding]` too, only with `[wake]`, the claims
  are decided and ruled on as
  `flex_capture` decides them, `wake_deciding_started` follows
  `wake_scoring_started`, and `wake_request`, `wake_dropped`, `wake_grant`
  and `wake_refusal` go among the wake lines. With `[listening]` too, only
  with `[deciding]`, it listens after
  each granted address as `flex_capture` does, `listening_started` follows
  `wake_deciding_started`, and the listening's lines go among the rest. With
  `[transcription]` too, `url` (an `http` URL), `model` and `wake_phrase`,
  and optionally `language`, which goes with every request, only with
  `[listening]`, each
  settled utterance is read back from the beams' ring and sent to the
  speech-to-text service they name through `//io/http_transcriber`, with
  the phrase of the wake word that opened it where `//sansio/wake_hint`
  answers one, and
  ends in a transcript and the transcript gate's verdict:
  `transcribing_started` follows `listening_started`, and `utterance_unread`,
  `transcript`, `transcript_failed` and `transcript_gate` go among the rest.
  Such a replay waits on the service and is as repeatable as it is; it
  needs a `front_end.retain_frames` of the longest utterance to be read plus about
  21 000 frames, and an utterance the ring does not hold is
  `utterance_unread`. `flex_capture` does not take `[transcription]`.
  The front end's lines are the
  same with the wake sections and without. A scoring replay needs `front_end.retain_frames` at least the stages'
  lags plus the wake heads' reach back (31 840 frames for a head of 16
  embeddings, 1 280 more for each embedding more) plus the frames of the longest
  block handed, since a claim's level is read from the beams' ring over the
  claim's span. It embeds the three openWakeWord graphs and links ONNX
  Runtime, with the wake sections or without: it starts only where
  `libonnxruntime.so.1` is found through its runfiles and a C++ runtime is
  installed.
- `//process/turn_replay`, a process: replays a recording
  `flex_assistant` made, with its turn record, through a fresh turn
  pipeline, given `--recording <DIR>`, `--record-out <FILE>`,
  `[--settings <FILE>]`, `[--set <KEY>=<VALUE>]...`, `[--run <N>]`,
  `[--from-frame <INDEX>]` and `[--unchecked-heads]`. The directory holds
  the recording and, beside it, the turn record, the checkpoints, the run's
  saved settings and its heads file of the same run and `record_id`. It starts at the run's start or at a
  checkpoint, with the pipeline restored from its state, as the paragraph
  on replaying a run below says; `--from-frame` asks for the latest usable
  checkpoint at or before a frame of the recording's clock. Its statement
  is the file `--settings` names or, without it, the run's own copy, found
  through `//io/run_settings`; either is a live statement as it stands.
  Each `--set` gives one key, `section.key` or `section[index].key`, one
  TOML value, in order. `[card]`, `[recording]` and `[relay]` are set aside
  unread, and a `--set` of a key of theirs is refused; every section of a
  live turn pipeline is required, read by `//process/turn_front_end`, and
  any other is refused, exit 2. No `--settings` for a run with no saved
  copy is exit 2, naming the run and `--settings`; a copy that cannot be
  read is exit 1. `process/flex_assistant/settings.example.toml` reads
  whole, and `turn_replay`'s crate documentation says what a replay uses
  of a statement and what it reads and uses for nothing: it asks no
  service and opens no device. The pipeline is built over the recorded
  stream, with the pod the recording's hello names, the period its header
  grants as the longest block, and the record's tag. The replay's turn
  record goes to the file `--record-out` names, created new, and is the
  run's line for line with `ts_ms` removed when the statement is the run's,
  from a checkpoint after the checkpoint's line;
  stdout carries `replay_started`, `turn_replay_started`, `replay_limit` and
  `replay_ended`, the first two stating `from_frame` for a start at a
  checkpoint. A run with neither its start nor a usable checkpoint is
  refused, exit 1, as is a record that disagrees with its recording and a
  `--record-out` that exists; a statement the checkpoint's state does not
  take is exit 2. A word's head that cannot be read or is refused is exit
  1, naming `word[<i>].model` and the path, before the recording is read.
  The heads read are then checked against the run's heads file, through
  `//io/run_heads`, before the recording is walked, as the paragraph on
  replaying a run below says: a recording with no heads file and heads that
  differ from the run's are exit 2, a heads file that cannot be read is exit
  1, and `--unchecked-heads` skips the check.
  It embeds openWakeWord's front, its two graphs, reads each word's head
  from the file its `model` names, and links ONNX Runtime.
- `//process/turn_watch`, a process: shows a person what
  `flex_assistant` is doing, or did, from its event lines, through
  `//sansio/operator_view`: its stdout, read from standard input through
  `//io/line_tap`, through the tap from a pipe and whole from a regular
  file, and its turn record, followed through `//io/line_series`
  in the directory `--record-dir` names, the newest run's and each later
  one's, or one `--run`'s. `--stdin`, `--past` and `--then` are required:
  whether standard input is read, whether the lines already there are shown
  or only read into the health, and whether it follows or exits after them
  and the health block. It opens no device, asks no service and links
  neither ONNX Runtime nor libasound. Running the assistant below says how
  it is used.
- `//process/brain_probe`, a process: attaches to brenn's bus as a remote,
  by hand, against a real server. `--attach-only` reports the attachment's
  facts; `--say` runs the brain link for one route, sends a wake and an
  utterance, and writes every line until a reply to its own turn, one the
  link does not refuse, that is not continued;
  `--publish` makes one text publish, standing in for a brain on a test
  server. It opens no device.
- `//process/aec_beams_pipeline`, glue as a library: the front end's first
  pipeline. It retains a capture stream's microphones and playback reference
  in rings, runs brenn-acoustics' activity stage over the reference, its
  echo canceller over both and fixed beams over the cancelled microphones,
  and retains both outputs. Blocks, the capture's gaps and frames its driver
  did not hand over go in; the four retained streams, the reference's level
  and activity over each block of a length and above a floor its caller
  configures, the canceller's observations and each discontinuity,
  each a `brenn_stage::Addressed` under stream, epoch and span, come out.
  Each call is given a `Tap`, which is shown the four rings wherever frames
  were written, before any ring restarts, so that a reader inside the call
  misses no frame. It reads no clock and allocates nothing after
  construction.
- `//process/wake_scoring_pipeline`, glue as a library: openWakeWord scorers
  over every channel of a stream of beams and over one channel of a stream
  of microphones, the single-microphone detector, on one set of loaded
  graphs, shown the streams through any `FrameSource<f32>` and converted to
  16 bits at a gain. It scores one word or more, word `i` by head `i` of the
  graphs, each armed at its own threshold, over one front and one ring of
  the heads' embeddings per channel, the front's embeddings handed to the
  heads one chunk at a time by a `ChannelScorer`, public for a caller that
  scores one channel without the claims; a word named twice, or a count of heads unlike
  the count of words, is refused. Its timing and its reach back are figures
  of the heads loaded. Every chunk's score of each word, every saturation, every reset at a
  discontinuity or a new epoch, a `//sansio/wake_claim` claim for each fire
  on a beam (with the beam's direction and its level over the audio the
  score read) and a crossing for each fire on the microphone, which never
  claims, come out under stream, epoch and span. What it says of one channel
  does not depend on how the frames are cut into calls. It names nothing
  under `io/`, reads no clock and allocates.
- `//process/flex_card`, glue around a device as a library: what every
  process that owns a reSpeaker Flex shares. Today the reader of the
  `[card]` and `[recording]` sections, every key required but the optional
  playback mixer and roles the chip cannot carry on channels 0 and 1
  refused, into the card's arguments, and of `[relay]`,
  the relay's queue; the recording's header, written under the caller's program name;
  and the capture loop, `run`, which records every block, writes the
  capture's lines, runs a process's step beside the capture on its thread
  (`Beside`, whose halt stops the capture, and which is told at the end of
  each `capture_level` interval, and once more before its stop, of the
  front end's drops and of the gaps written since) and its consumer behind it on a
  block relay (`Front`, whose end the capture goes on past or stops at, as
  the process says); and `session`, the whole order from the record's
  directory, the boot identity, the epoch, the card, its playback mixer
  when given, its playback device when asked for, the chip routed to the
  card's roles where it holds another routing, and its state, to the recording's
  series, the loop and the routing put back, which hands the process the
  epoch, the timebase, the recording's identity and run, the directory, the
  grant and the playback device once the series is open, and runs what the
  process builds from them. `run` and `session` return how the session
  ended, `Ended`: every failure it ended on, in the order its line was
  written (the capture's, the routing's, the playback's before the capture,
  the front end's, a halt beside, a routing not put back), from which the
  exit status follows. It links `//io/alsa_pcm` and `//io/alsa_mixer`.
  `//process/flex_capture` and `//process/flex_assistant` read their card
  sections through it and run their whole
  session on the card through it.
- `//process/aec_beams_front_end`, glue as a library: what every process
  that runs `//process/aec_beams_pipeline` shares. The reader of the front
  end's sections, `[front_end]`'s ten keys and `[front_end_lines]`' two,
  also apart, and the pipeline's configuration from the ten as a value; the pipeline built
  from them over a captured stream whose key and clock its caller states;
  and the consumer, a `//io/block_relay` consumer, that hands the pipeline
  blocks, gaps and losses in the one epoch it is told and writes what the
  pipeline says as `front_end_reference`, `front_end_observation`,
  `front_end_depth` (over
  intervals of 10 s of the captured clock), `front_end_discontinuity` and
  `front_end_time` lines, with what `front_end_started` states. Its
  `handed_with` runs a follower behind the pipeline, shown the rings and
  told what the pipeline says, on the front end's lines. Its
  `replay` reads a recording back through that consumer under the stream
  key, clock and epoch the recording states: audio as blocks, a block the
  live front end dropped as a drop of its recorded cause
  (`dropped_cause_not_recorded` before capture schema 3), a loss the
  recorder wrote as `dropped_by_recorder`, a capture's loss as a gap of its
  cause; it writes `replay_started`,
  `replay_limit` where the replay stops being the live run's (a missing
  prefix, a `writer_backlog` loss) and `replay_ended`; its `replay_with`
  drives the same way any consumer made over the recorded stream. It opens no device
  and no file: the lines' writers and the recording's readers are its
  caller's.
- `//process/wake_scoring_front_end`, glue as a library: what every process
  that runs the wake scoring behind the front end shares. The reader of the
  wake sections: `[wake]`, `gain_db` and `mic` (the microphone the
  single-microphone detector scores), and one `[[word]]` or more, `name`
  (not empty; the word's name on every line), `model` (not empty; the path
  of the word's head, which the process that loads the models reads, and
  the reader opens no file), `phrase`, `threshold`,
  `meaning` (`"address"` with a `route` that is not empty, or `"command"`
  with a `channel` that is not empty) and `level_floor_db` (`"none"`, or the decibels against full scale
  of the mean square below which a claim is dropped), given together; the
  threshold and decibel parses and the decibel factor `wake_score` shares;
  `[deciding]`, only with `[wake]`, `saying_frames` (above zero, frames of
  the captured stream's clock: claims whose spans end within that many
  frames of the first are one saying; refused where, with the beams and
  `front_end.retain_frames`, more claims could be pending than the policy
  holds) and `source` (this process's source, a whole number that fits a
  `u32`); `[listening]`, only with `[deciding]`, none with a default; and
  the consumer, built before
  anything is opened
  and started in an epoch, a `//io/block_relay` consumer and a replay's,
  that runs the front end with `//process/wake_scoring_pipeline` behind it:
  the beams and the captured microphones are read inside each of the
  pipeline's calls, wherever frames were written, and every discontinuity
  is followed by a `wake_reset` per scored stream over its span, on the
  front end's lines. With `[deciding]` it hands each beam's claim to
  `//sansio/wake_policy`, states after each scoring of the beams that every
  claim ending at or before the beams' end less the scorer's lag has been
  handed in, tells the policy of each discontinuity, and hands each request,
  under the epoch it was told and the source `deciding.source` names, to
  `//sansio/wake_arbiter`'s arbiter for that one source, writing each thing
  either says as its line; a claim the policy refuses fails the consumer as
  a scoring failure does. With the wake sections, `front_end.retain_frames` must be at least
  the stages' lags plus the wake heads' reach back (31 840 frames for a head
  of 16 embeddings, 1 280 more for each embedding more) plus the frames of
  the longest block handed; a retention that takes no block is refused when it
  is built, and a block too long for the retention when it is handed.
  `[transcription]`, `url`, `model`, `wake_phrase` (`"prompt"`,
  `"hotwords"`, `"both"` or `"none"`: the parts the phrase of the wake word
  that opened an utterance is sent as) and the optional `language`, only
  with `[listening]`, has its reader here; a `language` of nothing but white
  space, or a `wake_phrase` of another string, is refused naming its key, and
  so is a word's `phrase` with no letter or digit or of more than 1024
  bytes; given a `//sansio/transcript` transcriber its caller built,
  the consumer transcribes each settled utterance's beam, at the listening's
  gain, once, with the phrase `//sansio/wake_hint` answered when capture
  said the utterance, passes the transcript or the failure through
  `//sansio/transcript_gate`, and writes both, a settled utterance still
  waiting at the consumer's finish included. A call of the consumer then
  blocks for as long as the transcriber takes.
- `//process/turn_pipeline`, glue as a library: the turn. It runs
  `//process/aec_beams_pipeline` and `//process/wake_scoring_pipeline`
  behind it, and calls the wake policy, the arbiter, `//sansio/barge`,
  utterance capture with the speech scorer, the transcript gate,
  `//sansio/turn_ledger`, `//sansio/brain_link` and
  `//sansio/announcements` in one fixed order, routing what each says to
  the next. A grant goes to Barge first; a cut it says leaves as a request
  to cut the owner's speech and goes to the ledger as the turn's
  interruption, or to the announcements stage for an announcement. At each
  reading of the time it offers the announcements stage what it reads off
  the listening, the transcript requests and the ledger, deciding nothing from
  it; a turn's start goes to the stage too, and so do each grant's stream,
  channel and direction, as where a person was last heard. An
  announcement's listen request is placed as a turn's is, and a listen
  request of either that opens no window is said unplaced, naming its
  owner. While a turn's reply is in progress whose value in Barge is `cut`
  and no window is open, it scores speech on the channel the turn's
  utterance was heard on with the one speech scorer (a watch) and hands
  each probability to Barge; a cut by speech is asked of what plays, told to
  the ledger as a wake's is, and opens capture's barge window from the run
  that cut, whose utterance the gate gives the provenance `barge` and the
  ledger dispatches with `via` `barge`. A reply's `<barge/>` mark goes to
  Barge when its message is taken, before its speech. Barge's phrases are
  the words' own `phrase`s. Every word's phrase must be one
  `transcript::Phrase::new` takes, and a route with an announcements channel needs a name capture
  takes, or the pipeline is refused when built. The reference's blocks go to the ledger and the
  announcements stage, then to the wake policy and capture, both handed
  the one own-playback rule made from its configuration; a window is read
  no further than those blocks reach. It takes the capture's blocks, gaps and epochs, and from outside,
  through one method, a transcript, the bus's events, a subscribe's answer,
  a publish's outcome, what became of a thing said and the time, each said
  back with its stamp
  (the capture's position and the reading) before what follows from it, so
  that the blocks and the stamped inputs handed again in the order said say
  the same. Its
  requests (transcribe, forgo, subscribe, publish, say) leave as messages and name
  no transport; a transcript's request lends the utterance's frames for the
  call. An utterance is asked for when capture says it, before it settles,
  through `//sansio/transcript_requests`, and its request is forgone when
  capture withdraws it; a transcript that comes while its utterance is
  unsettled is held, and the gate decides on it at the first reading of the
  host's clock after capture settles the utterance by its own rule; speech
  resuming first drops it. The gate's decision goes to the ledger and then, for a decline,
  to capture, which gives back the wait the utterance spent from the
  earliest frame the ring can still give. Its retention is checked when
  it is built against the endpointing
  rule's `hold_frames`, and an utterance whose frames cannot be read whole
  is said unread. It names nothing under `io/`, reads no clock, and
  allocates. `//process/flex_assistant` runs it.
- `//process/turn_front_end`, glue as a library: the turn's configuration
  and its record. `Settings::read` reads a live turn's sections: nine no
  other package has, `[gate]`, `[turn]`, `[own_playback]`, one `[[route]]` or more,
  `[bus]`, `[speech]`, `[volume]`, `[turn_record]` and `[alerts]`, with the front end's
  and the wake scoring's, each of them required, into `Settings`;
  `Notices::load` reads a failed wake's clip, where one is stated, into
  frames for the playback stream; `build` makes the pipeline from them,
  every word and every route, the link's table holding each command word's
  channel, the gate's `notice_failed_wake` set from whether
  `[speech]` states a failed wake's notice, each refusal naming its key
  with the index of the table at fault (`word[2].route`, `route[1].replies`),
  and `pipeline_started` writes them as one line.
  `Record` writes a header and then every message `//process/turn_pipeline`
  says as its event line, in the order said, through the line functions of
  the front end's, the scoring's, the wake, brain and turn line libraries.
  Set to `decisions`, it leaves out the front end's observations and
  references, the wake scores and the speech probabilities, which a replay
  regenerates from the audio; the front end's discontinuities are written
  under every setting. `replay` reads a recording back with its turn
  record through a fresh pipeline: each recorded outside input is handed
  at its place, its stamp's index and the number of discontinuity lines
  before it in the record, and the pipeline's messages are written as a
  record of its own, which a faithful replay makes equal to the live one.
  It starts at a run's start, or at a checkpoint's place with the pipeline
  `build` restored from the checkpoint's state through `Run::resume`, the
  record read from the checkpoint's line on; a record of a later epoch
  starts only at a checkpoint. `start_of` chooses where, from the
  record's checkpoints that `checkpoints` reads and the files present. A
  record that goes on past its recording ends it refused.
  `//process/turn_replay` runs it from the command line. `Live` is the relay's consumer that runs the pipeline behind a
  live capture: it starts the record, then before each capture call hands
  every outside input waiting in its inbox with a fresh reading, and sends
  each request the pipeline says to its worker after writing it. Every
  `turn_record.checkpoint_every_frames` it saves the pipeline's whole state
  between two capture calls, writes `turn_checkpoint` to the record with
  the place, and hands the bytes to `Checkpointer`, whose thread writes
  them through `//io/state_series` while one buffer goes round, so the
  pipeline's thread never waits for the disk. A checkpoint is mostly the
  retained frames, four bytes for each frame of each channel of the four
  rings: 67.2 MB at the example's retention, and some 62 MB at the least
  retention the pipeline takes, whatever the operator sets.
  `checkpoint_room` is those bytes and 16 MiB for the rest;
  `checkpoint_budget` refuses a checkpoint budget below twice it, and
  `checkpoint_interval` an interval whose frames the recording's budget
  cannot hold. A save longer than half the budget is not taken. `serve`
  starts the workers: one thread that transcribes and one that synthesises,
  each in the order asked, the bus's reader and its calls; a request to
  transcribe that is forgone while it still waits in the transcriber's
  queue is never sent to the service and is answered by nothing, and one
  already begun is answered; every answer and
  bus event into the inbox and every clip or failed synthesis down a channel
  of its own for a reply player; a failed wake's clip goes down it at the
  gain asked, with nothing asked of the service, and plays as its file. A cut the pipeline asks for goes to the
  reply player at once down a third channel, and its marker down the
  synthesiser's queue behind the turn's last request. A notice with no
  text, a text of nothing but white space, or a request of a cut turn still
  waiting in the synthesiser's queue, is answered lost with nothing asked.
  `Replies` is the reply player, stepped on the capture's thread without
  waiting: it writes each clip or failed synthesis, keeps the clips
  until the playback queue takes them, so a long answer plays whole, turns
  the queue against the stream, writes each play's lines and tells each
  turn what became of what it asked to be said. A cut takes everything held
  of its turn, playing, queued or kept, and drops every clip of it that
  arrives until its marker. `Live` and `Replies` each send the process's
  troubles they see, a transcription or a synthesis that failed, the bus
  lost, attached or ended, the pipeline's thread ended and the playback
  stream died, to a sender of `//sansio/alert_policy`'s troubles, judging
  none. It names nothing that opens a device; it reads the
  bus's token and certificate files when asked for the attachment's
  parameters, and speaks to the bus through an attachment its caller made.
  It links `//io/alsa_pcm` through `//io/playback_lines`, so a process
  built on it loads its machine's libasound.

`//payload/reachy`, a payload for brenn-os's app slot on the Reachy Mini:
`//process/flex_assistant` built for linux aarch64 and tuned for the CM4's
Cortex-A72, without its absent Cryptography Extension, with ONNX Runtime, the wake heads, the licences and a `run`
that starts the assistant on the payload's `settings.toml`, the device's own,
which `payload/reachy/push.sh` adds. `//tools/brenn_app` holds the
rule that builds a payload and fails it at analysis when its binary links a
compile built for another CPU or below full optimisation; see Building.

`//process/flex_capture` runs the front end, and the wake scoring behind
it, when given their sections, and `//process/aec_beams_replay` runs them over
what `flex_capture` recorded.

`//sansio/audio_input`, `//sansio/audio_output`, `//sansio/frame_retention`,
`//sansio/speech_probability`, `//sansio/utterance_capture`,
`//sansio/wake_arbiter`, `//sansio/wake_claim`, `//sansio/wake_policy` and
`//sansio/xvf3800_ctrl` form the constrained tier, libraries fit to run on a microcontroller, and the
build fails if one of them depends on anything but another member or
brenn-acoustics' stage protocol crate.

## Running the assistant

`//process/flex_assistant` is started with
`bazel run //process/flex_assistant -- --settings <FILE>` or from
`bazel-bin`, with `--settings <FILE>` and nothing else on its command line.
`<FILE>` is the run's settings: a statement in TOML, read once at start,
whose sections are the ones below. `process/flex_assistant/settings.example.toml`
is a whole statement, commented key by key.
`process/flex_assistant/settings.reachy.example.toml` is one for a Reachy
Mini on Pollen's six-channel image run from brenn-os's app slot, commented
only where its values differ. `--help` is not understood,
and a command line or a statement it does not understand prints the
reason and the one line of usage, exit 2, before anything is opened.

The rules of the statement, the same for every section:

- Every key is required unless the table marks it optional, and nothing
  has a default. A key that takes `"none"` takes the string `"none"` or a
  number; it is not left out to mean none.
- A key the section does not have, a section the process does not read
  and a top-level key that is not a table are refused, naming it.
- A count is a TOML integer, not negative, that fits its type. A figure
  may be written as an integer or a float and must be finite. A list is a
  TOML array, a choice among words a string, an on/off a boolean.
- Any TOML spelling of the same tables is the same statement: dotted keys,
  inline tables, any order. A key or a table stated twice is refused by
  the parser, with its line.
- A path is used as given; a relative one is relative to the process's
  working directory.
- The statement holds no secret: the bus token is a path to a file no
  other account may write, and a URL that holds user information is refused.
- A refusal names a key by its path: `front_end.retain_frames`,
  `word[0].threshold`, `route[0].replies`.

| Section | Keys | Whose |
|---|---|---|
| `[card]` | `name` `rate_hz` `format` (`"s16_le"` or `"s32_le"`) `roles` (one per channel) `playback_mixer` (array of integers) | `//process/flex_card` |
| `[recording]` | `dir` `budget_bytes` `file_bytes` `pod_id` `build_commit` `stream_key` `clock_id` | `//process/flex_card` |
| `[relay]` | `queue_blocks` `stall_frames` | `//process/flex_card` |
| `[front_end]` | `cancelled_stream_key` `beams_stream_key` `canceller_partitions` `canceller_drift` `array_mics` `array_spacing_frames` `beam_angles_deg` (array) `retain_frames` `reference_block_frames` `reference_floor` | `//process/aec_beams_front_end` |
| `[wake]` | `gain_db` `mic` | `//process/wake_scoring_front_end` |
| `[[word]]`, one or more | `name` `model` (a head's file) `phrase` `threshold` `meaning` (`"command"` or `"address"`) `route` (beside `"address"` only) `channel` (beside `"command"` only) `level_floor_db` (`"none"` or dB) | `//process/wake_scoring_front_end` |
| `[deciding]` | `saying_frames` `source` | `//process/wake_scoring_front_end` |
| `[listening]` | `gain_db` `wake_tail_frames` `command_wait_frames` `end_silence_frames` (frames from the end of speech to the cut, above 4096) | `//process/wake_scoring_front_end` |
| `[transcription]` | `url` `model` `wake_phrase` (`prompt`, `hotwords`, `both` or `none`: how a wake word's phrase is sent) `[language]` (sent with every request) | `//process/wake_scoring_front_end` |
| `[gate]` | `no_speech_max` `avg_logprob_min` (`"none"` or a number) | `//process/turn_front_end` |
| `[turn]` | `room` `response_wait_ms` `continuation_wait_s` `quiet_frames` `audible_wait_ms` `interruption_wait_s` `listen_wait_frames` `lifetime_s` `max_lifetime_s` | `//process/turn_front_end` |
| `[own_playback]` | `mode` (`"wake"` or `"mute"`) `speech` (`"off"` or `"cut"`) `speech_threshold` `speech_sustain_frames` | `//process/turn_front_end` |
| `[[route]]`, one or more | `name` `utterances` `replies` `[wake]` `[contract]` `[announcements]` | `//process/turn_front_end` |
| `[bus]` | `url` `token_file` `ident` `first_attach_ms` `[ca_file]` | `//process/turn_front_end` |
| `[speech]` | `url` `model` `voice` `[notice_unsent]` `[notice_unanswered]` `[notice_unfinished]` `[notice_untranscribed]` `[notice_untranscribed_clip]` (at most one of the last two) | `//process/turn_front_end` |
| `[volume]` | `db` `min_db` `max_db` `room_mic` (required: the array microphone the room's level is read from, below `front_end.array_mics`) `auto` (boolean) `auto_source` (`"raw_mic"` or `"any"`) `k_ambient` `ambient_ref_dbfs` `auto_min_db` `auto_max_db` | `//process/turn_front_end` |
| `[turn_record]` | `detail` (`"decisions"` or `"everything"`) `budget_bytes` `file_bytes` `checkpoint_every_frames` `checkpoint_budget_bytes` | `//process/turn_front_end` |
| `[alerts]` | `repeat_after_ms` | `//process/turn_front_end` |

Bracketed keys are optional. The form states words and routes as arrays of
tables, and a run takes one or more of each: none is refused. Each word is
scored by the head in the file its `model` names, an openWakeWord head in
ONNX that takes a window of one or more embeddings, the count its graph
declares, and answers one score; a head of a window over 41 is not scored
after a start or a reset until its window is full; the file
is read once and checked at start, before anything is opened, and a head
that cannot be read or is refused ends the process, exit 1, naming
`word[<i>].model` and the path. Two words may name one file. No two words
share a name. A word whose `meaning` is
`"address"` names in `route` the `name` of one `[[route]]`, and two words
may name one route; a word whose `meaning` is `"command"` names in
`channel` the bus channel its grant is published on, which no route names.
No channel is named twice among the routes. `[listening]` is refused where
no word is an address. A refusal names the key with the index of its table,
`word[1].name` or `route[1].replies`. `front_end.retain_frames` below what the pipeline needs is refused
with the least it takes. `turn.interruption_wait_s`, whole seconds above zero, is how long the
estimate of a reply cut off waits for a decision to carry it before it is
sent alone; it must exceed the longest a command can take from the wake to
its decision: the command wait, the utterance's cap and the transcription.
Measured on one reSpeaker Flex with one transcription service, under a
command wait of eight seconds, the longest time from a wake's grant to its
command's decision was 3.98 s, of 31 requests in 23 runs; it was of a
request with a pause of two seconds between the wake word and the command,
and the longest of the requests said in one breath was 1.82 s. The
transcription's share of that time depends on the service.
`turn.listen_wait_frames`, frames of the captured stream above zero, is how
long a window opened by a reply's or an announcement's `<listen/>` waits for
speech to begin.
A word's `phrase` is what a person says for the word, as text, and holds
a letter or a digit and at most 1024 bytes: a grant of the word over a reply
in progress cuts the reply, unless the reply's own words have said the
phrase; and it is sent to the speech-to-text service with an utterance the
word opened, as `transcription.wake_phrase` says.
`front_end.reference_block_frames` above the wake scorer's lag plus the
beams' lag plus one, 1 299 with four microphones, is refused.

`turn_record.checkpoint_every_frames` and `checkpoint_budget_bytes`, each
above zero, set how often the live pipeline's whole state is saved beside
the record and how many bytes of checkpoints are kept, the oldest deleted
first. A checkpoint is usable while the recording still holds its frame,
so there is always a usable one only where the interval is well under the
frames the recording is sure to hold: `recording.budget_bytes` less two
files of `recording.file_bytes`, over the recording's bytes for a frame.
The checkpoint budget should hold the checkpoints of that span and one
more, and the record's budget the lines of the same span. `flex_assistant`
refuses a checkpoint budget below twice a checkpoint's room, the retained
frames at four bytes a sample and 16 MiB, and an interval whose frames
are more than `recording.budget_bytes` at the stream's own bytes a frame;
between those floors and the relation, a statement is taken and has
stretches with no usable checkpoint. The example saves every ten minutes
at 16 kHz under 512 MiB of checkpoints, seven of 67.2 MB, and its
recording's 512 MiB are sure of some 45 minutes, four intervals; the two
take about 1 GiB of disk and come down together. The process holds its
retained frames twice for as long as it runs, the rings and the buffer it
saves into: 67.2 MB and 84.0 MB at the example's retention.

A route's `announcements` names the channel the brain publishes
announcements on, speech nobody asked for; a route that does not state it
subscribes none, and the assistant only answers. The brenn server the
device attaches to must provide three things before the key is set: the
channel exists, declared in the server's configuration; the device's
remote may subscribe to it with a push depth of at least 1 (the device
asks for 4); and whatever publishes announcements may publish on it. A
channel the device may subscribe to but that does not exist is answered
unavailable, written `brenn_channel_unavailable`, and asked for again every
30 s; it harms nothing else. A channel the device has not been granted, or
a grant whose push depth is 0, or a remote allowed one subscription only,
is a violation to the server: it drops the device's connection each time
the channel is asked for, and the replies channel with it, and after three
attachments in a row that end so the client gives the attachment up,
`brenn_ended` with cause `futile`. The device's record cannot name the
cause, since a refused subscribe and a network drop look the same from the
client; the signature is `brenn_channel_unavailable` naming the
announcements channel with the failed call's `detail`, repeating, with
`brenn_detached` beside it. An announcement published while the device is
detached is said when the device is back, if it is still within its
lifetime (`turn.lifetime_s`, or its `<lifetime/>` marker's held to
`turn.max_lifetime_s`); one older is written `brenn_delivery_refused` with
the reason `expired`. At a start the server replays the newest retained
rows of each channel; the device cannot tell whether it said them before
it restarted, and writes each `brenn_delivery_refused` with the reason
`replayed`, as it does a row that reaches it before its first subscribe's
answer. Where more were published while it was detached than the server
hands back, `brenn_missed` names the stretch. Where the bus drops
messages on a channel while the device is attached, the next delivery
carries their count, and `brenn_missed` states it with the cause
`overflow`.

The brain is told on the route's utterances channel. A message refused,
as too old or possibly replayed, and an announcement dropped as one too
many or that waited past its lifetime, are each sent back as a `dropped`
message naming it, where the message asks for something more than volume
settings, save a reply replayed at a start and already past its lifetime,
which answers a turn of an earlier run; each `brenn_missed` is sent as a `missed` message; and at a start
the device sends a `restarted` message on every route until one is
accepted. The contract document describes all three to the brain.

A command word's `channel` is where its grant is published: once for each
grant, at high urgency, whether a turn is open or not, and never again,
since a publish lost between the socket and its answer may still have
landed and a command carried out twice is worse than one lost. What
arrives there is one JSON object, `{"type":"command","pod":…,"room":…,"word":…}`:
`type` is always `"command"`, `pod` is `recording.pod_id`, `room` is
`turn.room`, and `word` is the granted word's `name`. It names no turn,
and nothing is read back for it. No route's contract document mentions
commands: what carries them out is told the body here and by
`//sansio/brain_codec`'s `Command`. The brenn server the device attaches
to must provide two things before such a word is stated: the channel
exists, declared in the server's configuration, and the device's remote
may publish on it; whatever carries commands out subscribes to it. A
publish the server refuses is written `brenn_command_publish_failed`, with
the word, the channel, `may_have_landed` and `detail`, is said to nobody
and is not asked again. A channel the remote may not publish on is a
violation to the server, which ends the session: the device writes the
line with `may_have_landed` true, loses its replies channel with the
connection, and attaches again, and a turn waiting on the brain then loses
its answer. This happens each time the command is said, and the device
cannot tell it from a network drop. A channel granted by a pattern and not
declared is answered failed and the connection kept: the same line, with
`may_have_landed` false. A command granted while the bus is detached is
written the same way and is not kept for later. A channel that retains
messages replays old commands to a consumer that subscribes with a retain
depth; dropping them is that consumer's.

`own_playback.mode`, which has no default, says what the device does with
sound heard over its own playback, as the reference channel states it.
Under `wake`, the wake word heard over a reply cuts it, as above. Under
`mute`, the device is deaf to wake words and speech while its own playback
sounds and for 0.4 s after: a wake word that ends then is dropped, written
as `wake_dropped` with the reason `own_playback`, and speech then is read
as silence. So a reply cannot be interrupted by voice while it sounds. A
wake word said while the device is silent is acted on, and cuts a reply in
progress. If the reply the turn was waiting for then starts over the
command, the command is cut short where the reply began, or is not heard
and the reply plays on; the person says it again once the device is
silent. If a segment starts over the command just before the cut lands, the
device is deaf for about half a second; a person still speaking after that
is heard whole, with the segment's sound inside what the brain is sent, and
one who had finished is cut short or not heard. Measured on one reSpeaker
Flex in one room, with `card.playback_mixer = [47, 47]`, `volume.db = 0`,
`word[0].threshold = 0.5` and `wake.gain_db = 0`: three replies of 17 s
played with nobody speaking, under each mode, made no wake claim from their own sound, so none was dropped,
none granted and no reply was cut. The wake phrase played over such a reply
five times under `mute` made three to five claims each time; every one was
dropped and the reply played whole all five times. The same phrase played
over it five times under `wake` cut the reply all five times. In each of
those five plays a request followed the phrase after a pause: it was heard
in three, and in the other two the listen window closed with nothing heard.
In either mode a listen window closes when the device plays over it (`listen_closed` with the
reason `playback`), and every `utterance` line says whether the device
played over it (`over_playback`).

`own_playback.speech`, which has no default, says what sustained speech
heard over a turn's reply does, for every reply that carries no `<barge/>`
mark. Under `off`, only the wake word cuts a reply. Under `cut`, a person
who talks over a reply cuts it without the wake word: speech probabilities
of the turn's own beam at or above `own_playback.speech_threshold`, one
after another, each over audio the device plays (a pause of at most the
0.4 s tail between two stretches counts as played over; a longer pause, or
the time after the reply's last sound, does not) and together as long as
`own_playback.speech_sustain_frames`, cut it once. The speech is then
captured from one preroll before the run, transcribed, gated, and sent to
the brain as the next turn with `via` `barge` and the cut reply's
`interrupted`; a declined one tells the brain of the cut alone. `cut` is
refused under `mode = "mute"`, and either figure below capture's onset
(0.5, 1536 frames) is refused at start. The brain overrides the setting for
one reply by sending `<barge speech="cut"/>` or `<barge speech="off"/>` in
it; the mark governs that reply, its continuation messages included, until
a later message's mark replaces it, and no later reply. Speech over an
announcement cuts nothing. The speech rule is not measured on this card:
the one recorded run of a request over a reply held a probability of 0.5
or more for at most five consecutive chunks, and the legacy host reported
the rule cutting its own reply through the microphones on most replies. It
may cut a reply on the device's own voice, or not fire for a person. Under
`turn_record.detail = "everything"` the probabilities the watch scored are
written as `speech_probability` lines, so the two figures can be tuned by
replaying a recording.

`flex_assistant` sets the card's playback mixer: `card.playback_mixer`,
which it requires, gives one figure for each of the card's `PCM` playback
elements in index order (on the Flex two, its two `PCM Playback Volume`
controls), each the element's own integer and not decibels. The process
writes each figure to every channel of its element and puts every
`PCM Playback Switch` on, after the capture is opened and before the
playback device or the chip is touched; it reads them back through a mixer
opened anew and writes `playback_mixer_set`, naming what it found and what
it set. A count of figures other than the card's elements, a figure outside
an element's range, or an element with no playback volume is refused before
anything is written, as `playback_failed` with reason `mixer`, and the
process exits 1. The mixer is not put back at exit. `flex_capture` takes
the same key, optionally. The mixer moves the echo reference's level as
well as the reply's, since the chip takes its reference after both
controls. A reply's level in the room is the gain the volume state resolved
for it, `volume.db` until a reply's `<volume/>` marker changes it, under
that mixer setting. The room's level is read from one raw microphone,
`volume.room_mic`, in readings of 100 ms: the readings of the minute
before an utterance, setting aside those over the device's own playback
and its 0.4 s tail and those over speech addressed to it, give the room as
it was before the wake (or before a follow-up's speech). It is written for
every utterance a turn takes as a `turn_level` line, whether `volume.auto`
is on or off. With `auto` on, each reply plays `k_ambient` dB louder for
every dB that level is above `ambient_ref_dbfs` (quieter below it), held to
`auto_min_db` to `auto_max_db`. An announcement answers no utterance: it is
adjusted the same way by the room as last heard when it is spoken, read up
to the latest reading with the same readings set aside, and that level is
written as an `announcement_level` line. `ambient_ref_dbfs` is the level
the card's microphone reads in the room in which speech should play at the
standing volume. It is in the scale of the microphone read, so a figure taken on
another device does not carry over: the one reading of this card below, a
room at about −72 dBFS, is the example's first figure, and one's own is the
`ambient.dbfs` of the `turn_level` lines of a few turns in the room as it
usually is. Above 0 dB the gain saturates any sample it pushes past full
scale, with no limiter (tracked as `reply-gain-no-limiter`), so how far
above 0 dB a gain can go is the headroom the speech service's audio
leaves below full scale; each reply's `speech_synthesised` line states the
gain its clip was made at, `gain_db`, and how many samples it saturated,
`clipped_samples`. What was measured, of one reSpeaker Flex in one
room, taking "above the room" as the level over a reply's span, the room
included, at least 3 dB above the room's level just before it on each of
the four microphone channels, which a reply about as loud as the room
meets: at `volume.db = 0`, with the two elements at one figure, the lowest
setting at which a reply was above the room in five replies of five was
`card.playback_mixer = [47, 47]`, in a room that read about −72 to −73 dBFS at the
card's microphones; the replies read about −68 dBFS there, and the echo
reference about −48 dBFS over each reply. From `40,40` to `46,46` a reply
was not above that room. Each element moves the echo reference by about
1 dB a unit and the two add: from `40,40`, six units off the first element
lowered the reference by 6.0 dB, and six off the second as well lowered it
by 6.0 dB more. The setting a reply needs depends on the room it plays in.

What it writes, and where:

- stdout, one JSON line each: the capture's lines and the routing's, as
  `flex_capture` writes them; `turn_pipeline_started`, every figure the
  pipeline was built from, the transcription's `language` and
  `wake_phrase` and the wake hints' window among them, and the
  relay's queue length;
  `front_end_dropped`, `front_end_failed` and `front_end_stopped`; the
  playback's lines, `speech_synthesised`, `speech_not_synthesised`,
  `playback_started`, `playback_ended` and the rest; `turn_record_pruned`
  for each turn-record file deleted to keep its budget;
  `turn_checkpoint_written`, `turn_checkpoint_pruned` and
  `turn_checkpoint_failed` for each checkpoint file written, deleted to keep
  its budget, or not written;
  `assistant_stopping`; `assistant_not_started` for a start that ends
  before the session, with `reason` (`usage`, `head`, `models`, `bus` or
  `stopped`), `detail` and `status`; `assistant_panicked` for each panic,
  written by the panic's hook, with `thread`, `location` and `message`, each
  `null` where not known; and for each trouble the alerts' policy takes,
  `alert_handed_off` or `alert_not_handed_off` where it raised an alert,
  `alert_not_raised` where it did not, each with the whole alert.
- `recording.dir`: the recording of every captured channel, under
  `recording.budget_bytes`, as `flex_capture` records it; and beside it the
  turn record, `<run>-<record_id>-<seq>.turn.jsonl`, every message of the
  pipeline under `turn_record.detail` (`"decisions"`, or `"everything"`, which
  adds the front end's and the scorers' lines), under
  `turn_record.budget_bytes`; and the checkpoints,
  `<run>-<record_id>-<seq>.turn.state`, each the pipeline's whole state at
  the place its `turn_checkpoint` line in the record states, under
  `turn_record.checkpoint_budget_bytes`, the oldest deleted first. A
  directory that already holds a turn record or checkpoints of this or a
  later run is refused before the capture starts. And the run's settings,
  `<run>-<record_id>-0000000000.settings.toml`, the text of the file
  `--settings` named as it was read, comments and layout included, saved
  once the recording's series is open, through `//io/run_settings`; a run
  that cannot save it does not start. A copy is under no budget: at each
  start, every earlier run's copy whose run has no recording file left in
  the directory is deleted. And the heads the run scores with,
  `<run>-<record_id>-0000000000.heads.json`, saved after the copy through
  `//io/run_heads`: for each word in order its `name`, its `model` as the
  statement wrote it, `path`, where the run read the head, `model` made
  absolute against the working directory, and `sha256`, the SHA-256 of the
  bytes read, the bytes the run's models are built from and the digest its
  `turn_pipeline_started` line states. It has the copy's lifetime, and a run
  that cannot save it does not start. Neither file nor a deletion of either
  has a line: their names follow from `capture_started`'s `record_id` and
  `file`, and each goes at the first start after the `capture_pruned` lines
  have named every recording file of its run.
- stderr, prose for a person at a terminal and never the only report: the
  usage after a command line, a statement or a configuration not
  understood, which `assistant_not_started` also states; a state the chip
  would not give, which `capture_started`'s `device_state` also states;
  Rust's own message for a panic, which `assistant_panicked` also states;
  in the Reachy payload, `mkdir`'s message where `run` could not make the
  recording directory, whose absence `capture_failed` states; and the note
  that stdout can no longer be written, the one thing stdout cannot carry.
  A program that did not start at all, its `exec` failing or its binary not
  loading, writes no line: its report is the supervisor's record of its
  exit status, with the shell's or the loader's prose on stderr. A routing not put back is `routing_restore_failed` on
  stdout, whether the session found it or the routing's guard did while a
  panic unwound the capture's thread.

**How it reports an error.** An error is the assistant failing at what it
was set to do: it ends on a failure, it loses audio, something it calls
fails, something it keeps is not written. Each error it reports is a
trouble of `//sansio/alert_policy`, and the alerts table below is the list
of them, with each one's class. Every trouble is a line on stdout,
`alert_handed_off`, `alert_not_handed_off` or `alert_not_raised`, carrying
the alert whole, and most have a line of their own besides. Once the bus is
attached a trouble is also an operator alert, as often as its class
allows:

- a **stop**, the process ending on a failure: critical, alerted always;
- what **should not happen** while the process runs on: warning, alerted
  once a run, the alert saying that later ones are not raised;
- a **service's trouble**, a failure of something outside the process that
  may pass: warning, alerted no more often than `alerts.repeat_after_ms`.

No error is reported only on stderr, only in the turn record or only over
the bus. The bus is how an operator learns of an error; stdout is the one
local place every error is written, and what is left when the bus is not
attached. It is where the assistant's other operational lines are, and it
names no platform: where it goes is the supervisor's, which on brenn-os is
the journal.

The other places are not report paths. The recording and the turn record
are data for replay and tuning (the turn record holds every dropped block,
with its cause, under `turn_record.detail = "everything"`); messages on a
route's channels are said to the brain; spoken notices are said to the
person in the room. None is where an operator learns that something is
wrong.

What is not an error, and is no trouble. What became of a reply:
`playback_rejected`, `playback_evicted`, `playback_dropped` and
`playback_cut_refused`, each on stdout and told to the pipeline as the
play's fate. What became of a message from the brain:
`brenn_delivery_refused` (a message replayed, which the first subscription
of a healthy run produces, or one too old), `brenn_missed` and
`brenn_delivery_dropped`, in the turn record, the link telling the brain of
each refusal that acts and of each miss. And `capture_late`, a block read
late with nothing lost.

Exit statuses, and what a supervisor that restarts the assistant does with
each:

| Status | When | Restart? |
|---|---|---|
| 0 | a stop signal (`SIGINT`, `SIGTERM`, `SIGHUP`), with the pipeline's finish clean, the routing put back and no thread panicked; or a stop signal while the bus's first attachment was awaited, nothing having been opened | as the supervisor was asked |
| 1 | the capture failed or its recording ended (`capture_failed`); the playback mixer was not set or the playback stream died (`playback_failed`); the pipeline ended, by its own error, a worker's thread gone or a turn record that cannot be written (`front_end_failed`); every block offered to the pipeline for `relay.stall_frames` frames of the capture was dropped, because it was blocked or did not keep up, and it was given up, or its thread did not end within the stop bound (`front_end_failed`, `front_end_stopped` with `stalled`); the bus attachment ended for good (`assistant_stopping`, reason `bus_ended`); a thread panicked (`assistant_stopping`, reason `thread_panicked`); the pipeline's finish failed; the chip was not the Flex, its routing could not be opened, read or written, or its packing is on (`routing_refused`); the routing was not put back; the graphs would not load; the bus did not attach within `bus.first_attach_ms`, before the card is looked for | yes |
| 2 | a command line or a statement not understood, or a configuration the pipeline or a client refuses, before anything is opened | no: the statement must change |
| 101 | the main thread panicked, or the alerts' thread did and was found where it is joined at the end, after the capture had stopped | yes; a defect to report |
| killed by the signal | `SIGINT`, `SIGTERM` or `SIGHUP` before the handlers are installed, while the statement is read and the models loaded; nothing was open | as for 0 |

A panic of the pipeline's own thread is reported by `front_end_failed` or
by `assistant_stopping` with `thread_panicked`, whichever the capture's
thread finds first; both exit 1.

A bus that is merely detached is not an end: the attachment reconnects, and
a turn meanwhile is answered with the `speech.notice_unsent` text if one is
given.

An utterance the transcript gate declines gives the listening back: the
wake's wait for a command, dated from the end of its first command, or the
listen window, to the deadline it had, so a cough after the wake word does
not use the wake up. A wake whose transcription failed is declined the same
way unless `[speech]` states what to say for it: `notice_untranscribed`, a
text said through the speech service, or `notice_untranscribed_clip`, a
16-bit PCM WAV file at the playback rate with one channel or the
playback's channels, read at start, where a file that cannot be read or
is not frames for the stream refuses the start naming its path. Either
makes the failed wake a turn that says it and dispatches nothing. Where
one service transcribes and synthesises, a text is lost with it; the clip
is said whatever the services do.

Once the bus is attached, the assistant raises its troubles as operator
alerts on the attachment, as `//sansio/alert_policy` decides, each body
starting `flex_assistant, pod <recording.pod_id>`:

| Trouble | Kind | Severity | Title | When |
|---|---|---|---|---|
| a transcription failed | `transcriber` | warning | `speech-to-text failed: <kind>` | held down |
| a synthesis failed, or its frames are not for the stream | `synthesiser` | warning | `text-to-speech failed: <kind>`, or `: shape` | held down |
| the bus was lost | `bus` | warning | `the bus was lost` | never: `alert_not_raised`, reason `at_next_attach`, for the first loss since the last attachment |
| the bus was lost and attached again | `bus` | warning | `the bus was lost for <n> s` | held down, at the attachment after the loss |
| the front end dropped blocks in an interval (`front_end_dropped`) | `front_end` | warning | `the front end dropped audio` | once a run |
| the capture or the recorder lost frames in an interval (`capture_gap`) | `capture` | warning | `the capture lost audio` | once a run |
| stdout can no longer be written (the note on stderr) | `stdout` | warning | `stdout can no longer be written` | once a run |
| a reply underran (`playback_underrun`) | `playback` | warning | `a reply underran` | once a run |
| a checkpoint was not written (`turn_checkpoint_failed`) | `checkpoint` | warning | `a checkpoint was not written` | once a run |
| the chip's state was not read, or its read was cut short (`capture_started`'s `device_state`) | `chip_state` | warning | `the chip's state was not read` | once a run |
| a publish to the brain failed (the record's `brenn_*_publish_failed`) | `brain` | warning | `publishing to the brain failed: <what>`, `what` one of `utterance`, `wake`, `interruption`, `dropped`, `missed`, `command`, `contract`, `restarted` | held down |
| a subscription was refused, unavailable or dropped (the record's `brenn_channel_unavailable`) | `brain` | warning | `subscribing to the brain failed` | held down |
| the bus named a channel no route holds (the record's `brenn_unknown_channel`) | `brain` | warning | `the bus named a channel no route holds` | held down |
| the bus attachment ended for good | `stop` | critical | `stopping: the bus attachment ended` | always |
| the pipeline's thread ended or would not start (`front_end_failed`) | `stop` | critical | `stopping: the turn pipeline ended` | always |
| the pipeline was given up, or its thread did not end within the stop bound (`front_end_failed`) | `stop` | critical | `stopping: the front end did not keep up` | always |
| the playback stream died | `stop` | critical | `stopping: playback failed` | always |
| the playback mixer or device refused at the start (`playback_failed`) | `stop` | critical | `stopping: playback failed: <reason>` | always |
| `capture_failed` | `stop` | critical | `stopping: capture failed: <reason>` | always |
| `routing_refused` | `stop` | critical | `stopping: routing refused: <reason>` | always |
| `routing_restore_failed` after the session | `stop` | critical | `stopping: the routing was not put back` | always |
| a thread panicked (`assistant_panicked`), found after the session | `stop` | critical | `stopping: a thread panicked`, the first panic's thread, place and message in the body | always |
| any other exit status but 0 | `stop` | critical | `stopping: exit status <status>` | when no `stop` alert came before it |

A kind held down is alerted on its first trouble and again no sooner than
`alerts.repeat_after_ms` after its last alert, stating how many of its
troubles went unalerted between; zero alerts every trouble. A kind alerted
once a run is alerted on its first trouble, its body's last line saying
that later ones are not raised until the process restarts, and never again
in the run, whatever `alerts.repeat_after_ms` is; the front end's and the
capture's are told at the end of each ten-second interval that dropped or
lost something, and once more at the stop. The capture's counts the gaps
made: a recorder's `writer_backlog` gap counts when its block is dropped,
and its `capture_gap` line is written when the gap reaches the writer's
queue, so its alert can come before its line, by an interval or at the
stop. The brain's three share one
hold-down; a publish asked while the bus is detached fails at once, so each
is an `alert_not_handed_off` line on stdout that carries it. A checkpoint
the pipeline's finish fails to write is alerted too. Every trouble taken is a line on
stdout: one not raised is `alert_not_raised`, with the alert it would have
been and `reason` `held_down`, `once_per_run` or `at_next_attach`. An alert
that was not handed off, as on a bus not attached or an attachment not
granted the alert plane, holds nothing back, whatever its kind: the next
trouble of the kind is raised. The server gives each connection five
alerts and one more every 300 s and drops the rest without a word, so
`alert_handed_off` says `"delivery": "unconfirmed"`. Every kind's alerts,
those raised once a run included, spend from that one allowance, and
nothing in the process keeps an alert back for a stop: a run that raises
more than five alerts within five minutes loses the later ones at the
server, a stop's alert possibly among them, while its lines still say
`alert_handed_off`. The example states `repeat_after_ms = 900000`. A session that ends on several failures, as a
routing refused and not put back, raises one `stop` alert for each, in the
order their lines were written, after the alert of a thread that panicked
where one did. A halt whose party raised nothing of its own is alerted as
`stopping: exit status 1`. Nothing is raised before the bus is
attached, so a bus that never attaches is alerted to nobody: a start that
ends before the session is `assistant_not_started` on stdout. A program
that never started, as an `exec` that failed or a binary the loader
refused, is no line at all, only the supervisor's record of its exit
status. An alert
raised after the bus has ended for good is received by nobody: its line
says so. The assistant and `flex_capture` cannot hold the card together: the
second to start fails to open the card or the record directory.

A recorded run is replayed with
`bazel run //process/turn_replay -- --recording <DIR> --record-out <FILE>`,
`<DIR>` being `recording.dir` and `--run <N>` naming the run where it holds
several. Given no `--settings`, it runs under the statement the run saved
beside its recording; a run recorded before runs saved one is refused,
exit 2, and is given `--settings <FILE>`. `--settings <FILE>` names
another statement, a live one as it stands: its `[card]`, `[recording]`
and `[relay]` are set aside unread. A key being tuned is given over
either with `--set <KEY>=<VALUE>`, any number of times, the value one TOML
value as the file would write it, a string in its quotes and a key with
an index in single quotes for the shell:
`--set turn_record.detail='"everything"'`,
`--set 'word[0].threshold=0.6'`. A key a newer build requires that an
older run's copy lacks is given the same way; a copy holding a key the
build no longer understands is replayed with `--settings`. Under the
run's statement the replay's record, at `--record-out`, is the run's turn
record line for line (of a recording made before capture schema 3, but
for each dropped block's cause, which such a recording does not state and
the replay gives as `dropped_cause_not_recorded`), and under a changed one it is what the changed
pipeline would have said, from where the two part. A replay scores with
the heads its statement's words name, at paths relative to the directory
it is started in; a replay started elsewhere than the run is given a
head's path with `--set 'word[0].model="/path/to/head.onnx"'`. The
recording states which heads the run scored with, in its heads file,
`<run>-<record_id>-0000000000.heads.json`: each word's name, its head's
`model` as stated and `path` as read, and the SHA-256 of the bytes that
scored. Before it walks the recording, a replay checks the heads it read
against that file, by name and digest in word order and not by path, so the
same head read from another directory is the run's. Heads that differ, in
count, name or digest, are refused, exit 2, naming the word and both heads'
paths and digests; a recording with no heads file, as every one made before
the file was saved is, is refused, exit 2, naming the run and the file; a
heads file that cannot be read or is malformed is exit 1. A heads file
stating no word, as a `flex_capture` run without the wake sections saves,
is no difference: the replay goes on and says once on stderr that the
run's heads were none. `--unchecked-heads` skips the check: the replay
scores with the heads its statement names and the heads file is not
opened.

A replay starts at the run's start or at a checkpoint the run took: a
`turn_checkpoint` line in the record and the `.turn.state` file it names.
A checkpoint is usable while its file is there at the length its line
states and its frame is at or after the recording's first surviving
index. With no `--from-frame <INDEX>`, the replay starts at the run's
start where the recording and the record both hold their first files, and
otherwise at the earliest usable checkpoint; with it, at the latest usable
checkpoint at or before that frame of the recording's clock, or at the
run's start where there is none and both first files are there. A run
whose start is gone and that has no usable checkpoint is refused, exit 1,
naming the recording's first surviving index and the earliest usable
checkpoint. Whether the recording has a step starting at the checkpoint's
frame is not looked at in choosing: a checkpoint whose frame lies inside
a `writer_backlog` loss, or past the recording's end (a run stopped with
blocks still queued for the recorder), is chosen, and the replay is
refused at its first step, exit 1, naming the frame, after `--record-out`
is created; a `--from-frame` before that frame picks another. A replay from a
checkpoint builds the pipeline and restores it from the checkpoint's state.
Where the statement is the run's and the build's state layouts are the
run's, the replay's record after its header is the run's record after the
checkpoint's line, line for line, without `ts_ms` and without the run's
later `turn_checkpoint` lines; the index from which that holds is the
checkpoint's frame, which `turn_replay_started` states as `from_frame`. It
stops holding where a replay from the run's start does, at a
`writer_backlog` loss, which `replay_limit` states.

From a checkpoint the statement is held to the run's saved state, as
`//process/turn_pipeline`'s **Saved state** section states. Compared, and
refused where they differ: the words and their order, the routes and their
order with which of them has an announcements channel and a contract,
`front_end.cancelled_stream_key`, `front_end.beams_stream_key`, `wake.mic`,
`front_end.retain_frames`, `front_end.array_mics`,
`front_end.canceller_partitions`, `front_end.beam_angles_deg`, and
`front_end.array_spacing_frames` where it changes the beams' lag. Refused
where the saved state does not fit: `volume.min_db` and `volume.max_db`,
`front_end.reference_block_frames`. A refusal is exit 2 before
`--record-out` is created. The capture's key and clock are the recording's
and no key of a replay's statement. Every other key is taken and rules
from the checkpoint on, over state the run's figures made, so for a
stretch after the checkpoint the record is that of neither the old figures
nor the new from a run's start, and a stage may refuse such a state at a
later call and end the replay there. Two figures are best tuned from a
run's start for that reason: `own_playback.mode` from `"wake"` to
`"mute"`, and a shorter `deciding.saying_frames`; each can end such a
replay where a claim is pending at the checkpoint. The volume's movable
figures, `volume.db`, `auto`, `k_ambient`, `ambient_ref_dbfs`,
`auto_min_db` and `auto_max_db`, are state the run moves: from a checkpoint
the run's values rule and the statement's are not used, so they are tuned
from a run's start. `own_playback.speech`, `speech_threshold` and
`speech_sustain_frames` are taken from a checkpoint on: the new value
governs every reply that carries no mark, the one in progress included,
and a reply's own mark saved with the checkpoint stands; a saved mark of
`cut` is refused under `mode = "mute"`. A checkpoint is of the build that wrote it: a build
whose layout of a stage's state has changed refuses it, exit 2 naming the
stage, and a run recorded before that change is replayed from its start
while its first files last.

### Running it unattended

The assistant is meant to be left running under a supervisor that starts
it, restarts it when it exits, and stops it with a signal. Whatever stops
it doing its job ends it, with a status that says why; this part states
what the supervisor and the account it runs under need of it. No unit file
is kept here: the facts below are what one is written from.

**What to install.** The executable finds the pinned ONNX Runtime,
`libonnxruntime.so.1`, by run paths relative to itself. The build writes
two: `bazel-bin`'s own `_solib_k8` directory, two levels above the
executable, and `flex_assistant.runfiles/_main/_solib_k8/<directory>/`
beside it. A copy uses the second. In `bazel-bin` those entries are links
into Bazel's cache, so the binary runs from `bazel-bin` of a checkout on
the machine, or from a copy of the executable and its `.runfiles`
directory made with links followed (`cp -L` and `cp -rL`). The process
reads no environment variable, but the run paths are the dynamic loader's
and its ordinary rules stand: a directory in `LD_LIBRARY_PATH` is searched
before them, and the machine's own library directories after them. So a
unit sets no `LD_LIBRARY_PATH` that holds another ONNX Runtime, and a copy
made without its `.runfiles` directory does not necessarily fail to start:
on a machine with a `libonnxruntime.so.1` of its own it loads that one, of
whatever version, where the binary is built against the pinned version
alone. That the copy finds its own was checked against one build; it rests
on Bazel's layout of the runfiles and is checked again when the toolchain
or the rules move. The machine supplies libasound, a C++ runtime, glibc,
and its trust store unless `bus.ca_file` is stated. openWakeWord's front
and Silero's graph are inside the executable; each word's head is a file
its `model` names, which the host holds. The three heads the tests pin are
the files of openWakeWord's v0.5.1 release, and
`bazel cquery --output=files //sansio/openwakeword:hey_jarvis` prints where
a checkout fetched one, to be copied.

**What its account needs.** The card's ALSA device nodes; the chip's usbfs
node, `/dev/bus/usb/<bus>/<address>`, read-write, whose address changes at
each plug; `recording.dir`, writable and searchable; the settings file;
each word's head's file, readable; the token file, readable by the account
with no group or world write bit set, and taken if other accounts can read
it, as a payload brenn-os unpacks delivers it (the check is of the file's
mode alone, not its owner);
`/proc/sys/kernel/random/boot_id`. No root and no capability. Outbound
connections to the bus, the transcription service and the speech service.
A relative path in the statement is taken against the working directory,
so a unit states absolute paths or the directory.

**`card.name`** is matched against the card's name and long name at each
start, never against an index; a long name that holds the USB port ties
the statement to that port.

**The start** follows the order at the top of `flex_assistant`'s module
documentation. A statement refused is exit 2 before anything is opened,
and a restart will not cure it. The bus is attached before the card is
looked for, waiting at most `bus.first_attach_ms`, so a machine that starts
the assistant before its network is up sees exit 1, which a restart cures.
A stop signal during that wait ends it at once and exits 0. Two instances
cannot share `recording.dir`: the second exits 1 after it has attached to
the bus.

**Every exit** is in the table of exit statuses above, whose last column is
what a supervisor does with it.

**A restart** is the next run in the same directory, numbered above every
run there. A run killed before its finish leaves recording, record and
checkpoint files with no end, which count against their budgets and are
pruned as any other; a checkpoint's temporary file, deleted at the next
start; the card's playback mixer, written again at the next start; and the
chip's routing the run wrote. The next run with the same roles finds that
routing as wanted, writes nothing and puts nothing back, so the board keeps
it until a power cycle; a next run with other roles on channel 0 or 1
writes its own and at its clean exit puts back the killed run's routing,
not the board's stored one. A power cycle of the board returns that.

**Alerts across restarts.** The alerts' hold-down and their once-a-run
limit are of one run, and nothing in the binary limits alerts across runs.
A front end that falls far enough behind is given up and the run ends with
status 1; the run that follows may drop again, and then raises its own
`front_end` alert besides its own `stopping:` alert, so a restart loop on
a standing overrun pages up to twice a run. A failure that stands, a
card unplugged, is alerted (`stopping: …`) by every run that reaches the
bus, and such a run lasts little longer than its attach, so the
supervisor's delay between restarts is that alert's interval for as long
as the failure stands. A fixed delay of a few seconds with no limit on
starts repeats it every few seconds without end; systemd's
`RestartSec=5` is such a setting, and its default start limit, five starts
in ten seconds, is never reached at that delay. The unit bounds it: a
longer delay, a delay that grows where the supervisor has one, or a limit
on starts, at the price of a slower return once the failure is cured, or
of none without a person where the start limit is reached. Each run is a
new connection, so the bus server's allowance of alerts for one connection
does not bound it; the server's host-wide limiter may drop some of a burst,
which is the server's and is not relied on here.

**The stop has no overall bound.** A stop signal is read between turns of
the capture, within about 100 ms (`//io/alsa_pcm`'s `WAIT_TIMEOUT`). Then,
in order: the reply being played is cut and the capture stopped, both calls
into ALSA that this repository puts no timer round; the pipeline's finish,
at most 5 s; the recording's end, at most 5 s more (each
`capture_recorder::STOP_BOUND`); the bus's threads joined; the routing put
back. Only after all of that are the alerts still queued raised and the bus
attachment closed, and those two steps have no bound where the bus server
has stopped reading its socket, since brenn's client puts no deadline on a
write.

- *How long.* Well under a second where everything answers; about ten
  seconds where the pipeline and the recorder's writer have both stalled.
  Putting the routing back is two USB control transfers where the chip
  answers, and about five seconds more where it does not, five transfers
  each timing out at 1 s (`//io/xvf3800_usb`'s `CONTROL_TIMEOUT`); longer
  only for a chip that answers "wait" to every read, each read being asked
  up to 101 times (`xvf3800_ctrl::USB_RETRY`), a ceiling of minutes that
  has not been seen.
- *The stop timeout.* Set it to 30 s or more. That is above every case
  above but the last, and systemd's default of 90 s is above it too; it is
  not a bound the code holds.
- *What a kill loses,* by the last line written. Before `capture_stopped`:
  the recording, the turn record and the checkpoints are left without
  their ends, and the next start deals with them as **A restart** says.
  After `capture_stopped` and before the routing's line, in a run that
  wrote a routing: the chip keeps the routing the run set, with the
  consequence **A restart** states. After the routing's line, or in a run
  that found the routing as wanted: nothing but an alert not handed off.
- *During the start.* A stop signal before the handlers are installed
  kills the process by the signal. One during the wait for the bus ends the
  wait at once and exits 0. One later in the start is acted on at the first
  turn of the capture, after the card is open, and exits 0 where the rest
  is clean.
- A second stop signal does nothing the first did not.

**stdout and stderr.** stdout is the event lines and must go somewhere that
keeps reading: a file, the supervisor's log, or `turn_watch`, which never
holds the assistant up. A reader that closes makes the assistant write no
further line and go on, as **Watching it** says; a reader that stops
reading without closing holds the capture's thread at its next line, and
nothing in the process ends that. stderr is prose, and a panic's message.
Which thread panicked, where and with what message is `assistant_panicked`
on stdout, written by the panic's hook before Rust's own message goes to
stderr, and is in the body of the alert `stopping: a thread panicked`. A
hook that writes to a reader that has stopped reading waits there, and the
panicking thread does not unwind until the reader moves.

**What it cannot tell a supervisor.** It gives no readiness or liveness
notification. `turn_pipeline_started` on stdout is the first sign that the
pipeline is up, and `capture_level`, every ten seconds, the sign that it
captures. A pipeline that blocks, or does not keep up with the capture for
that long, is given up after `relay.stall_frames` with no block taken for
it, which is to be well above the pipeline's longest call, since the
catching up after a call is counted with it: the example's ten seconds at
16 kHz are.

### Watching it

`//process/turn_watch` shows what a run is doing, from its stdout and its
turn record, as lines a person reads, and keeps the run's health. The
whole view of a run from its start is

```
flex_assistant --settings <FILE> | turn_watch --stdin yes --past show --then follow --record-dir <DIR>
```

with `<DIR>` the statement's `recording.dir`, and the health of a run in
`<DIR>`, as far as its record states it, is

```
turn_watch --stdin no --past skip --then exit --record-dir <DIR>
```

`--stdin yes` reads event lines from standard input: the assistant's stdout,
or any file of event lines, a `turn_replay --record-out` file among them.
A file that is standard input itself (`turn_watch … < <file>`) is read
whole, to the end it has when the reading gets there, and is not followed.
Lines that reach the watch through a pipe, a file's among them (`cat`,
`tail`), are held 4 096 at a time, and what a burst leaves no room for is
dropped and said. A read of a file still being written may end in a part
of its last line, shown as `view not an event line: …` with the `view`
item in trouble; reading the file again reads that line whole.
`--past show` shows the lines already there at the start; `skip` reads
them into the health and shows none. `--then follow` goes on showing every
line as it comes; `--then exit` exits after the past and the health block.
`--record-dir` follows the newest run's record and each later run's; with
`--run <N>`, that run's only, which must have a file at the start. Under
`--then follow` the watch may start before the assistant: it says
`view no record yet; waiting for one` and follows the run that opens.

Each line shows its time, in UTC, from the line itself, and a family:
`card`, `capture`, `wake`, `listen`, `turn`, `brain`, `bus`, `speech`,
`play`, `announce`, `record`, `alert`, `stop`, or `view` for the watch's
own notes. A line with a rule is told as a sentence; a line of any other
name is shown plain, its fields in the order of their keys. A line the
view cannot read is shown and flagged. The health is fifteen items, `run`,
`capture`, `bus`, `channels`, `wakes`, `transcription`, `turns`, `brain`,
`synthesis`, `playback`, `announcements`, `record`, `alerts`, `stop` and
`view`, each `unseen`, `ok` or `TROUBLE` with its figures. A `health:`
line follows every line that changes an item's state, and the whole block
is shown after the past and at the end. A new record id, a restart into
the same directory, starts the health over, once.

A watch on a pipe ends when the pipe does: one Ctrl-C reaches both
processes, and the assistant's last lines come after it, so the first stop
signal is said on stderr and waited past, and the end of standard input,
said as `view input ended`, ends the watch. A second stop signal ends it at
once, for a writer that has stalled. Without `--stdin`, the first stop
signal ends it.

Three cautions. A pipe ties the assistant's stdout to the watcher: a
watcher that is slow or paused loses lines, said as `view <n> lines not
shown`, and never holds the assistant up, but a watcher gone closes the
pipe, and the assistant then writes no further stdout line for the rest of
its run, says so once on stderr and, the bus attached, raises
`stdout can no longer be written`. A run meant to outlive its watcher writes its stdout to a file.
Such a run is watched live with `tail -F <file> | turn_watch --stdin yes …`,
which starts at the file's last ten lines: the health is of the lines read
from there, without what `capture_started` and any earlier line said. The
whole of the run so far is read with `turn_watch --stdin yes --past
<show|skip> --then exit < <file>`. `tail -n +1 -F` sends the whole file
down the pipe at once, and the watch drops and says what it cannot hold.
A watch of the
record alone shows no line of the card, the capture, speech, playback or
alerts, which are on stdout only, and so none of the troubles the
assistant reports: those items stay `unseen`, and `capture`
and `record` show beside `unseen` the count of the one record line each
has. And the view cannot tell a process that died from one that is quiet:
the health block's heading gives the time of the last line read, and a
healthy capture writes `capture_level` on stdout every ten seconds.

## Building

Bazel is the build. It runs on linux x86_64, the one platform it is pinned to
run on, and builds for linux x86_64 and, for the Reachy, linux aarch64, with
the sysroot and ONNX Runtime library of each pinned. On it, a fresh clone
needs bazelisk (as `bazel`), git and make, on a base system with
`bash`, `grep`, `sed`, the coreutils, glibc 2.31 or newer and `libgcc_s`:

```sh
make setup   # once per clone: wires the git hooks
make check   # the gate
```

The tests need no sound card, no installed ALSA and no installed C++ runtime:
every native library they load is pinned and fetched by Bazel. `make help`
lists every target.

### The Reachy payload

```sh
bazel build //payload/reachy
```

writes `bazel-bin/payload/reachy/reachy.tar.gz`, a payload for brenn-os's
app slot on the Reachy Mini, whose computer is a Raspberry Pi CM4. Its root
holds `run`, which brenn-os executes; `flex_assistant`, built for linux
aarch64 and tuned for the CM4's Cortex-A72, which has no Cryptography
Extension; `libonnxruntime.so.1` beside
it, which it finds through `$ORIGIN`; the three wake heads under `models/`;
and the licences under `licences/`. `run` works from the payload's
directory, makes `$TMPDIR/recordings`, the recording directory in RAM the
device's settings name, where `TMPDIR` names a directory, and starts the
assistant on `settings.toml` at the payload's root. It refuses nothing and
writes nothing of its own: the assistant refuses a payload without
`settings.toml`, as `assistant_not_started`, and a recording directory that
is not there, as `capture_failed`. Where its `mkdir` fails, `mkdir`'s
message is on stderr and the assistant is started all the same. `make check` builds the payload, and the build fails at
analysis if anything the assistant links, the Rust toolchain's allocator
library included, was compiled for another CPU or CPU features or below full
optimisation. Any other target is built for the Reachy with
`--platforms=//payload/reachy:cm4`.

The archive built so carries no settings. Its `run` starts the assistant,
which ends at once on `assistant_not_started`, reason `usage`, naming
`settings.toml`. The device's settings, and any other file the public tree
must not hold, such as the bus token or a site wake head, are added by
`payload/reachy/push.sh`, a plain script run from a checkout, which takes
each as an argument `<payload path>=<file>` (the starting point of a
device's `settings.toml` is
`process/flex_assistant/settings.reachy.example.toml`, with the device's
own endpoints, token path, channels and room figures):

```sh
payload/reachy/push.sh <host> settings.toml=<file> [<payload path>=<file>...]
payload/reachy/push.sh -o <archive> settings.toml=<file> [<payload path>=<file>...]
```

The script runs `bazel build //payload/reachy` in its own checkout, unpacks
the public archive into a temporary directory on the workstation, adds each
named file at its path at mode `0644`, whatever its mode on the workstation,
and packs the complete payload again. Relative file and archive paths are
taken from the directory the script is run in. It refuses, before anything
is built, a payload path that is absolute, holds an empty, `.` or `..`
segment or a character other than an ASCII letter or digit or one of
`._-+/`, whatever the locale, is `run` or is given twice; a file that is not
a regular file (a symlink to one is read through); an `-o` archive path that
is a directory or whose directory does not exist; and arguments without
`settings.toml`, since the payload without it is the public one. After the build it refuses a path the public archive
already holds, or one under a file there. With `-o <archive>` in place of
the host it writes the complete archive to `<archive>`, mode `0600` since it
holds the device's secrets, replacing any archive there only once the pack
has succeeded, and contacts no unit. The workstation needs `bash`, the
coreutils, `ssh`, `bazel` and `tar`.

In development, the complete payload goes to a unit by push. It runs the
workstation's `ssh` as root on `<host>` once, the archive on its standard
input, and on the unit takes the
release store's lock, `/run/brenn-app/.lock`, the one brenn-os's fetch and
`brenn-app-activate` take. Under it, it makes
`/run/brenn-app/releases/dev-<UTC time>` and unpacks the archive there as
brenn-os's own install does, every file root's at the archive's mode, and
removes the directory if the unpack fails. It writes nothing outside
`/run/brenn-app`, and runs nothing. It prints the release's path and two
ways to run it:

- **Activate**: `brenn-app-activate` on the release, which runs it as
  brenn-os runs a fetched payload, removes every other release in the
  store, the running one included, and restarts a failing start every 5 s
  until `brenn-app.service` is stopped.
- **In the foreground**, for bring-up: `brenn-app.service` stopped, and
  `run` started by `systemd-run` on the terminal, so a failing start is
  seen once and Ctrl-C ends it. The command copies `brenn-app.service`'s
  account, environment and sandbox as brenn-os stated them when the push
  was written, without its restart policy, and does not follow a later
  change to that unit. A start that passes in the foreground and fails
  under activation is checked first against the unit as it now stands. The
  service stays stopped afterwards, until an activation or
  `systemctl start brenn-app.service`. Nothing removes a release run only
  this way but an activation or a reboot, and the store is capped and holds
  the recordings and checkpoints too, so foreground pushes pile up there;
  the push says to activate a release before running it in the foreground
  to remove the earlier ones.

## Licence

Apache-2.0 for the code; see `LICENSE` and `NOTICE`. The bundled Silero VAD
model is under its own licence, `sansio/silero_vad/model/LICENSE`.

The three openWakeWord graphs are fetched from upstream's release by checksum
and are not redistributed here. They are under CC BY-NC-SA 4.0, and whoever
runs `//sansio/openwakeword_embeddings` or `//sansio/openwakeword` with
them, or builds `//process/wake_score`,
which embeds them, takes on that licence's terms; details in
`sansio/openwakeword/README.md`.

ONNX Runtime is fetched from Maven Central by checksum and is not
redistributed here; it is under the MIT licence, and its third-party notices
are in the artifact fetched, `ThirdPartyNotices.txt`.

The Reachy payload does redistribute: it holds the assistant, ONNX Runtime's
library and the three wake heads. Under `licences/` it carries `LICENSE` and
`NOTICE`, the Silero model's licence as `silero_vad.LICENSE`, openWakeWord's
statement of its graphs' licence as `openwakeword.md`, and ONNX Runtime's
third-party notices as `onnxruntime-ThirdPartyNotices.txt`. It does not carry
ONNX Runtime's own MIT licence text, which the artifact fetched does not
hold, nor the licences of the third-party crates compiled into the
assistant. Whoever hands the archive on to others gathers those.
