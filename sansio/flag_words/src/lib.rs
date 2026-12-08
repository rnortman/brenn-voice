//! A process's command line scanned for the flags it knows.
//!
//! [`scan`] takes the words a process was started with, its program name
//! stripped, and the flags it knows, each of which takes the next word as its
//! value. It returns one slot per flag, [`Slots`], from which the caller
//! takes each group's values in the order its parse wants them. A value must
//! not start with `--`; `--flag=value` is not a spelling this takes.
//!
//! [`scan_with`] also takes flags that may be given any number of times, whose
//! values the caller takes in the order given with [`Slots::many`].
//! [`scan_switches`] also takes switches: flags that stand alone, take no
//! value and are given at most once, the word after a switch being a word of
//! its own; [`Slots::switch`] says whether one was given.
//!
//! The refusals are four, in the words every process using this states them:
//! a word that is not a known flag "is not a flag this understands", a flag
//! twice "is given more than once" where it was not scanned for as one that
//! may be, a flag with no value after it "needs a
//! value", and, from [`required`] over a slot, a flag the caller needs and
//! was not given "is required". [`all_or_none`] refuses a group given in
//! part: "is required with" the first flag given. What the values mean is
//! the caller's.
//!
//! A value is read as a decimal by [`parse_decimal`], refusing as "is not a
//! decimal" with [`IDENTITY`] or what else the caller names.
//!
//! **Clocks.** None: words and flags are on no clock.

use std::ffi::OsString;
use std::str::FromStr;

/// One slot per flag a [`scan`] or [`scan_with`] was given: for a flag given
/// at most once the value found or none, for a flag that may be given more
/// than once every value found.
///
/// The caller takes each flag's values out with [`Slots::take`],
/// [`Slots::one`] or [`Slots::many`], at most once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slots<'f> {
    slots: Vec<(&'f str, Slot)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Slot {
    Once(Option<OsString>),
    Many(Vec<OsString>),
    Switch(bool),
}

impl Slots<'_> {
    /// The values of `flags`, in its order, each taken out of its slot.
    ///
    /// # Panics
    ///
    /// If a flag of `flags` was not scanned for as one given at most once, or
    /// its value was already taken: the caller asked for a flag its own scan
    /// did not name so.
    pub fn take<const N: usize>(&mut self, flags: &[&str; N]) -> [Option<OsString>; N] {
        flags.map(|flag| self.one(flag))
    }

    /// The value of `flag`, taken out of its slot.
    ///
    /// # Panics
    ///
    /// As [`Slots::take`].
    pub fn one(&mut self, flag: &str) -> Option<OsString> {
        match self.slot(flag) {
            Slot::Once(value) => value,
            Slot::Many(_) => {
                panic!("{flag} was scanned for as one that may be given more than once")
            }
            Slot::Switch(_) => panic!("{flag} was scanned for as a switch"),
        }
    }

    /// Every value of `flag`, in the order given, empty where it was not
    /// given, taken out of its slot.
    ///
    /// # Panics
    ///
    /// If `flag` was not scanned for as one that may be given more than once,
    /// or its values were already taken.
    pub fn many(&mut self, flag: &str) -> Vec<OsString> {
        match self.slot(flag) {
            Slot::Many(values) => values,
            Slot::Once(_) => panic!("{flag} was scanned for as one given at most once"),
            Slot::Switch(_) => panic!("{flag} was scanned for as a switch"),
        }
    }

    /// Whether the switch `flag` was given, taken out of its slot.
    ///
    /// # Panics
    ///
    /// If `flag` was not scanned for as a switch, or was already taken.
    pub fn switch(&mut self, flag: &str) -> bool {
        match self.slot(flag) {
            Slot::Switch(given) => given,
            Slot::Once(_) | Slot::Many(_) => panic!("{flag} was not scanned for as a switch"),
        }
    }

    fn slot(&mut self, flag: &str) -> Slot {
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
    scan_with(words, flags, &[])
}

/// `words`, scanned as [`scan`] scans them for `once`, and for `many`, each
/// flag of which may be given any number of times, its values kept in the
/// order given.
///
/// # Panics
///
/// If a flag is named twice in `once` and `many` together.
pub fn scan_with<'f>(
    words: &[OsString],
    once: &[&'f str],
    many: &[&'f str],
) -> Result<Slots<'f>, String> {
    scan_switches(words, once, many, &[])
}

