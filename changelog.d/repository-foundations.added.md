- First release of brenn-voice, brenn's voice pipeline, built as libraries
  other projects can use. The code is in three layers: libraries that do no
  I/O and run on any platform (`sansio/`), libraries that do I/O (`io/`), and
  small platform-specific programs that wire them together (`process/`).
- Silero voice activity detection (`//sansio/silero_vad`): says whether a
  block of audio contains speech, using the Silero model on ONNX Runtime. It
  takes the model as bytes and the audio as samples, and does no I/O of its
  own. The Silero model ships with it under its own MIT licence.
- ALSA audio capture (`//io/alsa_pcm`): opens Linux ALSA sound devices,
  captures audio and reads the kernel's clocks.
- The build is Bazel only. Every toolchain, tool and native library it uses
  (ONNX Runtime, and the ALSA and C++ runtimes for tests) is pinned and
  fetched by checksum. `make check` runs every check, and CI runs it on every
  push and pull request.
- Secret scanning blocks a commit, a push or an agent's file write that
  contains a secret.
- Changelog and TODO entries are added as fragment files under `changelog.d/`
  and `todo.d/`.
