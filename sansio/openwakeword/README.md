# openWakeWord graphs

openWakeWord's chain, raw audio → mel spectrogram → embedding → a wake score
from each head, is two stages on brenn-acoustics' `brenn_stage` protocol.
`//sansio/openwakeword_embeddings` is the front: it reads a span of a
one-channel stream through a `FrameSource` and emits one embedding per
1280-sample chunk, stamped with the stream and the chunk's span.
`//sansio/openwakeword` is the heads: it is handed those embeddings one
message per chunk and emits a message per chunk and head, warm-up or score,
with the same stamp. A scorer for a head of another kind can take the same
embeddings without the front running twice. Both libraries are given the
graphs as bytes and name no wake phrase; this file is about the graphs this
repository pins, and both take them from this package.

**None of the five files is committed to this repository.** `MODULE.bazel`
declares each as a repository Bazel fetches from upstream's release and checks
against the digest below; `BUILD.bazel` here offers them as the filegroups
`:melspectrogram`, `:embedding_model`, `:alexa`, `:hey_jarvis`, `:hey_mycroft`
and `:models` (all five). Bazel fetches them only when a target that needs
them is built, so a dependant that links the library and brings its own
graphs fetches nothing. `//sansio/openwakeword_graphs` embeds the front's
two, `melspectrogram.onnx` and `embedding_model.onnx`, for a binary that
scores with them; no binary embeds a head. A process reads each head from
the file its settings name, and the three heads here serve the tests:
`bazel cquery --output=files //sansio/openwakeword:hey_jarvis` prints where
the fetched file is, which is how a checkout gets a head to copy.

- Source: https://github.com/dscripka/openWakeWord, release `v0.5.1`, download
  base `https://github.com/dscripka/openWakeWord/releases/download/v0.5.1/`.
- Licence: openWakeWord's code is Apache-2.0, but its pre-trained models,
  these five files among them, are under Creative Commons
  Attribution-NonCommercial-ShareAlike 4.0 (CC BY-NC-SA 4.0). The
  NonCommercial term is incompatible with this repository's Apache-2.0
  licence, so the files are fetched from upstream and not committed here.
  Whoever runs the library with them takes on that licence's terms.
- A binary that embeds them carries them: handing such a binary to someone
  else is redistributing the graphs under their licence. Every binary that
  depends on `//sansio/openwakeword_graphs`, `//process/wake_score` among
  them, carries the front's two. A head a process reads from a file is
  under whatever licence it came with.
- Wake phrases: `alexa_v0.1.onnx` detects "Alexa", `hey_jarvis_v0.1.onnx`
  "Hey Jarvis" and `hey_mycroft_v0.1.onnx` "Hey Mycroft".
  `melspectrogram.onnx` and `embedding_model.onnx` are phrase-independent and
  serve any openWakeWord wake head.

| File | sha256 | bytes |
|---|---|---|
| `melspectrogram.onnx` | `ba2b0e0f8b7b875369a2c89cb13360ff53bac436f2895cced9f479fa65eb176f` | 1087958 |
| `embedding_model.onnx` | `70d164290c1d095d1d4ee149bc5e00543250a7316b59f31d056cff7bd3075c1f` | 1326578 |
| `alexa_v0.1.onnx` | `6ff566a01d12670e8d9e3c59da32651db1575d17272a601b7f8a39283dfbae3e` | 854246 |
| `hey_jarvis_v0.1.onnx` | `94a13cfe60075b132f6a472e7e462e8123ee70861bc3fb58434a73712ee0d2cb` | 1271370 |
| `hey_mycroft_v0.1.onnx` | `c2a311e8fa1338de89c31b3b46dc4dffd4af2f9a8d6ddead48893c2d301b1f18` | 857691 |

## The graphs as the library drives them

- `melspectrogram.onnx`: input f32 `[1, n]`, raw 16-bit sample magnitudes
  (not normalised to `[-1, 1]`); output read as frames of 32 mel bins, each
  value scaled `x / 10 + 2`. Valid framing, window 640 samples, hop 160:
  `(n - 640) / 160 + 1` frames for `n >= 640`, none below.
- `embedding_model.onnx`: input f32 `[1, 76, 32, 1]`, a window of 76 mel
  frames; output read as one 96-dimensional embedding.
- Loading the front runs both graphs over a fixed noise clip of four
  seconds and keeps its 41 embeddings, the cold seed: a history of
  embeddings starts from them at a start or a reset, as upstream's does.
- Each wake head: input f32 `[1, W, 96]`, a window of `W` embeddings, the
  count its graph declares, one or more; output read as one sigmoid score.
  The three here, `alexa_v0.1.onnx`, `hey_jarvis_v0.1.onnx` and
  `hey_mycroft_v0.1.onnx`, take 16. The heads' stream keeps a ring of as
  many embeddings as the longest head loaded takes and hands each head the
  most recent `W`, so a head scores the same whichever heads are loaded
  beside it, and a fire reads back `(W - 1) × 1280 + 12 640` frames, 31 840
  for a head of 16. Every head says a warm-up for the first five chunks
  after a start or a reset. A head of a window `W` over 41, longer than the
  cold seed, is held until its window is full: it also says a warm-up on
  every chunk before chunk `W - 41`, so that its first score is of the chunk
  ending `max(6, W - 41) × 1280` frames after the stream's anchor, and a
  head of up to 47 is first scored with every other. Each head is checked
  when the heads are loaded: one whose graph declares other than one input,
  an input that is not a three-dimensional `f32` tensor of 96 values per
  embedding, or a window that is left open or zero, is refused there, and so
  is one that then refuses a probe window or whose first output is not one
  `f32` value. The probe is the cold seed's most recent `W` embeddings, or
  for a head over 41 the seed repeated from its oldest until there are `W`,
  which no stream scores. A head that answers one value that is not finite
  loads, and fails at its first score.

The recipe for the score tables the tests pin, and the provenance of the
"Alexa" and "Hey Mycroft" test clips, are in `testdata/README.md`.
