"""A test of the Reachy payload's spec: the opt build under any `-c`."""

load("@bazel_skylib//lib:unittest.bzl", "analysistest", "asserts")

def _spec(env):
    """The text of the tree's mtree spec, as its analysis writes it."""
    for action in analysistest.target_actions(env):
        if action.mnemonic == "FileWrite" and action.outputs.to_list()[0].path.endswith(".mtree"):
            return action.content
    fail("no mtree written")

def _has_line(spec, path):
    """Whether the spec has a line for `path`."""
    for line in spec.split("\n"):
        if line.startswith("./" + path + " "):
            return True
    return False

def _fastbuild_test_impl(ctx):
    env = analysistest.begin(ctx)
    asserts.true(env, _has_line(_spec(env), "run"))
    return analysistest.end(env)

# The tree passes its tuning check, and writes its spec, when the command line
# asks for fastbuild.
fastbuild_test = analysistest.make(
    _fastbuild_test_impl,
    config_settings = {"//command_line_option:compilation_mode": "fastbuild"},
)
