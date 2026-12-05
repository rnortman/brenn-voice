use super::{Section, Statement, quoted};

fn statement(text: &str) -> Statement {
    Statement::parse(text).expect("the test's statement is TOML")
}

/// The one key `key` of `[s]`, read by `read`, with the section's own checks.
fn one<T>(text: &str, read: impl FnOnce(&mut Section) -> Result<T, String>) -> Result<T, String> {
    statement(text).section("s", read)
}

#[test]
fn a_document_that_is_not_toml_is_refused_with_its_line() {
    let refusal = Statement::parse("[s]\nk = 1\nk = = 2\n").unwrap_err();
    assert!(refusal.starts_with("line 3, column 5: "), "{refusal}");
    assert!(!refusal.contains('\n'), "{refusal}");
}

#[test]
fn a_key_given_twice_is_refused_with_its_line() {
    let refusal = Statement::parse("[s]\nk = 1\nk = 2\n").unwrap_err();
    assert!(refusal.starts_with("line 3, column 1: "), "{refusal}");
    assert!(refusal.contains("duplicate key"), "{refusal}");
}

#[test]
fn a_table_given_twice_is_refused_with_its_line() {
    let refusal = Statement::parse("[s]\nk = 1\n[s]\nj = 2\n").unwrap_err();
    assert!(refusal.contains("line 3"), "{refusal}");
}

#[test]
fn a_document_that_is_not_toml_is_refused_without_repeating_its_line() {
    let refusal = Statement::parse("[s]\nurl = \"http://user:secret@host\n").unwrap_err();
    assert!(refusal.starts_with("line 2, column "), "{refusal}");
    assert!(!refusal.contains("secret"), "{refusal}");
    assert!(!refusal.contains('\n'), "{refusal}");
    let refusal = Statement::parse("[s]\nk = \"\u{1b}[2J\n").unwrap_err();
    assert!(!refusal.contains('\u{1b}'), "{refusal}");
}

#[test]
fn a_section_is_read_and_the_statement_finishes() {
    let mut statement = statement("[relay]\nqueue_blocks = 8\n");
    assert!(statement.holds("relay"));
    let blocks: usize = statement
        .section("relay", |relay| relay.count("queue_blocks"))
        .unwrap();
    assert_eq!(blocks, 8);
    assert!(!statement.holds("relay"));
    statement.finish().unwrap();
}

#[test]
fn any_spelling_of_the_same_tables_is_the_same_statement() {
    for text in [
        "[s]\na = 1\nb = \"x\"\n",
        "s = { b = \"x\", a = 1 }\n",
        "s.a = 1\ns.b = \"x\"\n",
    ] {
        let read = one(text, |s| Ok((s.count::<u32>("a")?, s.text("b")?)));
        assert_eq!(read, Ok((1, "x".to_string())), "{text}");
    }
}

#[test]
fn a_missing_section_is_required() {
    let refusal = statement("").section("relay", |_| Ok(())).unwrap_err();
    assert_eq!(refusal, "[relay] is required");
}

#[test]
fn a_section_that_is_not_a_table_is_refused() {
    let refusal = statement("relay = 3\n")
        .section("relay", |_| Ok(()))
        .unwrap_err();
    assert_eq!(refusal, "[relay] is a whole number, not a table");
    let refusal = statement("[[s]]\nurl = \"http://user:secret@host\"\n")
        .optional_section("s", |_| Ok(()))
        .unwrap_err();
    assert_eq!(refusal, "[s] is an array of tables, not a table");
}

#[test]
fn an_optional_section_absent_is_none() {
    let mut statement = statement("");
    assert_eq!(statement.optional_section("s", |_| Ok(1)), Ok(None));
    statement.finish().unwrap();
}

#[test]
fn an_optional_section_stated_is_read() {
    let read = statement("[s]\nk = true\n").optional_section("s", |s| s.flag("k"));
    assert_eq!(read, Ok(Some(true)));
}

