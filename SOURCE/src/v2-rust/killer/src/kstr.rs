//! `KStr`: the string held by `Value::Str`.
//!
//! A shared, immutable-by-default string: cloning is one atomic reference-count increment instead
//! of a heap copy, so loading a string variable, pushing it on the stack or storing it in a list no
//! longer copies its bytes. The character count is computed once when the string is made, so
//! `len(s)` is O(1) and `s[i]` on an ASCII string (character count == byte length) is O(1).
//!
//! Strings of up to 22 bytes are stored inline in the 24-byte handle (no heap allocation at
//! all; cloning copies 24 bytes); longer ones live in an `Arc` with the cached character count.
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

/// Longest string kept inside the handle itself.
const INLINE: usize = 22;

struct Inner {
    s: String,
    /// Number of `char`s in `s`; equal to `s.len()` exactly when `s` is ASCII.
    chars: usize,
    /// Non-ASCII strings only, built on the first index past [`MARK_MIN`]: `marks[k]` is the byte
    /// offset of character `k * MARK_STEP`, so `s[i]` scans at most `MARK_STEP` characters.
    marks: OnceLock<Vec<u32>>,
}

/// Characters between two checkpoints of `Inner::marks`.
const MARK_STEP: usize = 32;
/// Indexes below this character position just scan (cheap); past it the checkpoint table is used.
const MARK_MIN: usize = 256;

impl Inner {
    #[inline]
    fn new(s: String, chars: usize) -> Inner {
        Inner {
            s,
            chars,
            marks: OnceLock::new(),
        }
    }

    fn build_marks(s: &str) -> Vec<u32> {
        let mut m = Vec::with_capacity(s.len() / MARK_STEP + 1);
        Self::extend_marks(&mut m, s.as_bytes(), 0, 0);
        m
    }

    /// Adds the checkpoints that fall inside `bytes`, whose first byte is character `c0` at byte
    /// offset `b0` of the whole string (`m` already holds every checkpoint before `c0`).
    fn extend_marks(m: &mut Vec<u32>, bytes: &[u8], c0: usize, b0: usize) {
        let mut c = c0;
        for (j, &b) in bytes.iter().enumerate() {
            if (b as i8) >= -0x40 {
                if c.is_multiple_of(MARK_STEP) {
                    m.push((b0 + j) as u32);
                }
                c += 1;
            }
        }
    }
}

#[inline]
fn count_chars(s: &str) -> usize {
    crate::lang_builtins::char_len(s)
}

#[derive(Clone)]
enum Repr {
    /// `len` bytes of UTF-8 at the start of `buf` (invariant: always valid UTF-8, `len <= INLINE`).
    Inline(u8, [u8; INLINE]),
    Heap(Arc<Inner>),
}

#[derive(Clone)]
pub struct KStr(Repr);

#[inline]
fn inline_of(t: &str) -> Repr {
    let mut buf = [0u8; INLINE];
    buf[..t.len()].copy_from_slice(t.as_bytes());
    Repr::Inline(t.len() as u8, buf)
}

impl KStr {
    /// Takes ownership of `s` (long strings keep their buffer, no copy of the bytes).
    #[inline]
    pub fn new(s: String) -> KStr {
        if s.len() <= INLINE {
            return KStr(inline_of(&s));
        }
        let chars = count_chars(&s);
        KStr(Repr::Heap(Arc::new(Inner::new(s, chars))))
    }

    #[inline]
    fn from_str_ref(t: &str) -> KStr {
        if t.len() <= INLINE {
            KStr(inline_of(t))
        } else {
            KStr::new(t.to_owned())
        }
    }

    /// `a + b` as one new string: inline (no allocation) when it fits, otherwise a single buffer of
    /// exactly the right size (`format!` grew a `String` and then copied short results inline).
    #[inline]
    pub fn concat(a: &KStr, b: &KStr) -> KStr {
        let (x, y) = (a.as_str(), b.as_str());
        let n = x.len() + y.len();
        if n <= INLINE {
            let mut buf = [0u8; INLINE];
            buf[..x.len()].copy_from_slice(x.as_bytes());
            buf[x.len()..n].copy_from_slice(y.as_bytes());
            return KStr(Repr::Inline(n as u8, buf));
        }
        let mut s = String::with_capacity(n);
        s.push_str(x);
        s.push_str(y);
        let chars = a.char_len() + b.char_len();
        KStr(Repr::Heap(Arc::new(Inner::new(s, chars))))
    }

