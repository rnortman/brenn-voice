//! The C++ runtime an `onnxruntime_rust_test` runs on is the pinned one, not
//! the host's.

/// Every mapping of libstdc++ in this process. `/proc/self/maps` shows the
/// real path of a mapped file, not the runfiles symlink it was found through.
fn libstdcxx_mappings() -> Vec<String> {
    std::fs::read_to_string("/proc/self/maps")
        .expect("read /proc/self/maps")
        .lines()
        .filter(|line| line.contains("libstdc++"))
        .map(str::to_owned)
        .collect()
}

#[test]
fn the_pinned_cxx_runtime_is_the_one_loaded() {
    let mappings = libstdcxx_mappings();
    assert!(
        !mappings.is_empty(),
        "libstdc++ must be mapped: the test binary names it"
    );
    // Every mapping must be the file fetched into @debian_libstdcxx6. A path
    // anywhere else is a library the pinned one was not, whatever its prefix.
    assert!(
        mappings
            .iter()
            .all(|line| line.contains("debian_libstdcxx6/usr/lib/")),
        "a libstdc++ other than @debian_libstdcxx6's is mapped; the test binary must load the pinned one:\n{}",
        mappings.join("\n")
    );
}
