"""Tests of the Reachy payload's spec: what `:extra` adds, and the opt build under any `-c`."""

load("@bazel_skylib//lib:unittest.bzl", "analysistest", "asserts")

def _spec(env):
    """The text of the tree's mtree spec, as its analysis writes it."""
    for action in analysistest.target_actions(env):
        if action.mnemonic == "FileWrite" and action.outputs.to_list()[0].path.endswith(".mtree"):
            return action.content
    fail("no mtree written")

def _full_line(spec, path):
    """The spec's line for `path`, or None."""
    for line in spec.split("\n"):
        if line.startswith("./" + path + " "):
            return line
    return None

def _line(spec, path):
    """The spec's line for `path`, without its content, or None."""
    line = _full_line(spec, path)
    return line.split(" content=")[0] if line else None

def _extra_test_impl(ctx):
    env = analysistest.begin(ctx)
    spec = _spec(env)
    for path, source in (
        ("settings.toml", "payload/reachy/testdata/settings.toml"),
        ("extra/extra.txt", "payload/reachy/testdata/extra.txt"),
    ):
        asserts.equals(
            env,
            "./{} uid=0 gid=0 time=0 type=file mode=0644".format(path),
            _line(spec, path),
            spec,
        )
        asserts.true(env, _full_line(spec, path).endswith(" content=" + source), spec)
    asserts.equals(env, "./extra uid=0 gid=0 time=0 type=dir mode=0755", _line(spec, "extra"), spec)
    lines = spec.split("\n")
    asserts.true(
        env,
        lines.index(_line(spec, "extra")) < [i for i, line in enumerate(lines) if line.startswith("./extra/extra.txt ")][0],
        spec,
    )
    return analysistest.end(env)

extra_test = analysistest.make(
    _extra_test_impl,
    config_settings = {
        str(Label("//payload/reachy:extra")): str(Label("//payload/reachy:test_extra")),
    },
)

def _fastbuild_test_impl(ctx):
    env = analysistest.begin(ctx)
    asserts.true(env, _full_line(_spec(env), "run") != None)
    return analysistest.end(env)

# The tree passes its tuning check, and writes its spec, when the command line
# asks for fastbuild.
fastbuild_test = analysistest.make(
    _fastbuild_test_impl,
    config_settings = {"//command_line_option:compilation_mode": "fastbuild"},
)
