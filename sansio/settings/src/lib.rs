//! A statement of a run's settings: a TOML document whose top-level tables are
//! sections, each handed once to the reader that understands it.
//!
//! A reader takes each key it understands by name from a [`Section`], reading
//! it as one kind of value; a key that is absent, or of another kind, is
//! refused naming its path (`front_end.retain_frames`, `word[0].threshold`).
//! When the reader returns, the first key it did not take is refused. When a
//! process has read every section it runs, [`Statement::finish`] refuses the
//! first section nobody took. A section is passed over only where the process
//! names it to [`Statement::set_aside`]; no key of a section that is read is
//! passed over, and nothing has a default.
//!
//! Before any section is taken, [`Statement::set`] gives one key a value, as
//! a command line overrides a key of the file; what the key means is judged
//! by its section's reader as a key of the file is.
//!
//! Every refusal is one line of text, in the same words for every reader:
//! `{path} is required`, `{path} {value} is not {what}` with the value as TOML
//! writes it, `{path} is not a key this understands`. A section of the wrong
//! shape is refused by what it is (`[name] is an array of tables, not a
//! table`), and a document that is not TOML by the parser's message and where
//! it points; neither repeats what the document holds there. A reader that
//! words its own refusal of a string writes the string with [`quoted`].
//!
//! **Clocks.** None: a statement is text read once, and nothing here holds a
//! frame, an index or a reading.

use toml::{Table, Value};

#[cfg(test)]
mod tests;

/// A parsed statement whose sections have not all been taken yet.
#[derive(Debug)]
pub struct Statement {
    table: Table,
    taken: Vec<String>,
}

impl Statement {
    /// The document parsed. `Err` is the parser's own message behind the line
    /// and column it points at, `line 3, column 1: duplicate key`: not TOML,
    /// or a key or table given twice. The document's text is not repeated in
    /// it.
    pub fn parse(text: &str) -> Result<Statement, String> {
        let table = text.parse::<Table>().map_err(|refusal| {
            let message = refusal.message().trim_end();
            match refusal.span() {
                Some(span) => {
                    let (line, column) = position(text, span.start);
                    format!("line {line}, column {column}: {message}")
                }
                None => message.to_string(),
            }
        })?;
        Ok(Statement {
            table,
            taken: Vec::new(),
        })
    }

    /// Whether a top-level key `name` is still there to be taken.
    pub fn holds(&self, name: &str) -> bool {
        self.table.contains_key(name)
    }

    /// `[name]`, taken and handed to `read`; then the first key of it that
    /// `read` did not take is refused. `Err`: "[name] is required", not a
    /// table, `read`'s refusal, or the key nobody took, in that order.
    ///
    /// # Panics
    ///
    /// If `name` was taken before: a process reads each section once.
    pub fn section<T>(
        &mut self,
        name: &str,
        read: impl FnOnce(&mut Section) -> Result<T, String>,
    ) -> Result<T, String> {
        self.optional_section(name, read)?
            .ok_or_else(|| format!("[{name}] is required"))
    }

    /// `[name]` as [`Statement::section`] reads it if stated, `None` if not.
    ///
    /// # Panics
    ///
    /// If `name` was taken before.
    pub fn optional_section<T>(
        &mut self,
        name: &str,
        read: impl FnOnce(&mut Section) -> Result<T, String>,
    ) -> Result<Option<T>, String> {
        let Some(value) = self.take(name) else {
            return Ok(None);
        };
        let Value::Table(table) = value else {
            return Err(format!("[{name}] is {}, not a table", kind(&value)));
        };
        Section::new(name.to_string(), table).read(read).map(Some)
    }

    /// Every `[[name]]`, each read as [`Statement::section`] reads one, in the
    /// document's order; empty if absent. Each table is read and its keys
    /// checked before the next, so a refusal inside a table comes before
    /// anything the caller makes of how many there are.
    ///
    /// # Panics
    ///
    /// If `name` was taken before.
    pub fn sections<T>(
        &mut self,
        name: &str,
        mut read: impl FnMut(&mut Section) -> Result<T, String>,
    ) -> Result<Vec<T>, String> {
        let Some(value) = self.take(name) else {
            return Ok(Vec::new());
        };
        let Value::Array(items) = value else {
            return Err(format!(
                "[[{name}]] is {}, not an array of tables",
                kind(&value)
            ));
        };
        if !items.iter().all(Value::is_table) {
            return Err(format!("[[{name}]] is an array, not an array of tables"));
        }
        items
            .into_iter()
            .enumerate()
            .map(|(index, item)| {
                let Value::Table(table) = item else {
                    unreachable!("every item was found a table above");
                };
                Section::new(format!("{name}[{index}]"), table).read(&mut read)
            })
            .collect()
    }