#[test]
fn a_key_the_reader_did_not_take_is_refused_naming_it() {
    let refusal = one("[s]\nk = 1\nretane = 2\n", |s| s.count::<u32>("k")).unwrap_err();
    assert_eq!(refusal, "s.retane is not a key this understands");
    let refusal = statement("[s]\nk = 1\n")
        .optional_section("s", |_| Ok(()))
        .unwrap_err();
    assert_eq!(refusal, "s.k is not a key this understands");
    let refusal = statement("[[w]]\nk = 1\n[[w]]\nk = 2\nj = 3\n")
        .sections("w", |w| w.count::<u32>("k"))
        .unwrap_err();
    assert_eq!(refusal, "w[1].j is not a key this understands");
}

#[test]
fn the_reader_s_own_refusal_comes_before_the_unknown_key() {
    let refusal = one("[s]\nretane = 2\n", |_| Err::<(), _>("mine".to_string())).unwrap_err();
    assert_eq!(refusal, "mine");
    let refusal = statement("[s]\nretane = 2\n")
        .optional_section("s", |_| Err::<(), _>("mine".to_string()))
        .unwrap_err();
    assert_eq!(refusal, "mine");
    let refusal = statement("[[w]]\nretane = 2\n")
        .sections("w", |_| Err::<(), _>("mine".to_string()))
        .unwrap_err();
    assert_eq!(refusal, "mine");
}

#[test]
fn sections_are_read_in_the_document_s_order() {
    let names = statement("[[w]]\nn = \"b\"\n[[w]]\nn = \"a\"\n[[w]]\nn = \"c\"\n")
        .sections("w", |w| w.text("n"))
        .unwrap();
    assert_eq!(names, ["b", "a", "c"]);
}

#[test]
fn sections_absent_are_empty() {
    let read = statement("").sections("w", |w| w.text("n")).unwrap();
    assert!(read.is_empty());
}

#[test]
fn sections_that_are_not_an_array_of_tables_are_refused() {
    let refusal = statement("[w]\nurl = \"http://user:secret@host\"\n")
        .sections("w", |_| Ok(()))
        .unwrap_err();
    assert_eq!(refusal, "[[w]] is a table, not an array of tables");
    let refusal = statement("w = [1, 2]\n")
        .sections("w", |_| Ok(()))
        .unwrap_err();
    assert_eq!(refusal, "[[w]] is an array, not an array of tables");
    let refusal = statement("w = \"x\"\n")
        .sections("w", |_| Ok(()))
        .unwrap_err();
    assert_eq!(refusal, "[[w]] is a string, not an array of tables");
}

#[test]
#[should_panic(expected = "[s] is read twice")]
fn a_section_asked_for_twice_is_a_reader_s_fault() {
    let mut statement = statement("[s]\n");
    statement.section("s", |_| Ok(())).unwrap();
    let _ = statement.optional_section("s", |_| Ok(()));
}

#[test]
fn finish_names_a_section_nobody_read() {
    assert_eq!(
        statement("[front_end_lines]\ndetail = 1\n").finish(),
        Err("[front_end_lines] is not a section this process reads".to_string())
    );
    assert_eq!(
        statement("[[word]]\nname = \"x\"\n").finish(),
        Err("[[word]] is not a section this process reads".to_string())
    );
    assert_eq!(
        statement("stray = 1\n").finish(),
        Err("stray is not a section this process reads".to_string())
    );
}

#[test]
fn a_missing_key_is_required() {
    assert_eq!(
        one("[s]\n", |s| s.text("k")),
        Err("s.k is required".to_string())
    );
    assert_eq!(
        statement("[[w]]\n").sections("w", |w| w.count::<u32>("k")),
        Err("w[0].k is required".to_string())
    );
}

#[test]
fn text_takes_a_string_and_refuses_each_other_kind() {
    assert_eq!(one("[s]\nk = \"a b\"\n", |s| s.text("k")), Ok("a b".into()));
    for (value, written) in [
        ("1", "1"),
        ("1.5", "1.5"),
        ("true", "true"),
        ("[\"a\"]", "[\"a\"]"),
        ("{ a = 1 }", "{ a = 1 }"),
        ("1979-05-27", "1979-05-27"),
    ] {
        assert_eq!(
            one(&format!("[s]\nk = {value}\n"), |s| s.text("k")),
            Err(format!("s.k {written} is not a string"))
        );
    }
}

