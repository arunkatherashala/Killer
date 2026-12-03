//! `KStr`: the string held by `Value::Str`.
//!
//! A shared, immutable-by-default string: cloning is one atomic reference-count increment instead
//! of a heap copy, so loading a string variable, pushing it on the stack or storing it in a list no
//! longer copies its bytes. The character count is computed once when the string is made, so
//! `len(s)` is O(1) and `s[i]` on an ASCII string (character count == byte length) is O(1).
//!
//! `Arc` rather than `Rc` because values cross threads (spawn, channels, the HTTP worker pool);
//! a string shared between threads is safe since nobody mutates it while it is shared: the only
//! mutation is [`KStr::push_str`] / [`KStr::modify`], which copies first unless this handle is the
//! sole owner (copy-on-write). The appended-to string keeps its spare capacity, so `s = s + x` in
//! a loop stays amortised O(len(x)) while `s` is not shared.
//!
//! `KStr` dereferences to `&str`, compares, hashes and orders exactly like `str`, and prints like
//! `String` (`{}` and `{:?}`), so most code that used the old `String` compiles unchanged.

use std::borrow::{Borrow, Cow};
use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::Deref;
use std::sync::{Arc, OnceLock};

struct Inner {
    s: String,
    /// Number of `char`s in `s`; equal to `s.len()` exactly when `s` is ASCII.
    chars: usize,
}

impl Inner {
    #[inline]
    fn new(s: String) -> Inner {
        let chars = count_chars(&s);
        Inner { s, chars }
    }
}

#[inline]
fn count_chars(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        s.chars().count()
    }
}

#[derive(Clone)]
pub struct KStr(Arc<Inner>);

fn empty() -> &'static KStr {
    static EMPTY: OnceLock<KStr> = OnceLock::new();
    EMPTY.get_or_init(|| KStr(Arc::new(Inner { s: String::new(), chars: 0 })))
}

impl KStr {
    /// Takes ownership of `s` (no copy of the bytes).
    #[inline]
    pub fn new(s: String) -> KStr {
        if s.is_empty() && s.capacity() == 0 {
            return empty().clone();
        }
        KStr(Arc::new(Inner::new(s)))
    }

    #[inline]
    pub fn as_str(&self) -> &str {
        &self.0.s
    }

    /// Number of characters (O(1)).
    #[inline]
    pub fn char_len(&self) -> usize {
        self.0.chars
    }

    /// Whether every character is ASCII (O(1)); then byte offsets are character offsets.
    #[inline]
    pub fn is_ascii(&self) -> bool {
        self.0.chars == self.0.s.len()
    }

    /// The `i`-th character (O(1) for ASCII strings).
    #[inline]
    pub fn char_at(&self, i: usize) -> Option<char> {
        if self.is_ascii() {
            self.0.s.as_bytes().get(i).map(|&b| b as char)
        } else {
            self.0.s.chars().nth(i)
        }
    }

    /// An owned copy of the text (same as `String::from(&*self)`).
    #[allow(clippy::inherent_to_string_shadow_display, clippy::inherent_to_string)]
    #[inline]
    pub fn to_string(&self) -> String {
        self.0.s.clone()
    }

    /// The text as a `String`, without copying when this is the only handle.
    #[inline]
    pub fn into_string(self) -> String {
        match Arc::try_unwrap(self.0) {
            Ok(inner) => inner.s,
            Err(shared) => shared.s.clone(),
        }
    }

    /// Whether both handles share one allocation.
    #[inline]
    pub fn ptr_eq(a: &KStr, b: &KStr) -> bool {
        Arc::ptr_eq(&a.0, &b.0)
    }

