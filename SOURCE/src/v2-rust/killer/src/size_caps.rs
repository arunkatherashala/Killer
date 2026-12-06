//! Result-size checks for builtins whose output can be far larger than their arguments: a separator joined
//! between many items, a long replacement text, splitting a string into characters or lines, overlapping
//! chunks, text encodings, byte concatenation.
//!
//! Each one checks BEFORE (or, for lists, while) it builds the result, against the fixed limits that the
//! operators already use (strings: [`crate::vm::MAX_STRING_BYTES`], 256 MB; lists: [`MAX_LIST_LEN`], the
//! `range` limit; byte buffers: [`MAX_BYTES_LEN`], the `bytes_new` limit) and against an active `eval` memory
//! cap ([`crate::memcap`]). Without the pre-check the builtin would build the whole result first, and the
//! evaluation's periodic cap check (every 256 instructions) could only notice afterwards, or never when the
//! builtin is the last thing the evaluation does.

use crate::error::VmError;
use crate::value::DisplayLen;
use crate::value::Value;
use crate::vm::{check_string_size, MAX_STRING_BYTES};

/// Most elements a builtin builds into one list from a string or a count (same as `range`).
pub const MAX_LIST_LEN: usize = crate::builtin::MAX_RANGE_LEN;
/// Largest byte buffer a builtin builds (same as `bytes_new`).
pub const MAX_BYTES_LEN: usize = 1 << 30;

/// How many list elements are added between two checks of the memory cap.
const CHECK_EVERY: usize = 4096;

#[cold]
fn list_too_large(what: &str) -> VmError {
    VmError::runtime_error(format!(
        "{}: the result list is too large (limit {} elements)",
        what, MAX_LIST_LEN
    ))
}

#[cold]
fn string_too_large(what: &str) -> VmError {
    if what.is_empty() {
        return VmError::runtime_error("the result string is too large (limit 256 MB)".to_string());
    }
    VmError::runtime_error(format!("{}: the result string is too large (limit 256 MB)", what))
}

/// The message of a runtime error without the "Runtime error:" prefix (for builtins that report text errors).
pub fn message(e: VmError) -> String {
    match e {
        VmError::RuntimeError { message, .. } => message,
        other => other.to_string(),
    }
}

/// A string of `bytes` bytes may be built by `what` (fixed limit and memory cap); the error names the builtin.
pub fn check_string(what: &str, bytes: usize) -> Result<(), VmError> {
    if bytes > MAX_STRING_BYTES {
        return Err(string_too_large(what));
    }
    check_string_size(bytes)
}

/// A byte buffer of `bytes` bytes may be built by `what`.
pub fn check_bytes(what: &str, bytes: usize) -> Result<(), VmError> {
    if bytes > MAX_BYTES_LEN {
        return Err(VmError::runtime_error(format!(
            "{}: the result is too large (limit 1 GB)",
            what
        )));
    }
    crate::memcap::reserve(bytes)
}

/// Collect `items` into a list, failing as soon as it would exceed [`MAX_LIST_LEN`] elements or the memory cap
/// (the cap is asked before every growth of the list buffer and checked every few thousand elements for the
/// memory the elements themselves use, so the overshoot is small).
pub fn collect_list<I: Iterator<Item = Value>>(what: &str, items: I) -> Result<Vec<Value>, VmError> {
    let mut out: Vec<Value> = Vec::new();
    for v in items {
        if out.len() == out.capacity() {
            if out.len() >= MAX_LIST_LEN {
                return Err(list_too_large(what));
            }
            let grow = out.capacity().saturating_mul(2).clamp(16, MAX_LIST_LEN);
            crate::memcap::reserve(grow.saturating_mul(std::mem::size_of::<Value>()))?;
            out.reserve_exact(grow - out.len());
        } else if out.len().is_multiple_of(CHECK_EVERY) {
            crate::memcap::check()?;
        }
        out.push(v);
    }
    if out.len() > MAX_LIST_LEN {
        return Err(list_too_large(what));
    }
    Ok(out)
}