    /// The top-level key `name` taken and read by nobody, whatever it holds;
    /// nothing where the statement does not state it. [`Statement::finish`]
    /// does not refuse it.
    ///
    /// # Panics
    ///
    /// If `name` was taken before, and on any later taking of it.
    pub fn set_aside(&mut self, name: &str) {
        self.take(name);
    }

    /// The key `path` given `value`, replacing or adding it, before any
    /// section is taken.
    ///
    /// `path` is `section.key` or `section[index].key`; `section` and `key`
    /// are each ASCII letters, digits, `_` and `-`, and `index` is decimal
    /// digits. `value` is one TOML value as a statement writes it (`0.6`,
    /// `"mute"`, `[0, 45]`); a bare word is not made a string. Where
    /// `section` is not stated, a table holding the one key is added. `Err`:
    /// a path that is not one of the two forms, a value that is not exactly
    /// one TOML value (the parser's message behind the path), a `section`
    /// that is not a table, or a `section[index]` that is not stated.
    ///
    /// # Panics
    ///
    /// If any section was taken: a key is set in a statement nobody has
    /// started to read.
    pub fn set(&mut self, path: &str, value: &str) -> Result<(), String> {
        assert!(
            self.taken.is_empty(),
            "{path} is set after [{}] was read",
            self.taken[0]
        );
        let (section, index, key) = key_path(path).ok_or_else(|| not_a_key_path(path))?;
        let value = value
            .parse::<Value>()
            .map_err(|refusal| format!("{path}: {}", refusal.message().trim_end()))?;
        let table = match index {
            None => {
                let entry = self
                    .table
                    .entry(section)
                    .or_insert_with(|| Value::Table(Table::new()));
                match entry {
                    Value::Table(table) => table,
                    other => return Err(format!("[{section}] is {}, not a table", kind(other))),
                }
            }
            Some(index) => {
                let Some(entry) = self.table.get_mut(section) else {
                    return Err(format!("[[{section}]] is not stated"));
                };
                let Value::Array(items) = entry else {
                    return Err(format!(
                        "[[{section}]] is {}, not an array of tables",
                        kind(entry)
                    ));
                };
                if !items.iter().all(Value::is_table) {
                    return Err(format!("[[{section}]] is an array, not an array of tables"));
                }
                let held = items.len();
                match items.get_mut(index) {
                    Some(Value::Table(table)) => table,
                    Some(_) => unreachable!("every item was found a table above"),
                    None => {
                        return Err(format!(
                            "{section}[{index}] is not stated: [[{section}]] holds {held}"
                        ));
                    }
                }
            }
        };
        table.insert(key.to_string(), value);
        Ok(())
    }

    /// `Err` names the first top-level key nobody took:
    /// "[name] is not a section this process reads".
    pub fn finish(self) -> Result<(), String> {
        match self.table.into_iter().next() {
            None => Ok(()),
            Some((name, Value::Table(_))) => {
                Err(format!("[{name}] is not a section this process reads"))
            }
            Some((name, Value::Array(items))) if items.iter().all(Value::is_table) => {
                Err(format!("[[{name}]] is not a section this process reads"))
            }
            Some((name, _)) => Err(format!("{name} is not a section this process reads")),
        }
    }

    fn take(&mut self, name: &str) -> Option<Value> {
        assert!(
            !self.taken.iter().any(|taken| taken == name),
            "[{name}] is read twice"
        );
        self.taken.push(name.to_string());
        self.table.remove(name)
    }
}

/// One table of a statement, alive only inside the reader it is handed to:
/// it has no public constructor, and the refusal of a key its reader did not
/// take is made by the [`Statement`] method that handed it over.
#[derive(Debug)]
pub struct Section {
    path: String,
    table: Table,
}

impl Section {
    fn new(path: String, table: Table) -> Section {
        Section { path, table }
    }

    fn read<T>(
        mut self,
        read: impl FnOnce(&mut Section) -> Result<T, String>,
    ) -> Result<T, String> {
        let value = read(&mut self)?;
        match self.table.keys().next() {
            None => Ok(value),
            Some(key) => Err(format!("{} is not a key this understands", self.name(key))),
        }
    }

    /// The key's path, for a refusal its reader words itself:
    /// `front_end.retain_frames`, `word[0].threshold`.
    pub fn name(&self, key: &str) -> String {
        format!("{}.{key}", self.path)
    }

    // TODO(quality-choice-and-non-empty-text-readers-hand-rolled-per-key):
    // there is no reader of a choice among words or of a string that must not
    // be empty; the sections' readers word those refusals themselves, as
    // `{path} {quoted} is not a or b` and `{path} is empty`.