    /// The string for writing: in place when this handle is the only one, else a private copy.
    #[inline]
    fn inner_mut(&mut self, extra: usize) -> &mut Inner {
        if Arc::get_mut(&mut self.0).is_none() {
            let mut s = String::with_capacity(self.0.s.len() + extra);
            s.push_str(&self.0.s);
            let chars = self.0.chars;
            self.0 = Arc::new(Inner { s, chars });
        }
        // just checked (or replaced by a fresh, unshared Arc)
        match Arc::get_mut(&mut self.0) {
            Some(inner) => inner,
            None => unreachable!("KStr::inner_mut: fresh Arc is unique"),
        }
    }

    /// Appends `t` (copy-on-write; amortised O(len(t)) while unshared).
    #[inline]
    pub fn push_str(&mut self, t: &str) {
        if t.is_empty() {
            return;
        }
        let inner = self.inner_mut(t.len());
        inner.s.push_str(t);
        inner.chars += count_chars(t);
    }

    /// Appends another `KStr`, reusing its cached character count.
    #[inline]
    pub fn push_kstr(&mut self, t: &KStr) {
        if t.is_empty() {
            return;
        }
        let n = t.char_len();
        let inner = self.inner_mut(t.len());
        inner.s.push_str(t.as_str());
        inner.chars += n;
    }

    #[inline]
    pub fn push(&mut self, c: char) {
        let inner = self.inner_mut(c.len_utf8());
        inner.s.push(c);
        inner.chars += 1;
    }

    /// Edits the text through a `&mut String` (copy-on-write); the character count is recomputed.
    pub fn modify<R>(&mut self, f: impl FnOnce(&mut String) -> R) -> R {
        let inner = self.inner_mut(0);
        let r = f(&mut inner.s);
        inner.chars = count_chars(&inner.s);
        r
    }
}

impl Default for KStr {
    #[inline]
    fn default() -> KStr {
        empty().clone()
    }
}

impl Deref for KStr {
    type Target = str;
    #[inline]
    fn deref(&self) -> &str {
        &self.0.s
    }
}

impl AsRef<str> for KStr {
    #[inline]
    fn as_ref(&self) -> &str {
        &self.0.s
    }
}

impl AsRef<[u8]> for KStr {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        self.0.s.as_bytes()
    }
}

impl AsRef<std::path::Path> for KStr {
    #[inline]
    fn as_ref(&self) -> &std::path::Path {
        std::path::Path::new(&self.0.s)
    }
}

impl AsRef<std::ffi::OsStr> for KStr {
    #[inline]
    fn as_ref(&self) -> &std::ffi::OsStr {
        std::ffi::OsStr::new(&self.0.s)
    }
}

impl Borrow<str> for KStr {
    #[inline]
    fn borrow(&self) -> &str {
        &self.0.s
    }
}

impl fmt::Display for KStr {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self.as_str(), f)
    }
}

impl fmt::Debug for KStr {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

impl PartialEq for KStr {
    #[inline]
    fn eq(&self, other: &KStr) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0.s == other.0.s
    }
}
impl Eq for KStr {}

impl PartialOrd for KStr {
    #[inline]
    fn partial_cmp(&self, other: &KStr) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for KStr {
    #[inline]
    fn cmp(&self, other: &KStr) -> std::cmp::Ordering {
        self.as_str().cmp(other.as_str())
    }
}

impl Hash for KStr {
    #[inline]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_str().hash(state)
    }
}

macro_rules! eq_with {
    ($($t:ty),*) => {$(
        impl PartialEq<$t> for KStr {
            #[inline]
            fn eq(&self, other: &$t) -> bool { self.as_str() == &other[..] }
        }
        impl PartialEq<KStr> for $t {
            #[inline]
            fn eq(&self, other: &KStr) -> bool { &self[..] == other.as_str() }
        }
    )*};
}
eq_with!(str, String);

impl PartialEq<&str> for KStr {
    #[inline]
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}
impl PartialEq<KStr> for &str {
    #[inline]
    fn eq(&self, other: &KStr) -> bool {
        *self == other.as_str()
    }
}

