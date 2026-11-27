//! The ALSA library and configuration an `alsa_rust_test` runs on are the
//! pinned ones, not the host's.

use alsa::{Direction, PCM};

/// Every mapping of libasound in this process. `/proc/self/maps` shows the
/// real path of a mapped file, not the runfiles symlink it was found through.
fn libasound_mappings() -> Vec<String> {
    std::fs::read_to_string("/proc/self/maps")
        .expect("read /proc/self/maps")
        .lines()
        .filter(|line| line.contains("libasound"))
        .map(str::to_owned)
        .collect()
}

#[test]
fn the_pinned_library_and_configuration_are_the_ones_in_use() {
    assert!(
        PCM::new("null", Direction::Capture, false).is_ok(),
        "the `null` PCM of //third_party/alsa:null.conf must open"
    );

    let mappings = libasound_mappings();
    assert!(
        !mappings.is_empty(),
        "libasound must be mapped once a PCM has been opened"
    );
    // Every mapping must be the file fetched into @debian_libasound2. A path
    // anywhere else is a library the pinned one was not, whatever its prefix.
    assert!(
        mappings
            .iter()
            .all(|line| line.contains("debian_libasound2/usr/lib/")),
        "a libasound other than @debian_libasound2's is mapped; the test binary must load the pinned one:\n{}",
        mappings.join("\n")
    );

    let err = PCM::new("default", Direction::Capture, false)
        .expect_err("`default` opened, so a configuration other than null.conf was read");
    eprintln!("opening `default` failed as it must: {err}");
}
