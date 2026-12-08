"""Payloads for brenn-os's app slot, checked at analysis to be built tuned.

A payload is a gzip tar whose root holds `run`, the program brenn-os starts,
beside the files `run` uses. `brenn_app_payload` declares one:
`<name>_tree`, a `brenn_app_tree` that builds the payload's files for one
platform in the opt compilation mode and writes the archive's mtree spec;
`<name>_mtree`, that spec as a target; and `<name>`, the archive, written by
tar.bzl's pinned bsdtar.

`brenn_app_tree` carries `tuning_aspect` on its `binary`. The aspect reads,
at analysis, the command line of every Rust and C compile and the environment
of every build-script run that the binary links, the Rust toolchain's
allocator library among them, and the tree fails analysis when one of them is
built for another target, another CPU or CPU features, or below the
optimisation level the rule requires: Rust at opt-level 3, C at -O2 or -O3.
Flags a build script emits at run time are written at execution and are not
seen.

`brenn_app_files` maps files to payload paths for a tree's `extra`: the seam
through which a build adds files the public tree does not hold.
"""

load("@tar.bzl", "tar")

BrennAppFilesInfo = provider(
    doc = "Files to add to a payload, by their path in it.",
    fields = {"entries": "list of (payload path, File) pairs, a path given twice included"},
)

def _single_file(target, what):
    """The one file a target provides, or a failure naming it."""
    files = target.files.to_list()
    if len(files) != 1:
        fail("{}: {} provides {} files, not one".format(what, target.label, len(files)))
    return files[0]

def _brenn_app_files_impl(ctx):
    entries = [
        (path, _single_file(target, ctx.label))
        for target, path in ctx.attr.files.items()
    ]
    return [
        BrennAppFilesInfo(entries = entries),
        DefaultInfo(files = depset([file for _, file in entries])),
    ]

brenn_app_files = rule(
    implementation = _brenn_app_files_impl,
    attrs = {
        "files": attr.label_keyed_string_dict(
            allow_files = True,
            doc = "Each label a single file, its value the file's path in the payload.",
        ),
    },
    doc = "Files to add to a payload through a tree's `extra`. The tree checks their paths.",
)

# --- The tuning aspect ----------------------------------------------------

# `allocator_library` is the Rust toolchain's: the C every Rust binary links.
_FOLLOWED = ("deps", "link_deps", "actual", "allocator_library")

_RUST_TOOLCHAIN = "@rules_rust//rust:toolchain_type"

TuningFactsInfo = provider(
    doc = "What the compiles a target links were built with.",
    fields = {
        "facts": "depset of (label, mnemonic, flag, found) string tuples; found is \"\" where the flag is absent",
    },
)

def _codegen_options(argv):
    """The values of rustc's -C options, in order, in either spelling."""
    options = []
    for i, arg in enumerate(argv):
        if arg in ("-C", "--codegen"):
            if i + 1 < len(argv):
                options.append(argv[i + 1])
        elif arg.startswith("--codegen="):
            options.append(arg[len("--codegen="):])
        elif arg.startswith("-C"):
            options.append(arg[len("-C"):])
    return options

def _last_prefixed(values, prefix):
    """The rest of the last value that starts with `prefix`, or ""."""
    found = ""
    for value in values:
        if value.startswith(prefix):
            found = value[len(prefix):]
    return found

def _target_features(options):
    """rustc's target features after every target-feature option, as "+x,-y"."""
    signs = {}
    for option in options:
        if option.startswith("target-feature="):
            for feature in option[len("target-feature="):].split(","):
                if feature:
                    signs[feature[1:]] = feature[0]
    return ",".join(sorted([sign + name for name, sign in signs.items()]))

def _last_opt_flag(flags):
    """The last -O flag in a C command line, or ""."""
    found = ""
    for flag in flags:
        if flag.startswith("-O"):
            found = flag
    return found

def _action_facts(label, action):
    """The facts one action carries, as tuples."""
    mnemonic = action.mnemonic
    if mnemonic == "Rustc":
        if action.argv == None:
            return [(label, mnemonic, "command line", "")]
        options = _codegen_options(action.argv)
        return [
            (label, mnemonic, "--target", _last_prefixed(action.argv, "--target=")),
            (label, mnemonic, "target-cpu", _last_prefixed(options, "target-cpu=")),
            (label, mnemonic, "target-feature", _target_features(options)),
            (label, mnemonic, "opt-level", _last_prefixed(options, "opt-level=")),
        ]
    if mnemonic == "CppCompile":
        if action.argv == None:
            return [(label, mnemonic, "command line", "")]
        return [
            (label, mnemonic, "--target", _last_prefixed(action.argv, "--target=")),
            (label, mnemonic, "-mcpu", _last_prefixed(action.argv, "-mcpu=")),
            (label, mnemonic, "-O", _last_opt_flag(action.argv)),
        ]
    if mnemonic == "CargoBuildScriptRun":
        env = action.env or {}
        cflags = env.get("CFLAGS", "").split(" ")
        return [
            (label, mnemonic, "TARGET", env.get("TARGET", "")),
            (label, mnemonic, "-mcpu", _last_prefixed(cflags, "-mcpu=")),
            (label, mnemonic, "-O", _last_opt_flag(cflags)),
        ]
    return []