    /// The one-character string `c` (never allocates).
    #[inline]
    pub fn from_char(c: char) -> KStr {
        let mut b = [0u8; 4];
        KStr(inline_of(c.encode_utf8(&mut b)))
    }

    #[inline]
    pub fn as_str(&self) -> &str {
        match &self.0 {
            Repr::Inline(len, buf) => {
                let bytes = &buf[..*len as usize];
                // SAFETY: inline bytes are only ever written from a whole `&str` (`inline_of`) or by
                // appending a whole `&str` (`append`), so they are valid UTF-8.
                #[allow(unsafe_code)]
                unsafe {
                    std::str::from_utf8_unchecked(bytes)
                }
            }
            Repr::Heap(h) => &h.s,
        }
    }

    /// Number of characters (O(1) for long strings; at most 22 bytes are scanned otherwise).
    #[inline]
    pub fn char_len(&self) -> usize {
        match &self.0 {
            Repr::Inline(..) => count_chars(self.as_str()),
            Repr::Heap(h) => h.chars,
        }
    }

    /// Whether every character is ASCII (O(1)); then byte offsets are character offsets.
    #[inline]
    pub fn is_ascii(&self) -> bool {
        match &self.0 {
            Repr::Inline(len, buf) => buf[..*len as usize].is_ascii(),
            Repr::Heap(h) => h.chars == h.s.len(),
        }
    }

    /// The `i`-th character (O(1) for ASCII strings).
    #[inline]
    pub fn char_at(&self, i: usize) -> Option<char> {
        if self.is_ascii() {
            self.as_bytes().get(i).map(|&b| b as char)
        } else {
            let off = self.char_byte_offset(i)?;
            self.as_str()[off..].chars().next()
        }
    }

    /// Byte offset at which character `i` starts (`None` past the end). O(1) for ASCII; for a long
    /// non-ASCII string a checkpoint table (built once, on the first index past 256) bounds the
    /// scan to 32 characters.
    pub fn char_byte_offset(&self, i: usize) -> Option<usize> {
        if self.is_ascii() {
            return if i < self.len() { Some(i) } else { None };
        }
        if let Repr::Heap(h) = &self.0 {
            if i >= MARK_MIN && h.s.len() <= u32::MAX as usize {
                if i >= h.chars {
                    return None;
                }
                let m = h.marks.get_or_init(|| Inner::build_marks(&h.s));
                let k = i / MARK_STEP;
                let start = *m.get(k)? as usize;
                let rel = crate::lang_builtins::char_byte_offset(&h.s[start..], i - k * MARK_STEP)?;
                return Some(start + rel);
            }
        }
        crate::lang_builtins::char_byte_offset(self.as_str(), i)
    }

    /// The `i`-th character as a string (O(1) and allocation-free for ASCII strings).
    #[inline]
    pub fn char_str(&self, i: usize) -> Option<KStr> {
        self.char_at(i).map(KStr::from_char)
    }

    /// Characters `start..end` (clamped to the string, `start >= end` gives ""). O(end - start)
    /// for ASCII strings; the whole string is shared instead of copied.
    pub fn char_slice(&self, start: usize, end: usize) -> KStr {
        let n = self.char_len();
        let end = end.min(n);
        if start >= end {
            return KStr::default();
        }
        if start == 0 && end == n {
            return self.clone();
        }
        if self.is_ascii() {
            return KStr::from_str_ref(&self.as_str()[start..end]);
        }
        if start >= MARK_MIN {
            // long non-ASCII string: both ends through the checkpoint table
            if let Some(from) = self.char_byte_offset(start) {
                let to = self.char_byte_offset(end).unwrap_or(self.len());
                return KStr::from_str_ref(&self.as_str()[from..to]);
            }
        }
        KStr::new(crate::lang_builtins::char_slice(self.as_str(), start, end))
    }