/// Most bytes one list built by joining lists may hold: its element slots plus the text of the strings and byte
/// buffers it copies (each copy of a string element is a new string). 320 MB is about 7 million elements of 48
/// bytes: joining lists of millions of numbers works, while a loop that doubles a list stops at 2^22 elements
/// (192 MB) in a fraction of a second instead of building gigabytes first.
pub const MAX_JOINED_LIST_BYTES: usize = 320 << 20;

/// Estimated bytes of a list holding copies of `parts`: one slot per element plus the copied string/byte text.
/// Stops counting once the estimate passes `limit` (the answer is then only known to be above it).
fn joined_list_bytes(parts: &[&[Value]], limit: usize) -> usize {
    let slots: usize = parts.iter().map(|p| p.len()).fold(0usize, |a, n| a.saturating_add(n));
    let mut bytes = slots.saturating_mul(std::mem::size_of::<Value>());
    for p in parts {
        for v in p.iter() {
            if bytes > limit {
                return bytes;
            }
            match v {
                Value::Str(s) => bytes = bytes.saturating_add(s.len()),
                Value::Bytes(b) => bytes = bytes.saturating_add(b.len()),
                _ => {}
            }
        }
    }
    bytes
}

/// The elements of `a` followed by those of `b` (`concat`, `a.concat(b)`, `a + b`), after checking the size of
/// the result against [`MAX_JOINED_LIST_BYTES`] and the eval memory cap BEFORE copying anything: doubling a list
/// in a loop then stops in a fraction of a second instead of first building gigabytes.
pub fn concat_lists(
    what: &str,
    a: &crate::value::SharedArray,
    b: &crate::value::SharedArray,
) -> Result<Vec<Value>, VmError> {
    let (l, r) = (a.borrow(), b.borrow());
    concat_slices(what, &l, &r)
}

/// [`concat_lists`] for borrowed elements.
pub fn concat_slices(what: &str, l: &[Value], r: &[Value]) -> Result<Vec<Value>, VmError> {
    let bytes = joined_list_bytes(&[l, r], MAX_JOINED_LIST_BYTES);
    if bytes > MAX_JOINED_LIST_BYTES {
        let prefix = if what.is_empty() {
            String::new()
        } else {
            format!("{}: ", what)
        };
        return Err(VmError::runtime_error(format!(
            "{}the result list is too large ({} elements; limit {} MB)",
            prefix,
            l.len().saturating_add(r.len()),
            MAX_JOINED_LIST_BYTES >> 20
        )));
    }
    crate::memcap::reserve(bytes)?;
    let mut out = Vec::with_capacity(l.len() + r.len());
    out.extend_from_slice(l);
    out.extend_from_slice(r);
    Ok(out)
}

/// The list of the characters of `s` (`split(s, "")`, `list(s)`); a too-long string is refused before any work.
pub fn chars_list(what: &str, s: &str) -> Result<Vec<Value>, VmError> {
    if s.len() > MAX_LIST_LEN && s.chars().count() > MAX_LIST_LEN {
        return Err(list_too_large(what));
    }
    collect_list(what, s.chars().map(|c| Value::Str(c.into())))
}

/// `collect_list` for strings (`split`, `splitlines`, ...): each piece becomes a string value.
pub fn collect_strings<'a, I: Iterator<Item = &'a str>>(what: &str, pieces: I) -> Result<Vec<Value>, VmError> {
    collect_list(what, pieces.map(|p| Value::Str(p.to_string().into())))
}

/// `s` with every `old` replaced by `new`, after checking the size of the result.
pub fn replace(what: &str, s: &str, old: &str, new: &str) -> Result<String, VmError> {
    if new.len() > old.len() {
        // an empty pattern matches before every character and at the end
        let hits = if old.is_empty() {
            s.chars().count() + 1
        } else {
            s.matches(old).count()
        };
        let total = s.len().saturating_add(hits.saturating_mul(new.len() - old.len()));
        check_string(what, total)?;
    }
    Ok(s.replace(old, new))
}

