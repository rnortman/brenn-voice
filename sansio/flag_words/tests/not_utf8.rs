//! Words that are not UTF-8, refused in the words every caller states. Built
//! from bytes, which only a Unix target's `OsString` takes, so in a binary of
//! its own and not among the library's unit tests.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;

use flag_words::{scan, texts};

const FLAGS: [&str; 2] = ["--card", "--rate"];

fn bytes(b: &[u8]) -> OsString {
    OsString::from_vec(b.to_vec())
}

#[test]
fn a_flag_word_that_is_not_utf8_is_not_a_flag_this_understands() {
    let Err(refused) = scan(&[bytes(b"--c\xffrd"), OsString::from("Flex")], &FLAGS) else {
        panic!("a word that is not UTF-8 is no flag");
    };
    assert_eq!(refused, "\"--c\\xFFrd\" is not a flag this understands");
}

#[test]
fn a_value_that_is_not_utf8_is_refused_by_its_flag() {
    assert_eq!(
        texts(FLAGS, [OsString::from("Flex"), bytes(b"16\xff")]).unwrap_err(),
        "--rate \"16\\xFF\" is not UTF-8"
    );
}