    /// An owned copy of the text (same as `String::from(&*self)`).
    #[allow(clippy::inherent_to_string_shadow_display, clippy::inherent_to_string)]
    #[inline]
    pub fn to_string(&self) -> String {
        self.as_str().to_owned()
    }

    /// The text as a `String`, without copying when this is the only handle of a long string.
    #[inline]
    pub fn into_string(self) -> String {
        match self.0 {
            Repr::Heap(h) => match Arc::try_unwrap(h) {
                Ok(inner) => inner.s,
                Err(shared) => shared.s.clone(),
            },
            Repr::Inline(..) => self.as_str().to_owned(),
        }
    }

    /// Whether both handles share one heap allocation.
    #[inline]
    pub fn ptr_eq(a: &KStr, b: &KStr) -> bool {
        match (&a.0, &b.0) {
            (Repr::Heap(x), Repr::Heap(y)) => Arc::ptr_eq(x, y),
            _ => false,
        }
    }

    /// Appends `t` whose character count is `t_chars` (copy-on-write; amortised O(len(t)) while
    /// this handle is the only owner of its buffer).
    fn append(&mut self, t: &str, t_chars: usize) {
        if t.is_empty() {
            return;
        }
        if let Repr::Inline(len, buf) = &mut self.0 {
            let l = *len as usize;
            if l + t.len() <= INLINE {
                buf[l..l + t.len()].copy_from_slice(t.as_bytes());
                *len = (l + t.len()) as u8;
                return;
            }
        }
        if let Repr::Heap(h) = &mut self.0 {
            if let Some(inner) = Arc::get_mut(h) {
                let (c0, b0) = (inner.chars, inner.s.len());
                inner.s.push_str(t);
                inner.chars += t_chars;
                // keep an existing checkpoint table valid (O(len(t)), like the append itself)
                if let Some(m) = inner.marks.get_mut() {
                    if inner.s.len() <= u32::MAX as usize {
                        Inner::extend_marks(m, t.as_bytes(), c0, b0);
                    } else {
                        inner.marks = OnceLock::new();
                    }
                }
                return;
            }
        }
        // inline overflow, or a shared heap string: one new buffer with room to grow
        let chars = self.char_len() + t_chars;
        let cur = self.as_str();
        let need = cur.len() + t.len();
        let mut s = String::with_capacity(need.max(2 * INLINE + 4));
        s.push_str(cur);
        s.push_str(t);
        self.0 = Repr::Heap(Arc::new(Inner::new(s, chars)));
    }

    /// Appends `t` (copy-on-write; amortised O(len(t)) while unshared).
    #[inline]
    pub fn push_str(&mut self, t: &str) {
        self.append(t, count_chars(t));
    }

    /// Appends another `KStr`, reusing its cached character count.
    #[inline]
    pub fn push_kstr(&mut self, t: &KStr) {
        let n = t.char_len();
        self.append(t.as_str(), n);
    }

    #[inline]
    pub fn push(&mut self, c: char) {
        let mut b = [0u8; 4];
        self.append(c.encode_utf8(&mut b), 1);
    }

    /// Edits the text through a `&mut String` (copy-on-write); the character count is recomputed.
    pub fn modify<R>(&mut self, f: impl FnOnce(&mut String) -> R) -> R {
        let mut s = std::mem::take(self).into_string();
        let r = f(&mut s);
        *self = KStr::new(s);
        r
    }
}

impl Default for KStr {
    #[inline]
    fn default() -> KStr {
        KStr(Repr::Inline(0, [0u8; INLINE]))
    }
}

