//! The default build compiles with debug assertions and integer overflow
//! checks on. These tests read both off their own crate and observe no other.

#[test]
fn debug_assertions_are_on() {
    // `black_box` makes the build's setting a value read at run time, so the
    // test fails as a test rather than being judged a constant.
    assert!(std::hint::black_box(cfg!(debug_assertions)));
}

#[test]
#[should_panic(expected = "overflow")]
fn integer_overflow_panics() {
    // `black_box` keeps the compiler from folding the sum or rejecting it at
    // compile time.
    let max = std::hint::black_box(u8::MAX);
    let sum = max + std::hint::black_box(1u8);
    std::hint::black_box(sum);
}