    /// A TOML string.
    pub fn text(&mut self, key: &str) -> Result<String, String> {
        let value = self.required(key)?;
        self.as_text(key, value)
    }

    /// A TOML string, or `None` when the key is absent.
    pub fn optional_text(&mut self, key: &str) -> Result<Option<String>, String> {
        self.table
            .remove(key)
            .map(|value| self.as_text(key, value))
            .transpose()
    }

    /// An array of TOML strings.
    pub fn texts(&mut self, key: &str) -> Result<Vec<String>, String> {
        let items = self.array(key, "an array of strings")?;
        items
            .into_iter()
            .enumerate()
            .map(|(index, item)| match item {
                Value::String(text) => Ok(text),
                other => Err(refusal(&self.item(key, index), &other, "a string")),
            })
            .collect()
    }

    /// A TOML integer, not negative, that fits `T` (u32, u64, usize).
    pub fn count<T: TryFrom<i64>>(&mut self, key: &str) -> Result<T, String> {
        let value = self.required(key)?;
        whole(&self.name(key), &value)
    }

    /// A TOML integer as [`Section::count`] reads it into a `u64`, refused
    /// where it is zero.
    pub fn count_above_zero(&mut self, key: &str) -> Result<u64, String> {
        match self.count(key)? {
            0 => Err(format!("{} 0 is not above zero", self.name(key))),
            n => Ok(n),
        }
    }

    /// An array of TOML integers, each fitting `T` (u8, i64).
    pub fn integers<T: TryFrom<i64>>(&mut self, key: &str) -> Result<Vec<T>, String> {
        let items = self.array(key, "an array of whole numbers")?;
        items
            .iter()
            .enumerate()
            .map(|(index, item)| whole(&self.item(key, index), item))
            .collect()
    }

    /// An array of TOML integers as [`Section::integers`] reads it, or `None`
    /// when the key is absent.
    pub fn optional_integers<T: TryFrom<i64>>(
        &mut self,
        key: &str,
    ) -> Result<Option<Vec<T>>, String> {
        if self.table.contains_key(key) {
            self.integers(key).map(Some)
        } else {
            Ok(None)
        }
    }

    /// A TOML integer or float, finite as `T` (f32, f64).
    pub fn finite<T: Figure>(&mut self, key: &str) -> Result<T, String> {
        let value = self.required(key)?;
        figure(&self.name(key), &value)
    }

    /// An array of TOML integers or floats, each finite.
    pub fn finites(&mut self, key: &str) -> Result<Vec<f64>, String> {
        let items = self.array(key, "an array of finite numbers")?;
        items
            .iter()
            .enumerate()
            .map(|(index, item)| figure(&self.item(key, index), item))
            .collect()
    }

    /// The string "none", as `None`, or a number finite as `T`.
    pub fn finite_or_none<T: Figure>(&mut self, key: &str) -> Result<Option<T>, String> {
        let value = self.required(key)?;
        if matches!(&value, Value::String(text) if text == "none") {
            return Ok(None);
        }
        figure(&self.name(key), &value)
            .map(Some)
            .map_err(|_| refusal(&self.name(key), &value, "\"none\" or a finite number"))
    }

    /// A TOML boolean.
    pub fn flag(&mut self, key: &str) -> Result<bool, String> {
        match self.required(key)? {
            Value::Boolean(flag) => Ok(flag),
            other => Err(refusal(&self.name(key), &other, "true or false")),
        }
    }

    fn required(&mut self, key: &str) -> Result<Value, String> {
        self.table
            .remove(key)
            .ok_or_else(|| format!("{} is required", self.name(key)))
    }

    fn as_text(&self, key: &str, value: Value) -> Result<String, String> {
        match value {
            Value::String(text) => Ok(text),
            other => Err(refusal(&self.name(key), &other, "a string")),
        }
    }

    fn array(&mut self, key: &str, what: &str) -> Result<Vec<Value>, String> {
        match self.required(key)? {
            Value::Array(items) => Ok(items),
            other => Err(refusal(&self.name(key), &other, what)),
        }
    }

    fn item(&self, key: &str, index: usize) -> String {
        format!("{}[{index}]", self.name(key))
    }
}

/// A decimal figure a statement's number is read into: `f32` or `f64`.
pub trait Figure: Sized + sealed::Sealed {
    /// The number as this type, or `None` where it is not finite as this type.
    fn finite(number: f64) -> Option<Self>;
}

impl Figure for f64 {
    fn finite(number: f64) -> Option<f64> {
        number.is_finite().then_some(number)
    }
}