def _followed(rule_attr):
    """The targets a rule names in the followed attributes."""
    targets = []
    for name in _FOLLOWED:
        value = getattr(rule_attr, name, None)
        if type(value) == "list":
            targets.extend(value)
        elif type(value) == "Target":
            targets.append(value)
    return targets

def _tuning_aspect_impl(target, ctx):
    label = str(target.label)
    direct = []
    for action in target.actions:
        direct.extend(_action_facts(label, action))

    # A build script's run is in the target configuration; what it names in
    # `deps`, `script` and `tools` runs on the host and is not shipped.
    if ctx.rule.kind == "cargo_build_script":
        return [TuningFactsInfo(facts = depset(direct))]
    followed = _followed(ctx.rule.attr)
    if _RUST_TOOLCHAIN in ctx.rule.toolchains:
        followed.append(ctx.rule.toolchains[_RUST_TOOLCHAIN])
    return [TuningFactsInfo(facts = depset(
        direct = direct,
        transitive = [t[TuningFactsInfo].facts for t in followed if TuningFactsInfo in t],
    ))]

tuning_aspect = aspect(
    implementation = _tuning_aspect_impl,
    attr_aspects = list(_FOLLOWED),
    toolchains_aspects = [_RUST_TOOLCHAIN],
    doc = "Collects the target, CPU, CPU features and optimisation level of " +
          "every Rust and C compile and every build-script run a binary links, " +
          "through `deps`, `link_deps`, `actual` and the Rust toolchain's " +
          "`allocator_library`. Proc macros are not followed.",
)

def _violation(fact, triple, cpu, features, mcpu):
    """The violation a fact makes against the required tuning, or None."""
    label, mnemonic, flag, found = fact
    if flag == "command line":
        ok = False
    elif flag in ("--target", "TARGET"):
        ok = found == triple
    elif flag == "target-cpu":
        ok = found == cpu
    elif flag == "target-feature":
        ok = all([feature in found.split(",") for feature in features])
    elif flag == "-mcpu":
        ok = found == mcpu
    elif flag == "opt-level":
        ok = found == "3"
    elif flag == "-O":
        ok = found in ("-O2", "-O3")
    else:
        fail("unknown tuning fact {}".format(flag))
    if ok:
        return None
    return "{}: {}: {} is {}".format(label, mnemonic, flag, repr(found) if found else "absent")

def _tuning_violations(facts, triple, cpu, features, mcpu):
    """Every violation among `facts`, sorted."""
    violations = []
    for fact in facts:
        violation = _violation(fact, triple, cpu, features, mcpu)
        if violation:
            violations.append(violation)
    return sorted(violations)

# --- The tree ---------------------------------------------------------------

def _payload_transition_impl(_settings, attr):
    return {
        "//command_line_option:compilation_mode": "opt",
        "//command_line_option:platforms": [str(attr.platform)],
    }

_payload_transition = transition(
    implementation = _payload_transition_impl,
    inputs = [],
    outputs = [
        "//command_line_option:compilation_mode",
        "//command_line_option:platforms",
    ],
)

# Characters a path in the mtree spec may hold without escaping.
_PATH_CHARS = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789._-+/"

def _check_path(path, problems):
    """Records what is wrong with a payload path."""
    if not path:
        problems.append("an empty path")
    elif path.startswith("/"):
        problems.append("{}: absolute".format(path))
    elif ".." in path.split("/") or "." in path.split("/") or "" in path.split("/"):
        problems.append("{}: not a plain relative path".format(path))
    elif path == "run":
        problems.append("run: given by `run`, not by another entry")
    for c in path.elems():
        if c not in _PATH_CHARS:
            problems.append("{}: holds {}".format(path, repr(c)))
            break

def _mtree_line(path, kind, mode, content = None):
    # A path without a slash is relative to the last directory line; with
    # "./" every path is from the root.
    line = "./{} uid=0 gid=0 time=0 type={} mode={}".format(path, kind, mode)
    if content:
        line += " content=" + content.path
    return line