/// `words`, scanned as [`scan_with`] scans them for `once` and `many`, and
/// for `switches`, each of which takes no value and is given at most once.
/// `Err` is also a switch already given.
///
/// # Panics
///
/// If a flag is named twice in `once`, `many` and `switches` together.
pub fn scan_switches<'f>(
    words: &[OsString],
    once: &[&'f str],
    many: &[&'f str],
    switches: &[&'f str],
) -> Result<Slots<'f>, String> {
    let mut slots: Vec<(&'f str, Slot)> =
        Vec::with_capacity(once.len() + many.len() + switches.len());
    for flag in once {
        slots.push((flag, Slot::Once(None)));
    }
    for flag in many {
        slots.push((flag, Slot::Many(Vec::new())));
    }
    for flag in switches {
        slots.push((flag, Slot::Switch(false)));
    }
    for (i, (flag, _)) in slots.iter().enumerate() {
        assert!(
            !slots[..i].iter().any(|(f, _)| f == flag),
            "{flag} is scanned for twice"
        );
    }
    let mut words = words.iter();
    while let Some(word) = words.next() {
        let flag = word
            .to_str()
            .ok_or_else(|| format!("{word:?} is not a flag this understands"))?;
        let (flag, slot) = slots
            .iter_mut()
            .find(|(f, _)| *f == flag)
            .ok_or_else(|| format!("{flag:?} is not a flag this understands"))?;
        if matches!(slot, Slot::Once(Some(_)) | Slot::Switch(true)) {
            return Err(format!("{flag} is given more than once"));
        }
        if let Slot::Switch(given) = slot {
            *given = true;
            continue;
        }
        let value = words
            .next()
            .filter(|v| !v.to_string_lossy().starts_with("--"))
            .ok_or_else(|| format!("{flag} needs a value"))?
            .clone();
        match slot {
            Slot::Once(slot) => *slot = Some(value),
            Slot::Many(values) => values.push(value),
            Slot::Switch(_) => unreachable!("a switch takes no value"),
        }
    }
    Ok(Slots { slots })
}

/// `slot`'s value, or the refusal of `flag` as not given.
pub fn required(slot: Option<OsString>, flag: &str) -> Result<OsString, String> {
    slot.ok_or_else(|| format!("{flag} is required"))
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
            parse_decimal::<u64>("x", "--n", "count").unwrap_err(),
            "--n \"x\" is not a decimal count"
        );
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

    #[test]
    fn a_flag_of_many_is_given_any_number_of_times_its_values_in_order() {
        for (line, want) in [
            ("--card Flex", vec![]),
            ("--set a=1 --card Flex", vec!["a=1"]),
            (
                "--set a=1 --card Flex --set b=2 --set a=3",
                vec!["a=1", "b=2", "a=3"],
            ),
        ] {
            let mut slots = scan_with(&words(line), &["--card"], &["--set"]).unwrap();
            assert_eq!(slots.one("--card"), given("Flex"), "{line}");
            let want: Vec<OsString> = want.into_iter().map(OsString::from).collect();
            assert_eq!(slots.many("--set"), want, "{line}");
        }
    }

    #[test]
    fn beside_a_flag_of_many_a_flag_of_once_twice_is_still_refused() {
        assert_eq!(
            scan_with(
                &words("--set a=1 --card Flex --set b=2 --card X"),
                &["--card"],
                &["--set"],
            )
            .unwrap_err(),
            "--card is given more than once"
        );
        assert_eq!(
            scan_with(&words("--set a=1 --set"), &["--card"], &["--set"]).unwrap_err(),
            "--set needs a value"
        );
    }

    #[test]
    #[should_panic(expected = "--card was scanned for as one given at most once")]
    fn many_for_a_flag_of_once_panics() {
        let mut slots = scan_with(&[], &["--card"], &["--set"]).unwrap();
        slots.many("--card");
    }

    #[test]
    #[should_panic(expected = "--set was scanned for as one that may be given more than once")]
    fn one_for_a_flag_of_many_panics() {
        let mut slots = scan_with(&[], &["--card"], &["--set"]).unwrap();
        slots.one("--set");
    }

    #[test]
    #[should_panic(expected = "--set was scanned for as one that may be given more than once")]
    fn take_for_a_flag_of_many_panics() {
        let mut slots = scan_with(&[], &["--card"], &["--set"]).unwrap();
        slots.take(&["--card", "--set"]);
    }

    #[test]
    #[should_panic(expected = "--set was not scanned for or was taken already")]
    fn the_values_of_a_flag_of_many_are_taken_once() {
        let mut slots = scan_with(&[], &[], &["--set"]).unwrap();
        slots.many("--set");
        slots.many("--set");
    }

    #[test]
    fn a_switch_takes_no_value_and_is_given_at_most_once() {
        let scanned = |line: &str| scan_switches(&words(line), &["--card"], &["--set"], &["--x"]);
        for (line, switched) in [
            ("--card Flex", false),
            ("--x --card Flex", true),
            ("--set a=1 --card Flex --x", true),
        ] {
            let mut slots = scanned(line).unwrap();
            assert_eq!(slots.switch("--x"), switched, "{line}");
            assert_eq!(slots.one("--card"), given("Flex"), "{line}");
        }
        assert_eq!(
            scanned("--x --card Flex --x").unwrap_err(),
            "--x is given more than once"
        );
        assert_eq!(
            scanned("--x yes --card Flex").unwrap_err(),
            "\"yes\" is not a flag this understands"
        );
    }

    #[test]
    #[should_panic(expected = "--card was not scanned for as a switch")]
    fn switch_for_a_flag_with_a_value_panics() {
        let mut slots = scan_switches(&[], &["--card"], &[], &["--x"]).unwrap();
        slots.switch("--card");
    }

    #[test]
    #[should_panic(expected = "--x was scanned for as a switch")]
    fn one_for_a_switch_panics() {
        let mut slots = scan_switches(&[], &["--card"], &[], &["--x"]).unwrap();
        slots.one("--x");
    }

    #[test]
    #[should_panic(expected = "--x is scanned for twice")]
    fn a_switch_named_among_the_flags_too_panics() {
        let _ = scan_switches(&[], &["--x"], &[], &["--x"]);
    }

    #[test]
    #[should_panic(expected = "--set is scanned for twice")]
    fn a_flag_named_in_both_lists_panics() {
        let _ = scan_with(&[], &["--set"], &["--set"]);
    }
}
