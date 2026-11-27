"""alsa_rust_test: a rust_test that runs on a pinned ALSA library and configuration."""

load("@rules_rust//rust:defs.bzl", "rust_test")

# TODO(quality-test-runtime-macros-do-not-compose): this macro and
# onnxruntime_rust_test each call rust_test, so no one target can carry both
# pinned runtimes; a test that opens a PCM and links ONNX Runtime needs them to
# compose.
def alsa_rust_test(name, data = [], env = {}, link_deps = [], **kwargs):
    """A rust_test for code that opens a PCM.

    The test binary gets a run path to Debian's libasound2 in its runfiles, so
    the host's libasound is never loaded, and ALSA_CONFIG_PATH names
    //third_party/alsa:null.conf, so the host's ALSA configuration is never
    read. That configuration defines the `null` PCM and nothing else.

    Every test target that opens a PCM is declared with this macro and not with
    rust_test.

    Args:
      name: the test target's name.
      data: runfiles, besides the ALSA configuration.
      env: environment, besides ALSA_CONFIG_PATH.
      link_deps: link dependencies, besides the ALSA run-time library.
      **kwargs: passed to rust_test.
    """
    null_conf = Label("//third_party/alsa:null.conf")
    rust_test(
        name = name,
        data = data + [null_conf],
        env = env | {"ALSA_CONFIG_PATH": "$(rootpath %s)" % null_conf},
        link_deps = link_deps + [Label("@debian_libasound2//:runtime")],
        **kwargs
    )
