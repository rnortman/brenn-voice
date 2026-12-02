"""alsa_rust_test: a rust_test that runs on a pinned ALSA library and configuration."""

load("@rules_rust//rust:defs.bzl", "rust_test")

def alsa_rust_test(name, data = [], env = {}, link_deps = [], rule = rust_test, **kwargs):
    """A rust_test for code that opens a PCM.

    The test binary gets a run path to Debian's libasound2 in its runfiles, so
    the host's libasound is never loaded, and ALSA_CONFIG_PATH names
    //third_party/alsa:null.conf, so the host's ALSA configuration is never
    read. That configuration defines the `null` PCM and nothing else.

    Every test target that opens a PCM is declared with this macro and not with
    rust_test. A test that also links ONNX Runtime passes
    `rule = onnxruntime_rust_test`, so the call carries both pinned runtimes.

    Args:
      name: the test target's name.
      data: runfiles, besides the ALSA configuration.
      env: environment, besides ALSA_CONFIG_PATH.
      link_deps: link dependencies, besides the ALSA run-time library.
      rule: the rule or macro the call is handed to, with these additions:
        rust_test, or a macro that takes rust_test's attributes and calls it,
        such as onnxruntime_rust_test.
      **kwargs: passed to rule.
    """
    null_conf = Label("//third_party/alsa:null.conf")
    rule(
        name = name,
        data = data + [null_conf],
        env = env | {"ALSA_CONFIG_PATH": "$(rootpath %s)" % null_conf},
        link_deps = link_deps + [Label("@debian_libasound2//:runtime")],
        **kwargs
    )