impl From<String> for KStr {
    #[inline]
    fn from(s: String) -> KStr {
        KStr::new(s)
    }
}
impl From<&str> for KStr {
    #[inline]
    fn from(s: &str) -> KStr {
        KStr::new(s.to_owned())
    }
}
impl From<&mut str> for KStr {
    #[inline]
    fn from(s: &mut str) -> KStr {
        KStr::new(s.to_owned())
    }
}
impl From<&String> for KStr {
    #[inline]
    fn from(s: &String) -> KStr {
        KStr::new(s.clone())
    }
}
impl From<&&str> for KStr {
    #[inline]
    fn from(s: &&str) -> KStr {
        KStr::new((*s).to_owned())
    }
}
impl From<&KStr> for KStr {
    #[inline]
    fn from(s: &KStr) -> KStr {
        s.clone()
    }
}
impl From<Box<str>> for KStr {
    #[inline]
    fn from(s: Box<str>) -> KStr {
        KStr::new(s.into_string())
    }
}
impl From<Cow<'_, str>> for KStr {
    #[inline]
    fn from(s: Cow<'_, str>) -> KStr {
        KStr::new(s.into_owned())
    }
}
impl From<char> for KStr {
    #[inline]
    fn from(c: char) -> KStr {
        KStr::new(c.to_string())
    }
}
impl From<KStr> for String {
    #[inline]
    fn from(s: KStr) -> String {
        s.into_string()
    }
}
impl From<&KStr> for String {
    #[inline]
    fn from(s: &KStr) -> String {
        s.to_string()
    }
}

impl FromIterator<char> for KStr {
    fn from_iter<I: IntoIterator<Item = char>>(iter: I) -> KStr {
        KStr::new(iter.into_iter().collect())
    }
}
impl<'a> FromIterator<&'a char> for KStr {
    fn from_iter<I: IntoIterator<Item = &'a char>>(iter: I) -> KStr {
        KStr::new(iter.into_iter().collect())
    }
}
impl<'a> FromIterator<&'a str> for KStr {
    fn from_iter<I: IntoIterator<Item = &'a str>>(iter: I) -> KStr {
        KStr::new(iter.into_iter().collect())
    }
}
impl FromIterator<String> for KStr {
    fn from_iter<I: IntoIterator<Item = String>>(iter: I) -> KStr {
        KStr::new(iter.into_iter().collect())
    }
}

/// `kstr + "tail"` gives a `String`, as `String + &str` did.
impl std::ops::Add<&str> for KStr {
    type Output = String;
    #[inline]
    fn add(self, rhs: &str) -> String {
        let mut s = self.into_string();
        s.push_str(rhs);
        s
    }
}

#[cfg(test)]
mod tests {
    use super::KStr;

    #[test]
    fn counts_and_ascii() {
        let a = KStr::from("hello");
        assert!(a.is_ascii());
        assert_eq!(a.char_len(), 5);
        assert_eq!(a.char_at(1), Some('e'));
        let u = KStr::from("héllo");
        assert!(!u.is_ascii());
        assert_eq!(u.char_len(), 5);
        assert_eq!(u.len(), 6);
        assert_eq!(u.char_at(1), Some('é'));
        assert_eq!(u.char_at(5), None);
    }

    #[test]
    fn copy_on_write() {
        let mut a = KStr::from("ab");
        let b = a.clone();
        assert!(KStr::ptr_eq(&a, &b));
        a.push_str("é");
        assert_eq!(a, "abé");
        assert_eq!(b, "ab");
        assert_eq!(a.char_len(), 3);
        a.push('x');
        a.modify(|s| s.make_ascii_uppercase());
        assert_eq!(a.as_str(), "ABéX");
        assert_eq!(a.char_len(), 4);
    }

    #[test]
    fn formats_like_string() {
        let a = KStr::from("a\"b");
        assert_eq!(format!("{}", a), "a\"b");
        assert_eq!(format!("{:?}", a), format!("{:?}", String::from("a\"b")));
        assert_eq!(format!("{:>5}|", KStr::from("ab")), "   ab|");
        assert_eq!(KStr::default(), "");
    }
}