impl Deref for KStr {
    type Target = str;
    #[inline]
    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<str> for KStr {
    #[inline]
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<[u8]> for KStr {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        self.as_str().as_bytes()
    }
}

impl AsRef<std::path::Path> for KStr {
    #[inline]
    fn as_ref(&self) -> &std::path::Path {
        std::path::Path::new(self.as_str())
    }
}

impl AsRef<std::ffi::OsStr> for KStr {
    #[inline]
    fn as_ref(&self) -> &std::ffi::OsStr {
        std::ffi::OsStr::new(self.as_str())
    }
}

impl Borrow<str> for KStr {
    #[inline]
    fn borrow(&self) -> &str {
        self.as_str()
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
        KStr::ptr_eq(self, other) || self.as_str() == other.as_str()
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
        KStr::from_str_ref(s)
    }
}
impl From<&mut str> for KStr {
    #[inline]
    fn from(s: &mut str) -> KStr {
        KStr::from_str_ref(s)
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
        KStr::from_str_ref(s)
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
        KStr::from_char(c)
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
    fn concat_matches_format_at_every_length() {
        let parts = [
            "",
            "a",
            "é",
            "word",
            "1234567890",
            "ünïcödé-ñ",
            &"x".repeat(21),
            &"y".repeat(22),
            &"z".repeat(40),
        ];
        for a in parts {
            for b in parts {
                let (ka, kb) = (KStr::from(a), KStr::from(b));
                let c = KStr::concat(&ka, &kb);
                let want = format!("{a}{b}");
                assert_eq!(c.as_str(), want);
                assert_eq!(c.char_len(), want.chars().count());
                assert_eq!(c, KStr::from(want.as_str()));
                // appending to the result still works (heap results have exactly their length)
                let mut d = c.clone();
                d.push_str("!");
                assert_eq!(d.as_str(), format!("{want}!"));
            }
        }
    }

    #[test]
    fn inline_and_heap() {
        assert!(std::mem::size_of::<KStr>() <= 24);
        let mut a = KStr::from("x");
        for _ in 0..40 {
            a.push_str("é");
        }
        assert_eq!(a.char_len(), 41);
        assert_eq!(a.len(), 81);
        let long = "a".repeat(30);
        let b = KStr::from(long.as_str());
        assert!(b.is_ascii());
        assert_eq!(b.char_slice(0, 30), long.as_str());
        assert_eq!(b.char_slice(28, 99), "aa");
        assert_eq!(KStr::from_char('ü'), "ü");
        assert_eq!(KStr::from("héllo").char_str(1).as_deref(), Some("é"));
        let c = b.clone();
        assert!(KStr::ptr_eq(&b, &c));
    }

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
        assert_eq!(a, b);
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

    #[test]
    fn checkpoint_index_matches_scan() {
        // mixed 1-, 2-, 3- and 4-byte characters, long enough to use the checkpoint table
        let unit = "aé€😀bc";
        let text: String = unit.repeat(400);
        let k = KStr::from(text.as_str());
        let chars: Vec<char> = text.chars().collect();
        for i in 0..chars.len() + 3 {
            assert_eq!(k.char_at(i), chars.get(i).copied(), "index {i}");
            assert_eq!(
                k.char_byte_offset(i),
                crate::lang_builtins::char_byte_offset(&text, i),
                "offset {i}"
            );
        }
        for (a, b) in [
            (0usize, 5usize),
            (250, 300),
            (300, 1000),
            (1000, 5000),
            (2390, 2400),
            (700, 700),
        ] {
            let want: String = chars.iter().skip(a).take(b.saturating_sub(a)).collect();
            assert_eq!(k.char_slice(a, b).as_str(), want, "slice {a}..{b}");
        }
        // appending to the sole owner keeps the (already built) table valid
        let mut m = k.clone();
        drop(k);
        let mut all = chars.clone();
        for step in 0..50 {
            let piece = if step % 3 == 0 { "xyz" } else { "é😀" };
            m.push_str(piece);
            all.extend(piece.chars());
            let i = all.len() - 1 - step;
            assert_eq!(m.char_at(i), Some(all[i]), "after append {step}");
            assert_eq!(m.char_at(all.len()), None);
        }
        for i in (0..all.len()).step_by(7) {
            assert_eq!(m.char_at(i), Some(all[i]));
        }
        // a shared handle is copied on append; the original keeps its own table
        let n = m.clone();
        let mut o = m.clone();
        o.push('q');
        assert_eq!(o.char_at(all.len()), Some('q'));
        assert_eq!(n.char_at(all.len()), None);
        assert_eq!(n.char_at(all.len() - 1), Some(all[all.len() - 1]));
    }
}
