"""Tests that a planted payload tree fails analysis naming what is wrong with it."""

load("@bazel_skylib//lib:unittest.bzl", "analysistest", "asserts")

def _failure(env):
    """The planted tree's analysis failure, as one string."""
    target = analysistest.target_under_test(env)
    return "\n".join([cause.message for cause in target[AnalysisFailureInfo].causes.to_list()])

def _planted_failure_test_impl(ctx):
    env = analysistest.begin(ctx)
    failure = _failure(env)
    for message in ctx.attr.messages:
        asserts.true(env, message in failure, "missing {}:\n{}".format(message, failure))
    for message in ctx.attr.absent:
        asserts.false(env, message in failure, "holds {}:\n{}".format(message, failure))
    return analysistest.end(env)

_ATTRS = {
    "absent": attr.string_list(doc = "Text the failure must not hold."),
    "messages": attr.string_list(doc = "Text the failure must hold, each."),
}

planted_failure_test = analysistest.make(
    _planted_failure_test_impl,
    attrs = _ATTRS,
    expect_failure = True,
)

# The tree is analysed with every C compile detuned from the command line.
planted_copt_test = analysistest.make(
    _planted_failure_test_impl,
    attrs = _ATTRS,
    config_settings = {"//command_line_option:copt": ["-mcpu=generic"]},
    expect_failure = True,
)