#[test]
fn optional_text_absent_is_none_and_stated_is_read() {
    assert_eq!(one("[s]\n", |s| s.optional_text("k")), Ok(None));
    assert_eq!(
        one("[s]\nk = \"x\"\n", |s| s.optional_text("k")),
        Ok(Some("x".into()))
    );
    assert_eq!(
        one("[s]\nk = 2\n", |s| s.optional_text("k")),
        Err("s.k 2 is not a string".to_string())
    );
}

#[test]
fn texts_takes_an_array_of_strings() {
    assert_eq!(
        one("[s]\nk = [\"a\", \"b\"]\n", |s| s.texts("k")),
        Ok(vec!["a".to_string(), "b".to_string()])
    );
    assert_eq!(
        one("[s]\nk = \"a\"\n", |s| s.texts("k")),
        Err("s.k \"a\" is not an array of strings".to_string())
    );
    assert_eq!(
        one("[s]\nk = [\"a\", 2]\n", |s| s.texts("k")),
        Err("s.k[1] 2 is not a string".to_string())
    );
}

#[test]
fn count_takes_a_whole_number_that_fits() {
    assert_eq!(one("[s]\nk = 16000\n", |s| s.count::<u32>("k")), Ok(16000));
    assert_eq!(
        one("[s]\nk = 4294967296\n", |s| s.count::<u64>("k")),
        Ok(4_294_967_296)
    );
    assert_eq!(one("[s]\nk = 0\n", |s| s.count::<usize>("k")), Ok(0));
}

#[test]
fn count_refuses_a_negative_a_too_large_a_float_and_a_string() {
    for (value, what) in [
        ("-1", "a whole number that fits u32"),
        ("4294967296", "a whole number that fits u32"),
        ("16000.0", "a whole number"),
        ("\"16000\"", "a whole number"),
        ("true", "a whole number"),
    ] {
        assert_eq!(
            one(&format!("[s]\nk = {value}\n"), |s| s.count::<u32>("k")),
            Err(format!("s.k {value} is not {what}"))
        );
    }
    assert_eq!(
        one("[s]\nk = -1\n", |s| s.count::<usize>("k")),
        Err("s.k -1 is not a whole number that fits usize".to_string())
    );
}

#[test]
fn count_above_zero_takes_a_count_and_refuses_zero() {
    assert_eq!(one("[s]\nk = 1\n", |s| s.count_above_zero("k")), Ok(1));
    assert_eq!(
        one("[s]\nk = 0\n", |s| s.count_above_zero("k")),
        Err("s.k 0 is not above zero".to_string())
    );
    assert_eq!(
        one("[s]\nk = -1\n", |s| s.count_above_zero("k")),
        Err("s.k -1 is not a whole number that fits u64".to_string())
    );
}

#[test]
fn integers_takes_an_array_each_fitting() {
    assert_eq!(
        one("[s]\nk = [0, 255]\n", |s| s.integers::<u8>("k")),
        Ok(vec![0u8, 255])
    );
    assert_eq!(
        one("[s]\nk = [-3, 7]\n", |s| s.integers::<i64>("k")),
        Ok(vec![-3i64, 7])
    );
    assert_eq!(
        one("[s]\nk = [0, 256]\n", |s| s.integers::<u8>("k")),
        Err("s.k[1] 256 is not a whole number that fits u8".to_string())
    );
    assert_eq!(
        one("[s]\nk = [1.0]\n", |s| s.integers::<u8>("k")),
        Err("s.k[0] 1.0 is not a whole number".to_string())
    );
    assert_eq!(
        one("[s]\nk = 1\n", |s| s.integers::<u8>("k")),
        Err("s.k 1 is not an array of whole numbers".to_string())
    );
}

#[test]
fn optional_integers_absent_is_none_and_stated_is_read() {
    assert_eq!(one("[s]\n", |s| s.optional_integers::<u8>("k")), Ok(None));
    assert_eq!(
        one("[s]\nk = [1]\n", |s| s.optional_integers::<u8>("k")),
        Ok(Some(vec![1u8]))
    );
    assert_eq!(
        one("[s]\nk = [-1]\n", |s| s.optional_integers::<u8>("k")),
        Err("s.k[0] -1 is not a whole number that fits u8".to_string())
    );
}

#[test]
fn finite_takes_a_float_or_an_integer() {
    assert_eq!(one("[s]\nk = -6.5\n", |s| s.finite::<f64>("k")), Ok(-6.5));
    assert_eq!(one("[s]\nk = 12\n", |s| s.finite::<f32>("k")), Ok(12.0));
}

