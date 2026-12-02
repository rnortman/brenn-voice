- Every target is now built optimised by default (`--compilation_mode=opt`
  in the tracked `.bazelrc`): `make build`, `make test`, `make check`,
  `bazel run` and the binaries under `bazel-bin`, brenn-acoustics and the
  crate hub's crates included. Tests run without debug assertions or
  integer overflow checks. For a debug build pass `-c dbg` or
  `-c fastbuild`, or put a `build --compilation_mode=...` line in
  `.bazelrc.user`. A project that depends on these libraries keeps its own
  compilation mode.
