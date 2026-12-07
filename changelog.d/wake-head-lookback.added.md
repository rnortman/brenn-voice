- A wake head may now read a window of 1 to 41 embeddings, the count its
  graph declares, where every head had to read sixteen. Heads of different
  windows load side by side: the scorer keeps as many embeddings as the
  longest window and hands each head the most recent it reads, so a head's
  scores do not depend on the heads loaded beside it.
- A new library, `//sansio/openwakeword_embeddings`: openWakeWord's front,
  audio in and one embedding per 80 ms chunk out, as a stage of its own. A
  component that scores heads over those embeddings runs without the front
  being run twice.
- `wake_scoring_started` states each word's `window`, the embeddings its head
  reads.
- `//process/wake_scoring_pipeline`'s `ChannelScorer` drives one channel's
  front and heads together, reset, saved and restored as one, for a caller
  that scores one channel without the claims; `wake_score` runs on it. It
  refuses heads of other windows before the front reads the span, through
  the new `OwwStream::check`.
