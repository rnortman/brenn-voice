"""onnxruntime_rust_test: a rust_test that loads ONNX Runtime on a pinned C++ runtime."""

load("@rules_rust//rust:defs.bzl", "rust_test")

# TODO(quality-test-runtime-macros-do-not-compose): this macro and
# alsa_rust_test each call rust_test, so no one target can carry both pinned
# runtimes; a test that opens a PCM and links ONNX Runtime needs them to
# compose.
def onnxruntime_rust_test(name, link_deps = [], rustc_flags = [], **kwargs):
    """A rust_test for code that links ONNX Runtime.

    libonnxruntime.so.1 needs libstdc++.so.6. The test binary gets a run path
    to Debian's libstdc++6 in its runfiles, and names libstdc++.so.6 itself,
    so the pinned library is loaded before ONNX Runtime and meets its need.
    Both are required: a binary's run path is not searched for what a library
    it loads needs, so without the binary's own entry the host's libstdc++ is
    loaded.

    Every test target that links ONNX Runtime is declared with this macro and
    not with rust_test.

    Args:
      name: the test target's name.
      link_deps: link dependencies, besides the C++ runtime.
      rustc_flags: rustc flags, besides the one that names the C++ runtime.
      **kwargs: passed to rust_test.
    """
    rust_test(
        name = name,
        link_deps = link_deps + [Label("@debian_libstdcxx6//:runtime")],
        rustc_flags = rustc_flags + [
            "-Clink-arg=-Wl,--no-as-needed,-l:libstdc++.so.6,--as-needed",
        ],
        **kwargs
    )