/// The printed form of every item joined with `sep` (`join`, and the line `println` writes), after checking the
/// size of the result: a lower bound of the whole text is measured first without formatting anything (see
/// [`DisplayLen`]: a list shared by many items is measured once), then the items are written straight into the
/// result, which stops at the string limit even where the bound was low.
pub fn join(what: &str, items: &[Value], sep: &str) -> Result<String, VmError> {
    let mut len = DisplayLen::new(MAX_STRING_BYTES);
    for (i, v) in items.iter().enumerate() {
        if i > 0 {
            len.add_bytes(sep.len());
        }
        match v {
            Value::Str(s) => len.add_bytes(s.len()),
            other => {
                len.add_value(other);
            }
        }
        if len.total() > MAX_STRING_BYTES {
            return Err(string_too_large(what));
        }
    }
    check_string(what, len.total())?;
    let mut out = Capped::new(what, String::with_capacity(len.total()), MAX_STRING_BYTES);
    for (i, v) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(sep)?;
        }
        out.push_value(v)?;
    }
    Ok(out.out)
}

/// The printed form of `v` (`str()`, `to_string`, concatenation, `format`), refused with a "too large" error,
/// before it is built, when it would pass the string limit or the memory cap of an active `eval`.
#[inline]
pub fn display(what: &str, v: &Value) -> Result<String, VmError> {
    match v {
        Value::Str(s) => {
            crate::memcap::reserve(s.len())?;
            Ok(s.clone().into_string())
        }
        Value::Number(_) | Value::Integer(_) | Value::Bool(_) | Value::Null => Ok(v.to_string()),
        _ => display_slow(what, v),
    }
}

fn display_slow(what: &str, v: &Value) -> Result<String, VmError> {
    let bound = check_display(what, v)?;
    let mut out = Capped::new(what, String::with_capacity(bound), MAX_STRING_BYTES);
    out.push_value(v)?;
    Ok(out.out)
}

/// For text that is written out piece by piece instead of being built (`println(value)`): the error `display`
/// would give, without building anything. Returns the lower bound of the length.
pub fn check_display(what: &str, v: &Value) -> Result<usize, VmError> {
    let bound = DisplayLen::new(MAX_STRING_BYTES).add_value(v);
    if bound > MAX_STRING_BYTES {
        return Err(string_too_large(what));
    }
    crate::memcap::reserve(bound)?;
    Ok(bound)
}

/// A string written through `std::fmt` that refuses to grow past `limit` bytes and asks the memory cap before
/// every growth of its buffer, so a `Display` that would produce more text stops at the limit.
struct Capped<'w> {
    what: &'w str,
    out: String,
    limit: usize,
    err: Option<VmError>,
}

impl<'w> Capped<'w> {
    fn new(what: &'w str, out: String, limit: usize) -> Self {
        Capped {
            what,
            out,
            limit,
            err: None,
        }
    }

    fn push_str(&mut self, s: &str) -> Result<(), VmError> {
        std::fmt::Write::write_str(self, s).map_err(|_| self.failure())
    }

    fn push_value(&mut self, v: &Value) -> Result<(), VmError> {
        match v {
            Value::Str(s) => self.push_str(s),
            other => std::fmt::write(self, format_args!("{}", other)).map_err(|_| self.failure()),
        }
    }

    #[cold]
    fn failure(&mut self) -> VmError {
        self.err.take().unwrap_or_else(|| string_too_large(self.what))
    }
}

impl std::fmt::Write for Capped<'_> {
    #[inline]
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let need = self.out.len().saturating_add(s.len());
        if need > self.limit {
            return Err(std::fmt::Error);
        }
        if need > self.out.capacity() {
            let grow = need.max(self.out.capacity().saturating_mul(2)).min(self.limit);
            if let Err(e) = crate::memcap::reserve(grow) {
                self.err = Some(e);
                return Err(std::fmt::Error);
            }
            self.out.reserve_exact(grow - self.out.len());
        }
        self.out.push_str(s);
        Ok(())
    }
}

/// A string that is built piece by piece (regular-expression replacement): `push` fails once the result would go
/// over the string limit, and asks the memory cap before every growth of its buffer.
pub struct StringBuilder<'w> {
    what: &'w str,
    out: String,
}

impl<'w> StringBuilder<'w> {
    pub fn new(what: &'w str) -> Self {
        StringBuilder {
            what,
            out: String::new(),
        }
    }

