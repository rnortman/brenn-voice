"""The test that `constrained_tier` fails on a member with a forbidden dependency."""

load("@bazel_skylib//lib:unittest.bzl", "analysistest", "asserts")

def _failure(env):
    """The planted target's analysis failure, as one string."""
    target = analysistest.target_under_test(env)
    return "\n".join([cause.message for cause in target[AnalysisFailureInfo].causes.to_list()])

def _planted_dependency_test_impl(ctx):
    env = analysistest.begin(ctx)
    asserts.expect_failure(env, "//sansio/openwakeword:openwakeword reaches")

    # Reached through `deps`.
    asserts.expect_failure(env, "brenn_voice_crates")

    # Reached through `link_deps`.
    asserts.expect_failure(env, ":onnxruntime")

    # Reached through a dependency's `proc_macro_deps`, two steps away.
    asserts.expect_failure(env, ":thiserror_impl")

    # A member reaching only members, and a reach of what is allowed, are
    # accepted.
    failure = _failure(env)
    asserts.false(env, "xvf_routing:xvf_routing reaches" in failure, failure)
    asserts.false(env, "brenn_stage" in failure, failure)
    return analysistest.end(env)

planted_dependency_test = analysistest.make(
    _planted_dependency_test_impl,
    expect_failure = True,
)
