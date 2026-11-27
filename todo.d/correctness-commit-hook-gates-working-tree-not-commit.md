`.githooks/pre-commit` scans the staged change for secrets but runs `make check`
on the working tree, so a commit can pass the hook while leaving out a file the
check relied on: a crate spec committed without its regenerated lock files, or
a new `.bzl` file that `MODULE.bazel` loads left untracked. Such a commit breaks
every Bazel command at its own `HEAD`, the write hook's scanner build included,
and only CI or a fresh clone sees it. Make the hook check what is being
committed. The candidates cost differently on every commit: refuse a commit
while anything is unstaged or untracked (simple, ends partial staging); run
`make check` in a temporary checkout of the index (exact, but a second Bazel
output base and a cold build unless the caches are shared); or stash unstaged
and untracked work around the check (exact and warm, but that work is at risk
when the pop conflicts or the hook is killed). The hook is the shim
`brenn-scrub init` lays, respelt for Bazel, and brenn-acoustics carries the same
one, so the choice is best made once, for the kit's template. Done when the hook
refuses a commit whose staged tree fails `make check`.
