//! The test binary runs on the pinned ALSA library and the pinned C++
//! runtime, not the host's: its target is declared through both runtime
//! macros.

/// Every mapping in this process of a file whose path contains `name`.
/// `/proc/self/maps` shows the real path of a mapped file, not the runfiles
/// symlink it was found through.
fn mappings(name: &str) -> Vec<String> {
    std::fs::read_to_string("/proc/self/maps")
        .expect("read /proc/self/maps")
        .lines()
        .filter(|line| line.contains(name))
        .map(str::to_owned)
        .collect()
}

/// Every mapping of `name` is under `pinned`: a path anywhere else is a
/// library the pinned one was not, whatever its prefix.
fn assert_all_pinned(name: &str, pinned: &str) {
    let found = mappings(name);
    assert!(!found.is_empty(), "{name} must be mapped");
    assert!(
        found.iter().all(|line| line.contains(pinned)),
        "a {name} not under {pinned} is mapped; the test binary must load the pinned one:\n{}",
        found.join("\n")
    );
}

#[test]
fn both_pinned_runtimes_are_the_ones_loaded() {
    assert_all_pinned("libasound", "debian_libasound2/usr/lib/");
    assert_all_pinned("libstdc++", "debian_libstdcxx6/usr/lib/");
}
