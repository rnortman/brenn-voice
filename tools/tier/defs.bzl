"""The constrained tier, checked at analysis.

`constrained_tier` fails the analysis of its own target when one of its
`members` reaches, through `deps`, `proc_macro_deps` or `link_deps`, a target
that is neither a member nor in `allowed`. Those three attributes are the ones
through which a library links code; `data` and `compile_data` are not
followed. The rule builds nothing and runs no program.
"""

_ATTRS = ("deps", "proc_macro_deps", "link_deps")

TierReachInfo = provider(
    doc = "The labels a target reaches through the linking attributes.",
    fields = {"reached": "depset of Label: every target reached, not the target itself"},
)

def _linked(rule_attr):
    """Lists the targets a rule names in its linking attributes."""
    targets = []
    for name in _ATTRS:
        value = getattr(rule_attr, name, None)
        if type(value) == "list":
            targets.extend(value)
    return targets

def _tier_aspect_impl(_target, ctx):
    linked = _linked(ctx.rule.attr)

    # A source file named in one of the attributes carries no provider: its
    # label is reached, and it reaches nothing further.
    return [TierReachInfo(reached = depset(
        direct = [t.label for t in linked],
        transitive = [t[TierReachInfo].reached for t in linked if TierReachInfo in t],
    ))]

tier_aspect = aspect(
    implementation = _tier_aspect_impl,
    attr_aspects = list(_ATTRS),
    doc = "Collects every label reached through the linking attributes.",
)

def _constrained_tier_impl(ctx):
    members = {m.label: True for m in ctx.attr.members}
    allowed = {a.label: True for a in ctx.attr.allowed}
    violations = []
    for member in ctx.attr.members:
        for label in sorted(member[TierReachInfo].reached.to_list(), key = str):
            if label not in members and label not in allowed:
                violations.append("  {} reaches {}".format(member.label, label))
    if violations:
        fail("constrained tier {}: a member reaches a target that is neither a member nor allowed:\n{}".format(
            ctx.label,
            "\n".join(violations),
        ))
    return [DefaultInfo()]

constrained_tier = rule(
    implementation = _constrained_tier_impl,
    attrs = {
        "allowed": attr.label_list(
            doc = "Targets outside the tier a member may reach.",
        ),
        "members": attr.label_list(
            aspects = [tier_aspect],
            doc = "The libraries of the tier.",
            mandatory = True,
        ),
    },
    doc = "Fails analysis when a member reaches a target that is neither a member nor allowed.",
)
