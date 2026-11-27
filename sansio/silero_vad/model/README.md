# Silero VAD model

The ONNX graph `//sansio/silero_vad` runs. Silero VAD scores P(speech) per
512-sample (32 ms at 16 kHz) chunk of mono audio, carrying a recurrent state
tensor from one chunk to the next.

- Source: https://github.com/snakers4/silero-vad, file
  `src/silero_vad/data/silero_vad.onnx` at commit
  `bfdc0193023f121ea5b3cc7b176dbed570a68a59`.
- License: MIT; the text is [`LICENSE`](LICENSE), beside this file.
- Graph: inputs `input` (f32 `[1, 576]`, normalized to `[-1, 1]`), `state`
  (f32 `[2, 1, 128]`, the recurrent LSTM state), `sr` (int64 scalar, `16000`);
  outputs `output` (f32 `[1, 1]`, P(speech)) and `stateN` (f32 `[2, 1, 128]`,
  the next state).

The `input` length is the graph's contract, and getting it wrong is silent. The
graph *declares* `input` dims dynamic (`[0, 0]`), so ONNX Runtime accepts any
length without complaint — but the model is fed **576 = 64 samples of context +
a 512-sample chunk**, where the context is the previous chunk's trailing 64
samples (zeros at cold start) and 512 is the hop. Fed the bare 512-sample
chunk, it yields a confident, stable, wrong P≈0.003 on clear speech.

The commit and the sha256 below are the whole identity of these bytes, and a
version name is not. Upstream ships successive graphs at that one path, its
tagged releases carry different bytes there, and the commit these bytes come
from is one whose message announces a different version number than the graph
here was ever called. So a re-fetch that names anything but the commit can
quietly return a different model, which the library would run without
complaint. Re-fetch is mechanical: download the file at that commit and confirm
its sha256 below.

| File | sha256 | bytes |
|---|---|---|
| `silero_vad.onnx` | `1a153a22f4509e292a94e67d6f9b85e8deb25b4988682b7e174c65279d8788e3` | 2327524 |

The test `the_committed_graph_is_the_pinned_bytes` in `//sansio/silero_vad`
asserts both columns against this file, so a re-fetch that lands different
bytes turns the gate red.
