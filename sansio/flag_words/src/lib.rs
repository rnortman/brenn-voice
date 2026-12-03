//! A process's command line scanned for the flags it knows.
//!
//! [`scan`] takes the words a process was started with, its program name
//! stripped, and the flags it knows, each of which takes the next word as its
//! value. It returns one slot per flag, [`Slots`], from which the caller
//! takes each group's values in the order its parse wants them. A value must
//! not start with `--`; `--flag=value` is not a spelling this takes, and no
//! flag here stands without a value.
//!
//! The refusals are four, in the words every process using this states them:
//! a word that is not a known flag "is not a flag this understands", a flag
//! twice "is given more than once", a flag with no value after it "needs a
//! value", and, from [`required`] and [`all_required`] over a slot, a flag
//! the caller needs and was not given "is required". [`all_or_none`] refuses
//! a group given in part: "is required with" the first flag given. What the
//! values mean is the caller's.
//!
//! A value is read as text, a decimal or a finite number by [`texts`],
//! [`parse_decimal`] and [`parse_finite`], each refusing in the words every
//! process using them states: "is not UTF-8", "is not a decimal" with
//! [`COUNT`] or [`IDENTITY`] or what else the caller names, "is not a finite
//! number".
//!
//! **Clocks.** None: words and flags are on no clock.

use std::ffi::OsString;
use std::str::FromStr;

/// One slot per flag a [`scan`] was given, each the value found or none.
///
/// The caller takes each flag's value out with [`Slots::take`] or
/// [`Slots::one`], at most once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slots<'f> {
    slots: Vec<(&'f str, Option<OsString>)>,
}

impl Slots<'_> {
    /// The values of `flags`, in its order, each taken out of its slot.
    ///
    /// # Panics
    ///
    /// If a flag of `flags` was not scanned for, or its value was already
    /// taken: the caller asked for a flag its own scan did not name.
    pub fn take<const N: usize>(&mut self, flags: &[&str; N]) -> [Option<OsString>; N] {
        flags.map(|flag| self.one(flag))
    }

    /// The value of `flag`, taken out of its slot.
    ///
    /// # Panics
    ///
    /// As [`Slots::take`].
    pub fn one(&mut self, flag: &str) -> Option<OsString> {
        let at = self
            .slots
            .iter()
            .position(|(f, _)| *f == flag)
            .unwrap_or_else(|| panic!("{flag} was not scanned for or was taken already"));
        self.slots.swap_remove(at).1
    }
}

/// `words`, scanned for `flags`: each word is a flag of `flags`, followed by
/// its value. `Err` is the first refusal met, in the order of the words: a
/// word that is not one of `flags` (or is not UTF-8), a flag already given,
/// a flag with no word after it or one that starts with `--`.
///
/// # Panics
///
/// If `flags` names a flag twice.
pub fn scan<'f>(words: &[OsString], flags: &[&'f str]) -> Result<Slots<'f>, String> {
    for (i, flag) in flags.iter().enumerate() {
        assert!(!flags[..i].contains(flag), "{flag} is scanned for twice");
    }
    let mut slots: Vec<(&'f str, Option<OsString>)> = flags.iter().map(|f| (*f, None)).collect();
    let mut words = words.iter();
    while let Some(word) = words.next() {
        let flag = word
            .to_str()
            .ok_or_else(|| format!("{word:?} is not a flag this understands"))?;
        let (flag, slot) = slots
            .iter_mut()
            .find(|(f, _)| *f == flag)
            .ok_or_else(|| format!("{flag:?} is not a flag this understands"))?;
        if slot.is_some() {
            return Err(format!("{flag} is given more than once"));
        }
        let value = words
            .next()
            .filter(|v| !v.to_string_lossy().starts_with("--"))
            .ok_or_else(|| format!("{flag} needs a value"))?;
        *slot = Some(value.clone());
    }
    Ok(Slots { slots })
}

/// `slot`'s value, or the refusal of `flag` as not given.
pub fn required(slot: Option<OsString>, flag: &str) -> Result<OsString, String> {
    slot.ok_or_else(|| format!("{flag} is required"))
}

