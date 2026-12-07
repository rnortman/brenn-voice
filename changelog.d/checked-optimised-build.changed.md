- The optimised build now has debug assertions and integer overflow checks on,
  in every crate, so the gate's tests run with them, and a process built here
  panics on an integer overflow or a failed debug assertion where it wrapped
  or went on before. A dependant's build is not changed.