    pub fn push_str(&mut self, s: &str) -> Result<(), VmError> {
        if self.out.len().saturating_add(s.len()) > MAX_STRING_BYTES {
            return Err(string_too_large(self.what));
        }
        let need = self.out.len() + s.len();
        if need > self.out.capacity() {
            // grow geometrically, and only after the memory cap agreed to the new buffer
            let grow = need.max(self.out.capacity().saturating_mul(2)).min(MAX_STRING_BYTES);
            crate::memcap::reserve(grow)?;
            self.out.reserve_exact(grow - self.out.len());
        }
        self.out.push_str(s);
        Ok(())
    }

    pub fn push(&mut self, c: char) -> Result<(), VmError> {
        let mut b = [0u8; 4];
        self.push_str(c.encode_utf8(&mut b))
    }

    pub fn finish(self) -> String {
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replace_and_join_match_the_std_results() {
        assert_eq!(replace("t", "abcb", "b", "xyz").unwrap(), "axyzcxyz");
        assert_eq!(replace("t", "ab", "", "-").unwrap(), "-a-b-");
        assert_eq!(replace("t", "aaaa", "aa", "b").unwrap(), "bb");
        let items = vec![Value::Number(1.0), Value::Str("x".into()), Value::Bool(true)];
        assert_eq!(join("t", &items, ", ").unwrap(), "1, x, true");
        assert_eq!(join("t", &[], ", ").unwrap(), "");
    }

    #[test]
    fn printed_length_bound_never_exceeds_the_text() {
        use crate::value::{SharedArray, SharedDict};
        let n = |x: f64| Value::Number(x);
        let inner = Value::from(vec![
            n(1.0),
            n(-23.0),
            Value::Str("abc".into()),
            Value::Bool(false),
            Value::Null,
        ]);
        let dict = SharedDict::empty();
        dict.insert("key", inner.clone());
        dict.insert("f", n(0.25));
        let shared = Value::from((0..100).map(|_| inner.clone()).collect::<Vec<_>>());
        let selfref = SharedArray::new(vec![n(1.0)]);
        selfref.push(Value::Array(selfref.clone()));
        let deep = (0..100).fold(Value::from(vec![n(7.0)]), |acc, _| Value::from(vec![acc.clone(), acc]));
        let cases = vec![
            (inner.clone(), true),
            (Value::Dict(dict), false),
            (shared, true),
            (
                Value::from(vec![n(f64::NAN), n(1e300), n(0.5), Value::Integer(-1234)]),
                false,
            ),
            (Value::Array(selfref), false),
            // 2^100 paths: cut by the depth limit and the container budget, exactly as `Display` does
            (deep, false),
        ];
        for (v, exact) in cases {
            let text = v.to_string();
            let bound = DisplayLen::new(usize::MAX).add_value(&v);
            assert!(
                bound <= text.len(),
                "bound {} > {} for {}",
                bound,
                text.len(),
                &text[..text.len().min(80)]
            );
            if exact {
                assert_eq!(bound, text.len(), "{}", text);
            }
            assert_eq!(display("str()", &v).unwrap(), text);
        }
    }

    #[test]
    fn oversized_results_are_refused_before_building() {
        let big_sep = "x".repeat(1 << 20);
        let items: Vec<Value> = (0..300).map(|i| Value::Number(i as f64)).collect();
        assert!(join("join", &items, &big_sep)
            .unwrap_err()
            .to_string()
            .contains("too large"));
        assert!(replace("replace", &"a".repeat(300), "a", &big_sep)
            .unwrap_err()
            .to_string()
            .contains("too large"));
        assert!(check_bytes("bytes_concat", (1 << 30) + 1).is_err());
        assert!(check_string("hex_encode", MAX_STRING_BYTES + 1).is_err());
        let mut b = StringBuilder::new("regex_replace");
        b.push_str("ab").unwrap();
        b.push('c').unwrap();
        assert_eq!(b.finish(), "abc");
        assert_eq!(collect_strings("split", "a,b".split(',')).unwrap().len(), 2);
    }
}