#[test]
fn finite_refuses_nan_inf_and_a_string() {
    for value in ["nan", "inf", "-inf", "\"1.0\"", "false"] {
        assert_eq!(
            one(&format!("[s]\nk = {value}\n"), |s| s.finite::<f64>("k")),
            Err(format!("s.k {value} is not a finite number"))
        );
    }
    assert_eq!(
        one("[s]\nk = 1e300\n", |s| s.finite::<f32>("k")),
        Err("s.k 1e300 is not a finite number".to_string())
    );
    assert_eq!(one("[s]\nk = 1e300\n", |s| s.finite::<f64>("k")), Ok(1e300));
}

#[test]
fn finites_takes_an_array_of_finite_numbers() {
    assert_eq!(
        one("[s]\nk = [-30, 0.5, 30]\n", |s| s.finites("k")),
        Ok(vec![-30.0, 0.5, 30.0])
    );
    assert_eq!(
        one("[s]\nk = [1, nan]\n", |s| s.finites("k")),
        Err("s.k[1] nan is not a finite number".to_string())
    );
    assert_eq!(
        one("[s]\nk = 1\n", |s| s.finites("k")),
        Err("s.k 1 is not an array of finite numbers".to_string())
    );
}

#[test]
fn finite_or_none_takes_none_or_a_number() {
    assert_eq!(
        one("[s]\nk = \"none\"\n", |s| s.finite_or_none::<f64>("k")),
        Ok(None)
    );
    assert_eq!(
        one("[s]\nk = -60\n", |s| s.finite_or_none::<f64>("k")),
        Ok(Some(-60.0))
    );
    assert_eq!(
        one("[s]\nk = -1.25\n", |s| s.finite_or_none::<f64>("k")),
        Ok(Some(-1.25))
    );
    for value in ["\"None\"", "\"\"", "inf", "true"] {
        assert_eq!(
            one(&format!("[s]\nk = {value}\n"), |s| s
                .finite_or_none::<f64>("k")),
            Err(format!("s.k {value} is not \"none\" or a finite number"))
        );
    }
    assert_eq!(
        one("[s]\n", |s| s.finite_or_none::<f64>("k")),
        Err("s.k is required".to_string())
    );
    assert_eq!(
        one("[s]\nk = -1.25\n", |s| s.finite_or_none::<f32>("k")),
        Ok(Some(-1.25))
    );
    assert_eq!(
        one("[s]\nk = 1e300\n", |s| s.finite_or_none::<f32>("k")),
        Err("s.k 1e300 is not \"none\" or a finite number".to_string())
    );
}

#[test]
fn flag_takes_true_or_false() {
    assert_eq!(one("[s]\nk = false\n", |s| s.flag("k")), Ok(false));
    assert_eq!(
        one("[s]\nk = \"on\"\n", |s| s.flag("k")),
        Err("s.k \"on\" is not true or false".to_string())
    );
}

#[test]
fn name_is_the_key_s_path() {
    let names = statement("[[w]]\n[[w]]\n")
        .sections("w", |w| Ok(w.name("route")))
        .unwrap();
    assert_eq!(names, ["w[0].route", "w[1].route"]);
}

#[test]
fn a_string_is_written_as_toml_writes_it() {
    assert_eq!(
        one("[s]\nk = \"a\\\"b\\\\c\\n\\u0001\"\n", |s| s
            .count::<u32>("k")),
        Err(r#"s.k "a\"b\\c\n\u0001" is not a whole number"#.to_string())
    );
    assert_eq!(
        one("[s]\nk = { \"a b\" = 1 }\n", |s| s.count::<u32>("k")),
        Err(r#"s.k { "a b" = 1 } is not a whole number"#.to_string())
    );
}

#[test]
fn quoted_writes_a_string_as_the_refusals_do() {
    let text = "a \"b\" \\ c\nd\u{1}";
    assert_eq!(quoted(text), r#""a \"b\" \\ c\nd\u0001""#);
    assert_eq!(
        one(&format!("[s]\nk = {}\n", quoted(text)), |s| s.flag("k")),
        Err(format!("s.k {} is not true or false", quoted(text)))
    );
}
