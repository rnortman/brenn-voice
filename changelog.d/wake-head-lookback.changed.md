- Checkpoints written by an earlier build are refused: the scorer's saved
  state now holds the front and the heads apart.
- `//sansio/openwakeword` now scores heads over embeddings it is handed as
  messages, and no longer takes audio. `OwwModels` and `OwwGraphs` are
  replaced by `OwwFront` (in `//sansio/openwakeword_embeddings`) and
  `OwwHeads`, loaded over the front's seed; `OwwStream::score` takes one
  embedding's message, and `EmbeddingStream::embed` takes the audio;
  `WAKE_HEARD_SAMPLES` is replaced by `heard_frames(window)` and
  `OwwHeads::heard_frames`, and `OWW_TIMING` by `EMBEDDING_TIMING` and
  `OwwHeads::timing`. `OwwGraph`, which said which graph an error was about,
  is replaced for the front's two graphs by `FrontGraph` (in
  `//sansio/openwakeword_embeddings`), which `EmbeddingError::Load` carries;
  a head is now named by its index, the `head` of `OwwError::Load` and of
  `OwwError::HeadShape`. A head of a window above 41, of an open window, or
  answering other than one value is refused when the heads load.
- The least `front_end.retain_frames` and the `heard_frames` and
  `context_frames` of `wake_scoring_started` are now figures of the heads
  loaded; with heads of sixteen they are unchanged. Their usage texts name
  the wake heads' reach back in frames.