/// Every value of `slots`, one per flag of `flags` in its order. `Err` names
/// the first flag not given.
pub fn all_required<const N: usize>(
    slots: [Option<OsString>; N],
    flags: &[&str; N],
) -> Result<[OsString; N], String> {
    if let Some(missing) = slots.iter().position(Option::is_none) {
        return Err(format!("{} is required", flags[missing]));
    }
    Ok(slots.map(|v| v.expect("every flag is given")))
}

/// `slots`, one per flag of `flags` in its order: `None` when none is given,
/// else every one. `Err` names the first flag missing and the first given.
pub fn all_or_none<const N: usize>(
    slots: [Option<OsString>; N],
    flags: &[&str; N],
) -> Result<Option<[OsString; N]>, String> {
    let Some(given) = slots.iter().position(Option::is_some) else {
        return Ok(None);
    };
    if let Some(missing) = slots.iter().position(Option::is_none) {
        return Err(format!(
            "{} is required with {}",
            flags[missing], flags[given]
        ));
    }
    Ok(Some(slots.map(|v| v.expect("every flag is given"))))
}

/// `values` as text, in `flags`' order. `Err` names the first value that is
/// not UTF-8 by its flag.
pub fn texts<const N: usize>(
    flags: [&str; N],
    values: [OsString; N],
) -> Result<[String; N], String> {
    let mut texts = Vec::with_capacity(N);
    for (value, flag) in values.into_iter().zip(flags) {
        texts.push(
            value
                .into_string()
                .map_err(|v| format!("{flag} {v:?} is not UTF-8"))?,
        );
    }
    Ok(texts.try_into().expect("one text per flag"))
}

/// What a count's refusal by [`parse_decimal`] says it is not a decimal of.
pub const COUNT: &str = "count";

/// What an identity's refusal by [`parse_decimal`] says it is not a decimal
/// of.
pub const IDENTITY: &str = "u32";

/// Decimal digits only, no sign and no suffix, that fit a `T`; refused as
/// not a decimal `what`, naming `flag`.
pub fn parse_decimal<T: FromStr>(value: &str, flag: &str, what: &str) -> Result<T, String> {
    let refused = || format!("{flag} {value:?} is not a decimal {what}");
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(refused());
    }
    value.parse().map_err(|_| refused())
}

