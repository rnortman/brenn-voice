# Score capture: the Python side of the scorer's parity pins

`capture_scores.py` runs openWakeWord 0.6.0's own `Model.predict` over
1,280-sample chunks and prints one JSON object per chunk. Its output is where
the pinned score tables in `sansio/openwakeword/src/tests.rs` come from:
`python_per_step_scores_regression`, `python_silence_scores_regression` and
`quiet_noise_never_arms` all hold numbers copied out of a run of this script.
The Rust streaming scorer is only a reimplementation of that oracle, so the
tables are the mechanism that catches it drifting away — and they are
trustworthy only as long as anyone can regenerate them.

The script is run by hand in a Python environment. It is not a Bazel target,
no target lists it, and the gate does not run it. The durable artefact is the
tables in the tests.

## Running it

The script takes the three graphs, as `MODULE.bazel` pins them: build
`//sansio/openwakeword:models` and pass the files Bazel fetched. From the
repository root:

```sh
bazel build //sansio/openwakeword:models
base="$(bazel info output_base)"
graph() { bazel cquery --output=files "//sansio/openwakeword:$1" 2>/dev/null | sed "s|^|$base/|"; }
python3 -m venv .venv && .venv/bin/pip install 'openwakeword==0.6.0' onnxruntime
.venv/bin/python sansio/openwakeword/testdata/capture_scores.py \
    --melspec "$(graph melspectrogram)" \
    --embedding "$(graph embedding_model)" \
    --wake "$(graph hey_jarvis)" \
    --fixture silence --fixture quiet-noise \
    --fixture wake-phrase --wake-phrase-wav sansio/silero_vad/testdata/wake-phrase.wav
```

The three built-in fixtures are the same audio the Rust tests build: 4 s of
digital silence, 4 s of quiet uniform noise at RMS ~= 50, and the committed
"Hey Jarvis" clip behind 32,000 samples of silence. `--wav` scores any 16 kHz
mono S16 file instead — a recorded phrase, a room capture — and `--wake` takes
whichever head is being investigated, not just the pinned one. Each chunk
prints as

```json
{"fixture": "silence", "end_sample": 7680, "score": 2.563e-06, "suppressed": false}
```

`suppressed` marks the first five chunks, whose predictions `Model.predict`
zeroes while the model initialises; the Rust stream emits no score for them at
all, so only the unsuppressed rows appear in the tables.

## Why the digests

The script draws the cold-start seed clip from a reimplementation of the Rust
`cold_seed_noise` generator — same recurrence, same seed, same mapping — and
overwrites openWakeWord's randomly drawn embedding history with that clip's
embeddings. Two copies of one generator drift, so both sides carry the same
SHA-256 of the clip: Rust's `cold_seed_matches_pinned_digest` asserts it, and
this script hashes its own clip and refuses to start on a mismatch. The
quiet-noise fixture is pinned the same way on both sides. A re-capture can
therefore only ever be taken from a clip the Rust tests are also checking — a
drifted generator fails loudly instead of quietly re-blessing a different cold
start.

## When to re-capture

Re-run this script and copy the new tables in whenever any of the following
moves, and read the diff before trusting it — a changed score is a claim about
the scorer, not a formality:

- the seed generator: its recurrence, its seed, its amplitude, or the clip
  length;
- the mel window's cold fill or the raw mel lookback;
- any of the three ONNX graphs, including a swap to a different wake head;
- the openWakeWord version (the script refuses to run on anything but the
  pinned one, which is the signal to stop and think rather than a hurdle).