impl Figure for f32 {
    fn finite(number: f64) -> Option<f32> {
        let narrowed = number as f32;
        narrowed.is_finite().then_some(narrowed)
    }
}

mod sealed {
    pub trait Sealed {}
    impl Sealed for f32 {}
    impl Sealed for f64 {}
}

fn whole<T: TryFrom<i64>>(path: &str, value: &Value) -> Result<T, String> {
    let Value::Integer(number) = value else {
        return Err(refusal(path, value, "a whole number"));
    };
    T::try_from(*number).map_err(|_| {
        let fits = format!("a whole number that fits {}", std::any::type_name::<T>());
        refusal(path, value, &fits)
    })
}

fn figure<T: Figure>(path: &str, value: &Value) -> Result<T, String> {
    match value {
        Value::Integer(number) => T::finite(*number as f64),
        Value::Float(number) => T::finite(*number),
        _ => None,
    }
    .ok_or_else(|| refusal(path, value, "a finite number"))
}

/// The section of the key `path`, as [`Statement::set`] reads `path`: the
/// `section` of `section.key` or `section[index].key`. `Err` is `set`'s
/// refusal of a path of neither form.
pub fn section_of(path: &str) -> Result<&str, String> {
    key_path(path)
        .map(|(section, _, _)| section)
        .ok_or_else(|| not_a_key_path(path))
}

fn not_a_key_path(path: &str) -> String {
    format!("{path} is not section.key or section[index].key")
}

/// `section.key` or `section[index].key` split into its parts, `None` where
/// `path` is neither.
fn key_path(path: &str) -> Option<(&str, Option<usize>, &str)> {
    let (head, key) = path.split_once('.')?;
    let (section, index) = match head.split_once('[') {
        None => (head, None),
        Some((section, rest)) => {
            let digits = rest.strip_suffix(']')?;
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            (section, Some(digits.parse().ok()?))
        }
    };
    (bare_name(section) && bare_name(key)).then_some((section, index, key))
}

fn bare_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// What a value is, without what it holds: a section of the wrong shape is
/// refused by its kind, so nothing written inside it is repeated.
fn kind(value: &Value) -> &'static str {
    match value {
        Value::String(_) => "a string",
        Value::Integer(_) => "a whole number",
        Value::Float(_) => "a decimal number",
        Value::Boolean(_) => "true or false",
        Value::Datetime(_) => "a date and time",
        Value::Array(items) if !items.is_empty() && items.iter().all(Value::is_table) => {
            "an array of tables"
        }
        Value::Array(_) => "an array",
        Value::Table(_) => "a table",
    }
}

/// The line and column, each from 1, of the byte `at` of `text`; the column
/// counts characters.
fn position(text: &str, at: usize) -> (usize, usize) {
    let before = &text.as_bytes()[..at.min(text.len())];
    let line_start = before
        .iter()
        .rposition(|&byte| byte == b'\n')
        .map_or(0, |newline| newline + 1);
    let line = before[..line_start]
        .iter()
        .filter(|&&byte| byte == b'\n')
        .count();
    let column = String::from_utf8_lossy(&before[line_start..])
        .chars()
        .count();
    (line + 1, column + 1)
}

fn refusal(path: &str, value: &Value, what: &str) -> String {
    format!("{path} {} is not {what}", written(value))
}

/// A value as TOML writes it: strings quoted and escaped, floats with a point
/// or an exponent, `nan` and `inf` by name, arrays and inline tables in full.
fn written(value: &Value) -> String {
    match value {
        Value::String(text) => quoted(text),
        Value::Integer(number) => number.to_string(),
        Value::Float(number) if number.is_nan() => "nan".to_string(),
        Value::Float(number) if number.is_infinite() => if number.is_sign_negative() {
            "-inf"
        } else {
            "inf"
        }
        .to_string(),
        Value::Float(number) => format!("{number:?}"),
        Value::Boolean(flag) => flag.to_string(),
        Value::Datetime(datetime) => datetime.to_string(),
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(written).collect();
            format!("[{}]", items.join(", "))
        }
        Value::Table(table) => {
            if table.is_empty() {
                return "{}".to_string();
            }
            let pairs: Vec<String> = table
                .iter()
                .map(|(key, value)| format!("{} = {}", written_key(key), written(value)))
                .collect();
            format!("{{ {} }}", pairs.join(", "))
        }
    }
}

fn written_key(key: &str) -> String {
    if bare_name(key) {
        key.to_string()
    } else {
        quoted(key)
    }
}

/// A string as a refusal writes it: a TOML basic string on one line, quoted
/// and escaped. For a reader that words its own refusal of a string value.
pub fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
