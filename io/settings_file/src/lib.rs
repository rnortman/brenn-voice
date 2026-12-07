//! A settings statement read from a file: the file read whole, as UTF-8, and
//! parsed into a [`Statement`].
//!
//! **Clocks.** None: the file is read once, and nothing here holds a frame,
//! an index or a reading.

use std::path::Path;

use settings::Statement;

#[cfg(test)]
mod tests;

/// The statement in the file at `path`, used as given: a relative path is
/// relative to the process's working directory. `Err` names the path, with
/// the operating system's refusal, "is not UTF-8", or the parser's message
/// behind the line and column it points at.
pub fn load(path: &Path) -> Result<Statement, String> {
    load_with_text(path).map(|(statement, _)| statement)
}

/// The statement in the file at `path`, as [`load`] reads it, and the text it
/// was parsed from: the file's bytes, from the one read. `Err` as [`load`]'s.
pub fn load_with_text(path: &Path) -> Result<(Statement, String), String> {
    let shown = path.display();
    let bytes = std::fs::read(path).map_err(|refusal| format!("{shown}: {refusal}"))?;
    let text = String::from_utf8(bytes).map_err(|_| format!("{shown} is not UTF-8"))?;
    let statement = Statement::parse(&text).map_err(|refusal| format!("{shown}: {refusal}"))?;
    Ok((statement, text))
}