/// A finite number in Rust's decimal notation; refused as not a finite
/// number, naming `flag`.
pub fn parse_finite(value: &str, flag: &str) -> Result<f32, String> {
    value
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
        .ok_or_else(|| format!("{flag} {value:?} is not a finite number"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FLAGS: [&str; 3] = ["--card", "--rate", "--roles"];

    fn words(line: &str) -> Vec<OsString> {
        line.split_whitespace().map(OsString::from).collect()
    }

    fn values(line: &str) -> Result<[Option<OsString>; 3], String> {
        scan(&words(line), &FLAGS).map(|mut s| s.take(&FLAGS))
    }

    fn given(value: &str) -> Option<OsString> {
        Some(OsString::from(value))
    }

    #[test]
    fn flags_in_any_order_fill_their_slots() {
        let want = [given("Flex"), given("16000"), given("mic0")];
        assert_eq!(
            values("--card Flex --rate 16000 --roles mic0"),
            Ok(want.clone())
        );
        assert_eq!(values("--roles mic0 --card Flex --rate 16000"), Ok(want));
        assert_eq!(values("--rate 16000"), Ok([None, given("16000"), None]));
        assert_eq!(values(""), Ok([None, None, None]));
    }

    #[test]
    fn a_word_that_is_not_a_flag_it_knows_is_refused() {
        assert_eq!(
            values("--card Flex --bogus 1").unwrap_err(),
            "\"--bogus\" is not a flag this understands"
        );
        assert_eq!(
            values("Flex").unwrap_err(),
            "\"Flex\" is not a flag this understands"
        );
        assert_eq!(
            values("--card=Flex").unwrap_err(),
            "\"--card=Flex\" is not a flag this understands"
        );
    }

    #[test]
    fn a_flag_given_twice_is_refused() {
        assert_eq!(
            values("--rate 16000 --card Flex --rate 48000").unwrap_err(),
            "--rate is given more than once"
        );
        // Refused as given twice before its second value is looked at.
        assert_eq!(
            values("--rate 16000 --rate").unwrap_err(),
            "--rate is given more than once"
        );
    }

    #[test]
    fn a_flag_with_no_value_or_a_value_starting_with_two_dashes_needs_a_value() {
        assert_eq!(values("--card").unwrap_err(), "--card needs a value");
        assert_eq!(
            values("--card --rate 16000").unwrap_err(),
            "--card needs a value"
        );
        assert_eq!(values("--card --").unwrap_err(), "--card needs a value");
        assert_eq!(values("--card -x"), Ok([given("-x"), None, None]));
    }

    #[test]
    fn an_empty_value_is_a_value() {
        let w = vec![OsString::from("--card"), OsString::new()];
        assert_eq!(
            scan(&w, &FLAGS).unwrap().take(&FLAGS),
            [given(""), None, None]
        );
    }

    #[test]
    fn a_flag_not_given_is_required_by_name() {
        assert_eq!(
            required(given("Flex"), "--card"),
            Ok(OsString::from("Flex"))
        );
        assert_eq!(required(None, "--card").unwrap_err(), "--card is required");
        let [card, rate, roles] = values("--card Flex --roles mic0").unwrap();
        assert_eq!(
            all_required([card.clone(), rate, roles.clone()], &FLAGS).unwrap_err(),
            "--rate is required"
        );
        assert_eq!(
            all_required([card, given("16000"), roles], &FLAGS),
            Ok(["Flex", "16000", "mic0"].map(OsString::from))
        );
        assert_eq!(
            all_required([None, None, None], &FLAGS).unwrap_err(),
            "--card is required"
        );
    }

    #[test]
    fn a_group_is_given_whole_or_not_at_all() {
        assert_eq!(all_or_none([None, None, None], &FLAGS), Ok(None));
        assert_eq!(
            all_or_none([given("Flex"), given("16000"), given("mic0")], &FLAGS),
            Ok(Some(["Flex", "16000", "mic0"].map(OsString::from)))
        );
        assert_eq!(
            all_or_none([None, given("16000"), None], &FLAGS).unwrap_err(),
            "--card is required with --rate"
        );
        assert_eq!(
            all_or_none([given("Flex"), given("16000"), None], &FLAGS).unwrap_err(),
            "--roles is required with --card"
        );
    }

    #[test]
    fn a_value_is_text_by_its_flag() {
        assert_eq!(
            texts(["--card", "--rate"], ["Flex", "16000"].map(OsString::from)),
            Ok(["Flex".to_owned(), "16000".to_owned()])
        );
    }

    #[test]
    fn a_decimal_is_digits_only_and_fits() {
        assert_eq!(
            parse_decimal::<u32>("4294967295", "--n", IDENTITY),
            Ok(u32::MAX)
        );
        for bad in ["", "+7", "-1", "0x7", "7a", "4294967296"] {
            assert_eq!(
                parse_decimal::<u32>(bad, "--n", IDENTITY).unwrap_err(),
                format!("--n {bad:?} is not a decimal u32")
            );
        }
        assert_eq!(
            parse_decimal::<u64>("x", "--n", COUNT).unwrap_err(),
            "--n \"x\" is not a decimal count"
        );
    }

    #[test]
    fn a_finite_number_is_one_rust_reads_and_not_infinite_or_nan() {
        assert_eq!(parse_finite("-0.5", "--x"), Ok(-0.5));
        assert_eq!(parse_finite("1e3", "--x"), Ok(1000.0));
        for bad in ["", "inf", "NaN", "1e39", "one"] {
            assert_eq!(
                parse_finite(bad, "--x").unwrap_err(),
                format!("--x {bad:?} is not a finite number")
            );
        }
    }

    #[test]
    fn groups_are_taken_apart_and_one_flag_alone() {
        let mut slots = scan(
            &words("--play a.wav --card Flex"),
            &["--card", "--rate", "--play"],
        )
        .unwrap();
        assert_eq!(slots.one("--play"), given("a.wav"));
        assert_eq!(slots.take(&["--rate", "--card"]), [None, given("Flex")]);
    }

    #[test]
    #[should_panic(expected = "--card was not scanned for or was taken already")]
    fn a_slot_is_taken_once() {
        let mut slots = scan(&words("--card Flex"), &FLAGS).unwrap();
        slots.one("--card");
        slots.one("--card");
    }

    #[test]
    #[should_panic(expected = "--card is scanned for twice")]
    fn a_flag_is_scanned_for_once() {
        let _ = scan(&[], &["--card", "--rate", "--card"]);
    }
}
