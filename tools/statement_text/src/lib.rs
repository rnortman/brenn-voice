//! Edits of a settings statement's text, for tests that start from one
//! statement and change one thing in it.
//!
//! A header is a section's line as the statement writes it, `[card]` or
//! `[[word]]`, alone on its line; the section runs from the line after it to
//! the next line that starts with `[`, or to the end. A key's line is
//! `key = value` on one line inside the section. Every function panics,
//! naming what it looked for, where the header or the key is not there.
//!
//! [`written`] puts a statement in a file of its own and gives the command
//! line `--settings <FILE>` that names it.
//!
//! **Clocks.** None: these edit and write text.

use std::ffi::OsString;

/// A statement written to `settings.toml` in a temporary directory of its
/// own, which is removed when this is dropped, and the command line that
/// names it.
pub struct Written {
    _dir: tempfile::TempDir,
    /// `--settings <FILE>`, then whatever [`Written::with`] added.
    pub line: Vec<OsString>,
}

impl Written {
    /// This with `extra` after its line.
    pub fn with<S: Into<OsString>>(mut self, extra: impl IntoIterator<Item = S>) -> Written {
        self.line.extend(extra.into_iter().map(Into::into));
        self
    }
}

/// `text` written to a file in a directory of its own. Panics where the
/// directory or the file cannot be made.
pub fn written(text: &str) -> Written {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().join("settings.toml");
    std::fs::write(&path, text).expect("the statement written");
    Written {
        _dir: dir,
        line: vec!["--settings".into(), path.into()],
    }
}

/// Where the line after `header` starts, and where its section ends.
fn section(text: &str, header: &str) -> (usize, usize) {
    let own = format!("{header}\n");
    let start = if text.starts_with(&own) {
        own.len()
    } else {
        text.find(&format!("\n{own}"))
            .unwrap_or_else(|| panic!("{header} in the statement"))
            + 1
            + own.len()
    };
    let end = text[start..]
        .match_indices('\n')
        .map(|(at, _)| start + at + 1)
        .find(|&at| text[at..].starts_with('['))
        .unwrap_or(text.len());
    (start, end)
}

/// Where the line of `key` under `header` starts, and where the next begins.
fn line(text: &str, header: &str, key: &str) -> (usize, usize) {
    let (start, end) = section(text, header);
    let own = format!("{key} = ");
    let at = std::iter::once(start)
        .chain(
            text[start..end]
                .match_indices('\n')
                .map(|(at, _)| start + at + 1),
        )
        .find(|&at| text[at..end].starts_with(&own))
        .unwrap_or_else(|| panic!("{key} under {header} in the statement"));
    let next = text[at..].find('\n').map_or(text.len(), |n| at + n + 1);
    (at, next)
}

/// `text` with the line of `key` under `header` stating `value`, as TOML
/// writes it, instead.
pub fn restated(text: &str, header: &str, key: &str, value: &str) -> String {
    let (start, next) = line(text, header, key);
    format!("{}{key} = {value}\n{}", &text[..start], &text[next..])
}

/// `text` with the line of `key` under `header` left out.
pub fn without(text: &str, header: &str, key: &str) -> String {
    let (start, next) = line(text, header, key);
    format!("{}{}", &text[..start], &text[next..])
}

/// `text` with `line` added as the first line under `header`.
pub fn added(text: &str, header: &str, line: &str) -> String {
    let (start, _) = section(text, header);
    format!("{}{line}\n{}", &text[..start], &text[start..])
}

/// `text` with `header` and its section left out.
pub fn cut(text: &str, header: &str) -> String {
    let (start, end) = section(text, header);
    format!("{}{}", &text[..start - header.len() - 1], &text[end..])
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "[a]\nk = 1\nkk = 2\n\n[[b]]\nk = 3\n[c]\nk = 4";

    #[test]
    fn a_key_is_restated_in_its_own_section_only() {
        assert_eq!(
            restated(TEXT, "[a]", "k", "9"),
            "[a]\nk = 9\nkk = 2\n\n[[b]]\nk = 3\n[c]\nk = 4"
        );
        assert_eq!(
            restated(TEXT, "[[b]]", "k", "\"x\""),
            "[a]\nk = 1\nkk = 2\n\n[[b]]\nk = \"x\"\n[c]\nk = 4"
        );
        assert_eq!(
            restated(TEXT, "[c]", "k", "5"),
            "[a]\nk = 1\nkk = 2\n\n[[b]]\nk = 3\n[c]\nk = 5\n"
        );
    }

    #[test]
    fn a_key_is_left_out_of_its_own_section_only() {
        assert_eq!(
            without(TEXT, "[a]", "kk"),
            "[a]\nk = 1\n\n[[b]]\nk = 3\n[c]\nk = 4"
        );
        assert_eq!(
            without(TEXT, "[[b]]", "k"),
            "[a]\nk = 1\nkk = 2\n\n[[b]]\n[c]\nk = 4"
        );
    }

    #[test]
    fn a_line_is_added_under_its_header() {
        assert_eq!(
            added(TEXT, "[c]", "j = 0"),
            "[a]\nk = 1\nkk = 2\n\n[[b]]\nk = 3\n[c]\nj = 0\nk = 4"
        );
        assert_eq!(
            added(TEXT, "[a]", "j = 0"),
            "[a]\nj = 0\nk = 1\nkk = 2\n\n[[b]]\nk = 3\n[c]\nk = 4"
        );
    }

    #[test]
    fn a_section_is_cut_to_the_next_header() {
        assert_eq!(cut(TEXT, "[a]"), "[[b]]\nk = 3\n[c]\nk = 4");
        assert_eq!(cut(TEXT, "[[b]]"), "[a]\nk = 1\nkk = 2\n\n[c]\nk = 4");
        assert_eq!(cut(TEXT, "[c]"), "[a]\nk = 1\nkk = 2\n\n[[b]]\nk = 3\n");
    }

    #[test]
    #[should_panic(expected = "k under [d] in the statement")]
    fn a_key_absent_from_its_section_panics() {
        restated("[d]\nj = 1\n[e]\nk = 2\n", "[d]", "k", "3");
    }

    #[test]
    #[should_panic(expected = "[d] in the statement")]
    fn an_absent_header_panics() {
        cut(TEXT, "[d]");
    }

    #[test]
    fn a_statement_is_written_to_the_file_its_line_names_until_dropped() {
        let written = written(TEXT).with(["--run", "2"]);
        assert_eq!(written.line.len(), 4);
        assert_eq!(written.line[0], "--settings");
        assert_eq!(written.line[2..], ["--run", "2"]);
        let path = std::path::PathBuf::from(&written.line[1]);
        assert_eq!(path.file_name().unwrap(), "settings.toml");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), TEXT);
        drop(written);
        assert!(!path.exists());
    }
}
