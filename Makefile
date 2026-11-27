# Bazel is the build. Every recipe here is a spelled-out Bazel invocation, so
# `check` is one definition that the pre-commit hook and CI both run,
# reproducible on a fresh clone with nothing installed but bazelisk.

# Recipes run under bash with -e and pipefail, so a failing command anywhere in a
# chain or a pipeline fails the target. Without this a broken step degrades into a
# green result, which is the worst thing a gate can do.
SHELL := /bin/bash
.SHELLFLAGS := -eu -o pipefail -c

.DEFAULT_GOAL := help

SCRUB := bazel run //tools/scrub:brenn-scrub --

CHANGES := bazel run //tools/allthechanges --

.PHONY: help
help:
	@echo "Repo-root targets (all of them run Bazel):"
	@echo "  make check          the gate: scrub kit, fragment lint, build, test, rustfmt, clippy, buildifier, tree scan"
	@echo "  make build          build every target"
	@echo "  make test           run every test, without the lint aspect"
	@echo "  make fix            rustfmt and buildifier the tree in place"
	@echo "  make repin          regenerate the three crate hubs' locks"
	@echo "  make todo-gather    fold todo.d fragments into TODO.md"
	@echo "  make changes        run allthechanges (ARGS=\"query\", ARGS=\"todo query\", ...)"
	@echo "  make setup          lay the scrub kit and wire git at .githooks (once per clone)"
	@echo "  make scrub-tree     whole-tree secret sweep"
	@echo "  make clean          drop Bazel's outputs for this workspace"

# The scrub kit check is cheap and its failure the most important, so it runs
# first. The fragment lint makes a malformed changelog.d or todo.d fragment
# fail here rather than at release time. The tree scan runs last: it is the
# backstop that sees the whole tracked tree. Every tool is pinned in
# MODULE.bazel and fetched by checksum, so no step can skip.
.PHONY: check
check:
	$(SCRUB) init --check
	$(CHANGES) query
	$(CHANGES) todo query
	bazel test --config=lint //...
	$(SCRUB) tree

.PHONY: build
build:
	bazel build //...

.PHONY: test
test:
	bazel test //...

# Passthrough to allthechanges for queries and dry runs:
# `make changes ARGS="todo query"`,
# `make changes ARGS="gather --version 0.1.0 --dry-run"`.
ARGS ?=
.PHONY: changes
changes:
	$(CHANGES) $(ARGS)

.PHONY: todo-gather
todo-gather:
	$(CHANGES) todo gather

# Scoped to what `check` enforces that has a fixer, so `make fix && make check`
# is a clean cycle: rustfmt over the repository's own Rust, then buildifier.
# clippy findings are fixed by hand.
.PHONY: fix
fix:
	bazel run @rules_rust//:rustfmt
	bazel run //tools/buildifier

# Re-renders the three crate hubs, the repository's own under
# third_party/crates and the two gate tools' under tools/scrub and
# tools/allthechanges, with the pinned cargo. A crate lock that no longer
# matches MODULE.bazel fails every Bazel command that evaluates the crate
# extension, and the repin is the repair. A hub whose inputs did not change
# renders byte-identically. Commit every lock file that changed.
.PHONY: repin
repin:
	CARGO_BAZEL_REPIN=1 bazel fetch --repo=@scrub_crates --repo=@allthechanges_crates --repo=@brenn_voice_crates

# Lay the scrub kit and wire git at the tracked hooks directory through the
# kit's own init, which sets core.hooksPath, removes a stale
# .git/hooks/pre-commit and lays nothing that is already present. Idempotent;
# run once per clone.
.PHONY: setup
setup:
	@command -v bazel >/dev/null 2>&1 || { \
	    echo "bazel not found on PATH: install bazelisk as 'bazel'; every gate runs through it." >&2; \
	    exit 1; }
	$(SCRUB) init

.PHONY: scrub-tree
scrub-tree:
	$(SCRUB) tree

.PHONY: clean
clean:
	bazel clean