def _brenn_app_tree_impl(ctx):
    payload = str(ctx.label)
    problems = []
    binary = ctx.executable.binary
    entries = [
        ("run", ctx.file.run, "0755"),
        (binary.basename, binary, "0755"),
    ]
    if binary.basename == "run":
        problems.append("run: the binary's own name")
    for target, path in ctx.attr.files.items():
        _check_path(path, problems)
        entries.append((path, _single_file(target, payload), "0644"))
    for path, file in ctx.attr.extra[BrennAppFilesInfo].entries:
        _check_path(path, problems)
        entries.append((path, file, "0644"))

    seen = {}
    for path, _, _ in entries:
        if path in seen:
            problems.append("{}: given twice".format(path))
        seen[path] = True

    directories = {}
    for path in seen:
        parts = path.split("/")
        for i in range(1, len(parts)):
            directories["/".join(parts[:i])] = True
    for path in directories:
        if path in seen:
            problems.append("{}: both a file and a directory".format(path))

    violations = _tuning_violations(
        ctx.attr.binary[TuningFactsInfo].facts.to_list(),
        ctx.attr.triple,
        ctx.attr.cpu,
        ctx.attr.target_features,
        ctx.attr.mcpu,
    )
    if violations:
        problems.append("built otherwise than for {} on {} ({}; C -mcpu={}) at full optimisation:\n    {}".format(
            ctx.attr.triple,
            ctx.attr.cpu,
            ",".join(ctx.attr.target_features),
            ctx.attr.mcpu,
            "\n    ".join(violations),
        ))
    if problems:
        fail("payload {}:\n  {}".format(payload, "\n  ".join(problems)))

    lines = [_mtree_line(d, "dir", "0755") for d in directories]
    lines.extend([
        _mtree_line(path, "file", mode, file)
        for path, file, mode in entries
    ])
    mtree = ctx.actions.declare_file(ctx.label.name + ".mtree")
    ctx.actions.write(mtree, "#mtree\n" + "\n".join(sorted(lines)) + "\n")

    return [
        DefaultInfo(files = depset([file for _, file, _ in entries])),
        OutputGroupInfo(mtree = depset([mtree])),
    ]

brenn_app_tree = rule(
    implementation = _brenn_app_tree_impl,
    cfg = _payload_transition,
    attrs = {
        "binary": attr.label(
            aspects = [tuning_aspect],
            cfg = "target",
            doc = "The program `run` starts, placed at the root under its own name, mode 0755.",
            executable = True,
            mandatory = True,
        ),
        "cpu": attr.string(
            doc = "The CPU every Rust compile must be tuned for, as rustc's target-cpu names it.",
            mandatory = True,
        ),
        "extra": attr.label(
            doc = "A brenn_app_files whose entries join `files` at mode 0644.",
            mandatory = True,
            providers = [BrennAppFilesInfo],
        ),
        "target_features": attr.string_list(
            doc = "rustc target features, each `+name` or `-name`, that every Rust compile must end with.",
        ),
        "files": attr.label_keyed_string_dict(
            allow_files = True,
            doc = "Each label a single file, its value the file's path in the payload.",
        ),
        "mcpu": attr.string(
            doc = "The last -mcpu every C compile and build-script run's CFLAGS must give.",
            mandatory = True,
        ),
        "platform": attr.label(
            doc = "The platform the payload is built for.",
            mandatory = True,
        ),
        "run": attr.label(
            allow_single_file = True,
            doc = "The program brenn-os executes, placed at the root as `run`, mode 0755.",
            mandatory = True,
        ),
        "triple": attr.string(
            doc = "The Rust target triple every compile must target; clang spells it alike.",
            mandatory = True,
        ),
    },
    doc = "A payload's files and mtree spec, built for `platform` in the opt " +
          "compilation mode. Fails analysis on a path given twice, an absolute " +
          "or non-plain path, an entry other than `run` at `run`, or a compile " +
          "of the binary built otherwise than `triple`, `cpu`, `target_features`, " +
          "`mcpu` and full optimisation. Output group: `mtree`.",
)

def brenn_app_payload(name, platform, triple, cpu, target_features, mcpu, run, binary, extra, files = {}, **kwargs):
    """A payload for brenn-os's app slot: `<name>.tar.gz`, gzip, `run` at its root.

    Declares `<name>_tree` (a brenn_app_tree), `<name>_mtree` (its mtree spec)
    and `<name>`, the archive.

    Args:
        name: the archive's target.
        platform: the platform the payload is built for.
        triple: the Rust target triple.
        cpu: rustc's target-cpu for every Rust compile.
        target_features: the rustc target features every Rust compile ends with.
        mcpu: the -mcpu for every C compile and build-script run.
        run: the script brenn-os executes.
        binary: the program `run` starts.
        extra: a brenn_app_files of further entries.
        files: a dict of single-file label to payload path.
        **kwargs: common attributes, passed to every target.
    """
    brenn_app_tree(
        name = name + "_tree",
        platform = platform,
        triple = triple,
        cpu = cpu,
        target_features = target_features,
        mcpu = mcpu,
        run = run,
        binary = binary,
        extra = extra,
        files = files,
        **kwargs
    )
    native.filegroup(
        name = name + "_mtree",
        srcs = [":" + name + "_tree"],
        output_group = "mtree",
        **kwargs
    )
    tar(
        name = name,
        srcs = [":" + name + "_tree"],
        compress = "gzip",
        mtree = ":" + name + "_mtree",
        out = name + ".tar.gz",
        **kwargs
    )
