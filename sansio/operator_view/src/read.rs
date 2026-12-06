//! Reading an event line's envelope and its named fields.

use serde_json::{Map, Value};

/// One event line: its stamp, its name and every field, the envelope's
/// included.
pub(crate) struct Ev {
    pub(crate) ts_ms: u64,
    pub(crate) name: String,
    pub(crate) fields: Map<String, Value>,
}

/// A field a rule reads that is absent or of another type, by its path.
#[derive(Debug)]
pub(crate) struct Miss(pub(crate) String);

impl Ev {
    /// The line read as an event line: a JSON object with a `ts_ms` that is
    /// a whole number of milliseconds and an `event` that is a string.
    pub(crate) fn parse(text: &str) -> Option<Ev> {
        let Ok(Value::Object(fields)) = serde_json::from_str::<Value>(text) else {
            return None;
        };
        let ts_ms = fields.get("ts_ms")?.as_u64()?;
        let name = fields.get("event")?.as_str()?.to_owned();
        Some(Ev {
            ts_ms,
            name,
            fields,
        })
    }

    /// The value at a dotted path, `granted.rate_hz` for one; `None` where a
    /// step is absent or not an object.
    pub(crate) fn get(&self, path: &str) -> Option<&Value> {
        let mut steps = path.split('.');
        let mut at = self.fields.get(steps.next()?)?;
        for step in steps {
            at = at.as_object()?.get(step)?;
        }
        Some(at)
    }

    fn want<'a, T>(&'a self, path: &str, f: impl Fn(&'a Value) -> Option<T>) -> Result<T, Miss> {
        self.get(path)
            .and_then(f)
            .ok_or_else(|| Miss(path.to_owned()))
    }

    fn maybe<'a, T>(
        &'a self,
        path: &str,
        f: impl Fn(&'a Value) -> Option<T>,
    ) -> Result<Option<T>, Miss> {
        match self.get(path) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => f(v).map(Some).ok_or_else(|| Miss(path.to_owned())),
        }
    }

    pub(crate) fn str(&self, path: &str) -> Result<&str, Miss> {
        self.want(path, Value::as_str)
    }

    pub(crate) fn u64(&self, path: &str) -> Result<u64, Miss> {
        self.want(path, Value::as_u64)
    }

    pub(crate) fn bool(&self, path: &str) -> Result<bool, Miss> {
        self.want(path, Value::as_bool)
    }

    pub(crate) fn f64(&self, path: &str) -> Result<f64, Miss> {
        self.want(path, Value::as_f64)
    }

    pub(crate) fn array(&self, path: &str) -> Result<&Vec<Value>, Miss> {
        self.want(path, Value::as_array)
    }

    pub(crate) fn object(&self, path: &str) -> Result<&Map<String, Value>, Miss> {
        self.want(path, Value::as_object)
    }

    /// A string that may be absent or null.
    pub(crate) fn opt_str(&self, path: &str) -> Result<Option<&str>, Miss> {
        self.maybe(path, Value::as_str)
    }

    /// A whole number that may be absent or null.
    pub(crate) fn opt_u64(&self, path: &str) -> Result<Option<u64>, Miss> {
        self.maybe(path, Value::as_u64)
    }

    /// A number that may be absent or null.
    pub(crate) fn opt_f64(&self, path: &str) -> Result<Option<f64>, Miss> {
        self.maybe(path, Value::as_f64)
    }

    /// A boolean that may be absent or null.
    pub(crate) fn opt_bool(&self, path: &str) -> Result<Option<bool>, Miss> {
        self.maybe(path, Value::as_bool)
    }

    /// An object that may be absent or null.
    pub(crate) fn opt_object(&self, path: &str) -> Result<Option<&Map<String, Value>>, Miss> {
        self.maybe(path, Value::as_object)
    }
}

/// A field of an element of an array a rule reads, `channels.role` for one,
/// read by `f`; `path` names it in a [`Miss`].
pub(crate) fn elem<'a, T>(
    v: &'a Value,
    key: &str,
    path: &str,
    f: impl Fn(&'a Value) -> Option<T>,
) -> Result<T, Miss> {
    v.get(key).and_then(f).ok_or_else(|| Miss(path.to_owned()))
}

/// [`elem`] for a field that may be absent or null.
pub(crate) fn opt_elem<'a, T>(
    v: &'a Value,
    key: &str,
    path: &str,
    f: impl Fn(&'a Value) -> Option<T>,
) -> Result<Option<T>, Miss> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => f(v).map(Some).ok_or_else(|| Miss(path.to_owned())),
    }
}
