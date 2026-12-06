//! Everyday builtins every language ships: character codes, padding, conversions, logarithms,
//! gcd/lcm, statistics, environment/process access, base64/HMAC, sets, dict/array editing.
//!
//! `call` returns `None` for names it does not own, so the main dispatcher can fall through to its
//! own table. All functions are pure Rust with no dependencies.

use crate::error::VmError;
use crate::value::{SetKey, SharedDict, Value};

fn err<T>(msg: impl Into<String>) -> Result<T, VmError> {
    Err(VmError::runtime_error(msg.into()))
}

fn num(v: &Value, who: &str) -> Result<f64, VmError> {
    match v {
        Value::Number(n) => Ok(*n),
        Value::Integer(i) => Ok(*i as f64),
        other => err(format!("{}() expects a number, got {}", who, other.type_name())),
    }
}

fn int(v: &Value, who: &str) -> Result<i64, VmError> {
    let n = num(v, who)?;
    if n.fract() != 0.0 || !n.is_finite() || n.abs() > 9.0e15 {
        return err(format!("{}() expects whole numbers, got {}", who, n));
    }
    Ok(n as i64)
}

fn string<'a>(v: &'a Value, who: &str) -> Result<&'a str, VmError> {
    match v {
        Value::Str(s) => Ok(s.as_str()),
        other => err(format!("{}() expects a string, got {}", who, other.type_name())),
    }
}

fn numbers(v: &Value, who: &str) -> Result<Vec<f64>, VmError> {
    match v {
        Value::Array(a) => a.to_vec().iter().map(|x| num(x, who)).collect(),
        other => err(format!(
            "{}() expects an array of numbers, got {}",
            who,
            other.type_name()
        )),
    }
}

/// Truthiness shared with the language: null, false, 0, "", [] and {} are false.
pub fn truthy(v: &Value) -> bool {
    v.truthy()
}

/// Number of UTF-8 lead bytes (bytes that are not continuation bytes `10xxxxxx`) in a block of at
/// most 255 bytes. Counting in `u8` lanes lets the compiler vectorise it.
#[inline]
fn lead_bytes(block: &[u8]) -> usize {
    block
        .iter()
        .fold(0u8, |a, b| a.wrapping_add(((*b as i8) >= -0x40) as u8)) as usize
}

/// Number of characters (not bytes): one vectorised pass over the bytes, no decoding.
pub fn char_len(s: &str) -> usize {
    let bytes = s.as_bytes();
    if bytes.is_ascii() {
        return bytes.len();
    }
    let mut chunks = bytes.chunks_exact(64);
    let mut n = 0usize;
    for c in &mut chunks {
        n += lead_bytes(c);
    }
    n + chunks.remainder().iter().filter(|b| (**b as i8) >= -0x40).count()
}

/// Byte offset at which the `i`-th character starts (`None` when `i >= char_len`). Skips whole
/// 64-byte blocks by counting lead bytes, so a lookup is a cheap memory-speed scan, not a decode.
pub fn char_byte_offset(s: &str, i: usize) -> Option<usize> {
    let b = s.as_bytes();
    let mut count = 0usize; // characters that start before `pos`
    let mut pos = 0usize;
    while pos + 64 <= b.len() {
        let starts = lead_bytes(&b[pos..pos + 64]);
        if count + starts > i {
            break;
        }
        count += starts;
        pos += 64;
    }
    while pos < b.len() {
        if (b[pos] as i8) >= -0x40 {
            if count == i {
                return Some(pos);
            }
            count += 1;
        }
        pos += 1;
    }
    None
}

/// The `i`-th character as a string; `None` when out of range.
pub fn char_at(s: &str, i: usize) -> Option<String> {
    let off = char_byte_offset(s, i)?;
    s[off..].chars().next().map(|c| c.to_string())
}

/// The characters `start..end` (already clamped to `0..=char_len`, `start <= end`) as a new string.
pub fn char_slice(s: &str, start: usize, end: usize) -> String {
    if start >= end {
        return String::new();
    }
    let from = match char_byte_offset(s, start) {
        Some(o) => o,
        None => return String::new(),
    };
    // continue from `from`, counting `end - start` characters; past the last one = end of text
    let to = char_byte_offset(&s[from..], end - start)
        .map(|o| from + o)
        .unwrap_or(s.len());
    s[from..to].to_string()
}

/// Resolve slice bounds like Python: negatives count from the end, `null` means open, and
/// everything is clamped into `0..=len`.
pub fn slice_bounds(start: &Value, end: &Value, len: usize) -> Result<(usize, usize), VmError> {
    let resolve = |v: &Value, default: i64| -> Result<i64, VmError> {
        match v {
            Value::Null => Ok(default),
            Value::Number(n) if n.is_finite() => Ok(n.trunc() as i64),
            Value::Integer(i) => Ok(*i),
            Value::BigInt(b) => Ok(b
                .to_i64()
                .unwrap_or(if b.is_negative() { i64::MIN / 2 } else { i64::MAX / 2 })),
            other => err(format!("slice bounds must be numbers, got {}", other.type_name())),
        }
    };
    let len_i = len as i64;
    let norm = |i: i64| -> usize {
        let i = if i < 0 { i + len_i } else { i };
        i.clamp(0, len_i) as usize
    };
    Ok((norm(resolve(start, 0)?), norm(resolve(end, len_i)?)))
}

fn set_from(items: &[Value]) -> Result<Value, VmError> {
    let mut set = std::collections::BTreeSet::new();
    for item in items {
        match SetKey::from_value(item) {
            Some(k) => {
                set.insert(k);
            }
            None => {
                return err(format!(
                    "set() elements must be numbers, strings or booleans, got {}",
                    item.type_name()
                ))
            }
        }
    }
    Ok(Value::Set(crate::value::SharedSet::new(set)))
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            B64[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

fn base64_decode(text: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let mut buf = 0u32;
    let mut bits = 0;
    let mut padding = 0;
    let mut data_chars = 0usize;
    for c in text.bytes().filter(|c| !c.is_ascii_whitespace()) {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => {
                padding += 1;
                continue;
            }
            _ => return Err(format!("invalid base64 character '{}'", c as char)),
        };
        if padding > 0 {
            return Err("invalid base64: data after padding".to_string());
        }
        buf = (buf << 6) | v as u32;
        bits += 6;
        data_chars += 1;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    // One leftover symbol carries only 6 bits, never a whole byte; padding, when present, must complete a group of 4;
    // the unused low bits of the last symbol must be zero (RFC 4648 section 3.5, canonical encoding).
    if data_chars % 4 == 1 {
        return Err("invalid base64: truncated input".to_string());
    }
    if padding > 2 || (padding > 0 && !(data_chars + padding).is_multiple_of(4)) {
        return Err("invalid base64: wrong padding".to_string());
    }
    if buf != 0 {
        return Err("invalid base64: non-zero trailing bits".to_string());
    }
    Ok(out)
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    crate::encryption::hmac_sha256(key, data)
}

fn bytes_of(v: &Value, who: &str) -> Result<Vec<u8>, VmError> {
    match v {
        Value::Str(s) => Ok(s.as_bytes().to_vec()),
        Value::Bytes(b) => Ok(b.clone()),
        other => err(format!(
            "{}() expects a string or bytes, got {}",
            who,
            other.type_name()
        )),
    }
}

fn gcd(a: i64, b: i64) -> i64 {
    let (mut a, mut b) = (a.abs(), b.abs());
    while b != 0 {
        let t = b;
        b = a % b;
        a = t;
    }
    a
}

fn arity<'a>(who: &str, args: &'a [Value], min: usize, max: usize) -> Result<&'a [Value], VmError> {
    if args.len() < min || args.len() > max {
        return if min == max {
            err(format!("{}() expects {} argument(s), got {}", who, min, args.len()))
        } else {
            err(format!(
                "{}() expects {} to {} arguments, got {}",
                who,
                min,
                max,
                args.len()
            ))
        };
    }
    Ok(args)
}

/// Process-wide cells for `mutex_*`. Contents are stored as JSON text, so only plain data (numbers,
/// strings, booleans, null, lists, dicts) crosses between threads - never shared references.
fn mutex_store() -> &'static std::sync::Mutex<std::collections::HashMap<u64, String>> {
    static STORE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<u64, String>>> =
        std::sync::OnceLock::new();
    STORE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// The store, locked. A task that panicked while holding the lock leaves it poisoned; the map is still consistent
/// (every operation replaces a whole entry, so a panic leaves the old or the new text), so the poison is cleared
/// instead of failing every later `mutex_*` call of every task and of the script.
fn lock_store() -> std::sync::MutexGuard<'static, std::collections::HashMap<u64, String>> {
    let store = mutex_store();
    store.lock().unwrap_or_else(|poisoned| {
        store.clear_poison();
        poisoned.into_inner()
    })
}

fn mutex_call(name: &str, args: &[Value]) -> Result<Value, VmError> {
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let handle = |v: &Value| -> Result<u64, VmError> {
        match v {
            Value::Number(n) if n.fract() == 0.0 && *n >= 1.0 => Ok(*n as u64),
            _ => err(format!("{}() expects a mutex handle from mutex_new()", name)),
        }
    };
    let encode = |v: &Value| crate::json_lang::stringify(v, 0).map_err(VmError::runtime_error);
    let decode = |s: &str| crate::json_lang::parse(s).map_err(VmError::runtime_error);
    match name {
        "mutex_new" => {
            let a = arity(name, args, 1, 1)?;
            let text = encode(&a[0])?;
            let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            lock_store().insert(id, text);
            Ok(Value::Number(id as f64))
        }
        "mutex_get" => {
            let a = arity(name, args, 1, 1)?;
            let id = handle(&a[0])?;
            let store = lock_store();
            match store.get(&id) {
                Some(text) => decode(text),
                None => err("mutex_get(): unknown or freed mutex"),
            }
        }
        "mutex_set" => {
            let a = arity(name, args, 2, 2)?;
            let id = handle(&a[0])?;
            let text = encode(&a[1])?;
            let mut store = lock_store();
            match store.get_mut(&id) {
                Some(slot) => {
                    *slot = text;
                    Ok(a[1].clone())
                }
                None => err("mutex_set(): unknown or freed mutex"),
            }
        }
        "mutex_add" => {
            // atomic read-modify-write: the counter pattern shared between spawned tasks
            let a = arity(name, args, 2, 2)?;
            let id = handle(&a[0])?;
            let delta = num(&a[1], name)?;
            let mut store = lock_store();
            crate::vm::test_panic_point(crate::vm::TestPanic::Mutex, |want| {
                want.parse::<f64>().ok() == Some(delta)
            });
            match store.get_mut(&id) {
                Some(slot) => match decode(slot)? {
                    Value::Number(n) => {
                        let sum = n + delta;
                        *slot = crate::json_lang::stringify(&Value::Number(sum), 0).map_err(VmError::runtime_error)?;
                        Ok(Value::Number(sum))
                    }
                    other => err(format!(
                        "mutex_add() needs a numeric mutex, it holds {}",
                        other.type_name()
                    )),
                },
                None => err("mutex_add(): unknown or freed mutex"),
            }
        }
        _ => {
            let a = arity(name, args, 1, 1)?;
            let id = handle(&a[0])?;
            let removed = lock_store().remove(&id).is_some();
            Ok(Value::Bool(removed))
        }
    }
}

// ---- text formatting: `format("{:>8.2f}", x)` and `"%5.1f" % x` -------------------------------

/// A number's value as a float, for the numeric format types.
fn spec_float(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => Some(*n),
        Value::Integer(i) => Some(*i as f64),
        Value::BigInt(b) => Some(b.to_f64()),
        Value::Bool(b) => Some(*b as i64 as f64),
        _ => None,
    }
}

/// A whole number's digits in a radix (2..=16), without sign.
fn radix_digits(mut n: u128, radix: u32, upper: bool) -> String {
    if n == 0 {
        return "0".to_string();
    }
    let digits: &[u8] = if upper {
        b"0123456789ABCDEF"
    } else {
        b"0123456789abcdef"
    };
    let mut out = Vec::new();
    while n > 0 {
        out.push(digits[(n % radix as u128) as usize]);
        n /= radix as u128;
    }
    out.reverse();
    String::from_utf8(out).unwrap()
}

/// Python-style scientific notation: `1.500000e+03`.
fn sci(n: f64, prec: usize, upper: bool) -> String {
    let s = format!("{:.*e}", prec, n);
    let (mant, exp) = s.split_once('e').unwrap_or((s.as_str(), "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let e = if upper { 'E' } else { 'e' };
    format!("{}{}{}{:02}", mant, e, if exp < 0 { '-' } else { '+' }, exp.abs())
}

fn group_thousands(int_part: &str) -> String {
    let n = int_part.len();
    let mut out = String::new();
    for (i, ch) in int_part.chars().enumerate() {
        if i > 0 && (n - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Format one value with a Python-style spec: `[[fill]align][sign][#][0][width][,][.precision][type]`
/// where align is `<` `>` `^` `=`, sign is `+` `-` or a space, and type is one of
/// `d f F e E g x X o b s %`. An empty spec is plain `to_string`. A precision with no type on a number
/// means that many decimal places (`{:.2}`), as `format` always did.
pub fn format_spec(value: &Value, spec: &str) -> Result<String, String> {
    let c: Vec<char> = spec.chars().collect();
    let mut i = 0;
    let is_align = |ch: char| matches!(ch, '<' | '>' | '^' | '=');
    let (mut fill, mut align) = (' ', None);
    if c.len() >= 2 && is_align(c[1]) {
        fill = c[0];
        align = Some(c[1]);
        i = 2;
    } else if !c.is_empty() && is_align(c[0]) {
        align = Some(c[0]);
        i = 1;
    }
    let mut sign = '-';
    if i < c.len() && matches!(c[i], '+' | '-' | ' ') {
        sign = c[i];
        i += 1;
    }
    let mut alt = false;
    if i < c.len() && c[i] == '#' {
        alt = true;
        i += 1;
    }
    let mut zero = false;
    if i < c.len() && c[i] == '0' {
        zero = true;
        i += 1;
    }
    let mut width = 0usize;
    while i < c.len() && c[i].is_ascii_digit() {
        width = width.saturating_mul(10).saturating_add(c[i] as usize - '0' as usize);
        i += 1;
    }
    if width > 10_000 {
        return Err("format width is too large".to_string());
    }
    let mut thousands = false;
    if i < c.len() && c[i] == ',' {
        thousands = true;
        i += 1;
    }
    let mut prec: Option<usize> = None;
    if i < c.len() && c[i] == '.' {
        i += 1;
        let mut p = 0usize;
        let start = i;
        while i < c.len() && c[i].is_ascii_digit() {
            p = p.saturating_mul(10).saturating_add(c[i] as usize - '0' as usize);
            i += 1;
        }
        if i == start || p > 1000 {
            return Err(format!("bad precision in format spec `{}`", spec));
        }
        prec = Some(p);
    }
    let ty = if i < c.len() { Some(c[i]) } else { None };
    if ty.is_some() {
        i += 1;
    }
    if i != c.len() {
        return Err(format!("bad format spec `{}`", spec));
    }
    if zero && align.is_none() {
        fill = '0';
        align = Some('=');
    }

    // body = digits/text after the sign; numeric = whether it is a number (right-aligned by default)
    let (neg, body, numeric): (bool, String, bool) = match ty {
        Some('d') | Some('x') | Some('X') | Some('o') | Some('b') => {
            let (neg, mag): (bool, String) = match value {
                Value::BigInt(b) => {
                    let t = b.to_string();
                    if ty != Some('d') {
                        return Err("bigint supports only the d format type".to_string());
                    }
                    match t.strip_prefix('-') {
                        Some(r) => (true, r.to_string()),
                        None => (false, t),
                    }
                }
                other => {
                    let f = spec_float(other).ok_or_else(|| {
                        format!(
                            "format type `{}` needs a number, got {}",
                            ty.unwrap(),
                            other.type_name()
                        )
                    })?;
                    if f.fract() != 0.0 || !f.is_finite() {
                        return Err(format!("format type `{}` needs a whole number, got {}", ty.unwrap(), f));
                    }
                    let m = f.abs() as u128;
                    let (radix, upper, prefix) = match ty {
                        Some('x') => (16, false, "0x"),
                        Some('X') => (16, true, "0X"),
                        Some('o') => (8, false, "0o"),
                        Some('b') => (2, false, "0b"),
                        _ => (10, false, ""),
                    };
                    let digits = radix_digits(m, radix, upper);
                    (f < 0.0, if alt { format!("{}{}", prefix, digits) } else { digits })
                }
            };
            (neg, mag, true)
        }
        Some('f') | Some('F') | Some('e') | Some('E') | Some('g') | Some('%') => {
            let f = spec_float(value).ok_or_else(|| {
                format!(
                    "format type `{}` needs a number, got {}",
                    ty.unwrap(),
                    value.type_name()
                )
            })?;
            let p = prec.unwrap_or(6);
            let neg = f.is_sign_negative() && f != 0.0;
            let a = f.abs();
            let s = match ty {
                Some('e') => sci(a, p, false),
                Some('E') => sci(a, p, true),
                Some('g') => format!("{}", a),
                Some('%') => format!("{:.*}%", p, a * 100.0),
                _ => format!("{:.*}", p, a),
            };
            (neg, s, true)
        }
        Some('s') | None => {
            if ty.is_none() {
                if let (Some(p), Some(f)) = (prec, spec_float(value)) {
                    if !matches!(value, Value::BigInt(_) | Value::Bool(_)) {
                        let neg = f < 0.0;
                        return Ok(pad_spec(
                            neg,
                            format!("{:.*}", p, f.abs()),
                            true,
                            fill,
                            align,
                            width,
                            sign,
                            thousands,
                        ));
                    }
                }
            }
            let mut s = crate::size_caps::display("", value).map_err(crate::size_caps::message)?;
            if let Some(p) = prec {
                s = s.chars().take(p).collect();
            }
            let numeric = ty.is_none() && matches!(value, Value::Number(_) | Value::Integer(_) | Value::BigInt(_));
            let (neg, body) = match (numeric, s.strip_prefix('-')) {
                (true, Some(r)) => (true, r.to_string()),
                _ => (false, s),
            };
            (neg, body, numeric)
        }
        Some(other) => return Err(format!("unknown format type `{}`", other)),
    };
    Ok(pad_spec(neg, body, numeric, fill, align, width, sign, thousands))
}

#[allow(clippy::too_many_arguments)]
fn pad_spec(
    neg: bool,
    mut body: String,
    numeric: bool,
    fill: char,
    align: Option<char>,
    width: usize,
    sign: char,
    thousands: bool,
) -> String {
    if thousands && numeric {
        let (int_part, rest) = match body.find(|ch: char| !ch.is_ascii_digit()) {
            Some(p) => body.split_at(p),
            None => (body.as_str(), ""),
        };
        body = format!("{}{}", group_thousands(int_part), rest);
    }
    let sign_text = if !numeric {
        ""
    } else if neg {
        "-"
    } else if sign == '+' {
        "+"
    } else if sign == ' ' {
        " "
    } else {
        ""
    };
    let len = sign_text.chars().count() + body.chars().count();
    if len >= width {
        return format!("{}{}", sign_text, body);
    }
    let pad = width - len;
    let fillers = |n: usize| std::iter::repeat_n(fill, n).collect::<String>();
    match align.unwrap_or(if numeric { '>' } else { '<' }) {
        '<' => format!("{}{}{}", sign_text, body, fillers(pad)),
        '^' => format!("{}{}{}{}", fillers(pad / 2), sign_text, body, fillers(pad - pad / 2)),
        '=' => format!("{}{}{}", sign_text, fillers(pad), body),
        _ => format!("{}{}{}", fillers(pad), sign_text, body),
    }
}

/// `"..." % args` (printf style): `%d %i %s %f %e %x %X %o %c %%` with flags `- + 0 space #`, a width and
/// a precision. `args` is a list of values, or a single value.
pub fn percent_format(fmt: &str, args: &Value) -> Result<String, String> {
    let list: Vec<Value> = match args {
        Value::Array(a) => a.to_vec(),
        other => vec![other.clone()],
    };
    let chars: Vec<char> = fmt.chars().collect();
    let (mut out, mut next, mut i) = (String::new(), 0usize, 0usize);
    while i < chars.len() {
        if chars[i] != '%' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        i += 1;
        if chars.get(i) == Some(&'%') {
            out.push('%');
            i += 1;
            continue;
        }
        let (mut left, mut zero, mut plus, mut space, mut alt) = (false, false, false, false, false);
        while let Some(&f) = chars.get(i) {
            match f {
                '-' => left = true,
                '0' => zero = true,
                '+' => plus = true,
                ' ' => space = true,
                '#' => alt = true,
                _ => break,
            }
            i += 1;
        }
        let mut width = String::new();
        while let Some(&d) = chars.get(i).filter(|d| d.is_ascii_digit()) {
            width.push(d);
            i += 1;
        }
        let mut prec = String::new();
        if chars.get(i) == Some(&'.') {
            i += 1;
            prec.push('.');
            while let Some(&d) = chars.get(i).filter(|d| d.is_ascii_digit()) {
                prec.push(d);
                i += 1;
            }
            if prec == "." {
                prec.push('0');
            }
        }
        let Some(&ty) = chars.get(i) else {
            return Err("incomplete format: a `%` at the end of the string".to_string());
        };
        i += 1;
        let Some(value) = list.get(next) else {
            return Err("not enough arguments for the % format string".to_string());
        };
        next += 1;
        let spec_ty = match ty {
            'd' | 'i' | 'u' => "d",
            's' => "s",
            'f' | 'F' => "f",
            'e' => "e",
            'E' => "E",
            'g' | 'G' => "g",
            'x' => "x",
            'X' => "X",
            'o' => "o",
            'c' => "c",
            other => return Err(format!("unsupported % format character `{}`", other)),
        };
        if spec_ty == "c" {
            let ch = match value {
                Value::Str(s) if s.chars().count() == 1 => s.clone(),
                Value::Str(_) => return Err("%c needs a single character or a number".to_string()),
                other => {
                    let n = spec_float(other).ok_or("%c needs a single character or a number")?;
                    (char::from_u32(n as u32)
                        .ok_or("%c: not a valid character code")?
                        .to_string())
                    .into()
                }
            };
            out.push_str(&format_spec(
                &Value::Str(ch),
                &format!("{}{}", if left { "<" } else { ">" }, width),
            )?);
            continue;
        }
        let mut spec = String::new();
        if left {
            spec.push('<');
        } else if spec_ty == "s" {
            spec.push('>'); // %6s right-aligns text (format()'s default for text is left)
        }
        if plus {
            spec.push('+');
        } else if space {
            spec.push(' ');
        }
        if alt && matches!(spec_ty, "x" | "X" | "o") {
            spec.push('#');
        }
        if zero && !left {
            spec.push('0');
        }
        spec.push_str(&width);
        // a precision on %d/%x/%o is a minimum digit count in C; not supported, so reject it clearly
        if matches!(spec_ty, "d" | "x" | "X" | "o") && !prec.is_empty() {
            return Err("a precision is not supported with %d, %x or %o".to_string());
        }
        spec.push_str(&prec);
        spec.push_str(spec_ty);
        // %d of a float truncates like Python; %s of anything is its text
        let shown;
        let arg: &Value = if spec_ty == "d" {
            match value {
                Value::Number(n) if n.is_finite() => {
                    shown = Value::Number(n.trunc());
                    &shown
                }
                v => v,
            }
        } else {
            value
        };
        out.push_str(&format_spec(arg, &spec)?);
    }
    if next < list.len() {
        return Err("not all arguments were converted during % formatting".to_string());
    }
    Ok(out)
}

/// Dispatch a builtin implemented in this module. `None` means "not mine".
pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, VmError>> {
    Some(match name {
        // hex(255) is "0xff", bin(5) is "0b101", oct(8) is "0o10"; negative numbers get a leading "-"
        "hex" | "bin" | "oct" => (|| {
            let a = arity(name, args, 1, 1)?;
            let (radix, prefix) = match name {
                "hex" => (16, "0x"),
                "bin" => (2, "0b"),
                _ => (8, "0o"),
            };
            let n = match &a[0] {
                Value::BigInt(_) => return err(format!("{}() does not take a bigint", name)),
                other => num(other, name)?,
            };
            if n.fract() != 0.0 || !n.is_finite() || n.abs() >= 3.4e38 {
                return err(format!("{}() expects a whole number, got {}", name, n));
            }
            Ok(Value::Str(
                format!(
                    "{}{}{}",
                    if n < 0.0 { "-" } else { "" },
                    prefix,
                    radix_digits(n.abs() as u128, radix, false)
                )
                .into(),
            ))
        })(),
        // dict_merge(a, b, ...): a new dict with the keys of every argument; a later argument wins a repeated key.
        // `{...a, "k": 1}` is compiled to this.
        "dict_merge" => (|| {
            let mut order: Vec<String> = Vec::new();
            let mut at: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
            let mut vals: Vec<Value> = Vec::new();
            for a in args {
                let Value::Dict(d) = a else {
                    return err(format!("dict_merge() and `{{...x}}` need dicts, got {}", a.type_name()));
                };
                for k in d.keys() {
                    let v = d.get(&k).unwrap_or(Value::Null);
                    match at.get(&k) {
                        Some(&i) => vals[i] = v,
                        None => {
                            at.insert(k.clone(), vals.len());
                            order.push(k);
                            vals.push(v);
                        }
                    }
                }
            }
            Ok(Value::Dict(SharedDict::from_pairs(
                order.into_iter().zip(vals).collect(),
            )))
        })(),
        // uuid(): a random (version 4) UUID such as "3f2b8c1e-9a4d-4e0b-8c53-1d2f7a9b6e04"
        "uuid" => (|| {
            arity("uuid", args, 0, 0)?;
            // 16 bytes from the operating system's cryptographic generator
            let mut bytes = [0u8; 16];
            crate::os_random::fill(&mut bytes).map_err(|e| VmError::runtime_error(format!("uuid(): {}", e)))?;
            bytes[6] = (bytes[6] & 0x0f) | 0x40;
            bytes[8] = (bytes[8] & 0x3f) | 0x80;
            let hex: String = bytes.iter().map(|b| format!("{:02x}", b)).collect();
            Ok(Value::Str(
                format!(
                    "{}-{}-{}-{}-{}",
                    &hex[0..8],
                    &hex[8..12],
                    &hex[12..16],
                    &hex[16..20],
                    &hex[20..32]
                )
                .into(),
            ))
        })(),
        // ---- characters and strings ----
        "ord" => (|| {
            let a = arity("ord", args, 1, 1)?;
            let s = string(&a[0], "ord")?;
            match s.chars().next() {
                Some(c) => Ok(Value::Number(c as u32 as f64)),
                None => err("ord() of an empty string"),
            }
        })(),
        "chr" => (|| {
            let a = arity("chr", args, 1, 1)?;
            let n = int(&a[0], "chr")?;
            match u32::try_from(n).ok().and_then(char::from_u32) {
                Some(c) => Ok(Value::Str(c.into())),
                None => err(format!("chr() of {} is not a valid character", n)),
            }
        })(),
        "pad_left" | "pad_right" => (|| {
            let a = arity(name, args, 2, 3)?;
            let s = string(&a[0], name)?;
            let width = int(&a[1], name)?.max(0) as usize;
            crate::vm::check_string_size(width)?;
            let fill = match a.get(2) {
                Some(Value::Str(f)) if f.chars().count() == 1 => f.chars().next().unwrap(),
                None => ' ',
                _ => return err(format!("{}() fill must be a single character", name)),
            };
            let len = char_len(s);
            let pad: String = std::iter::repeat_n(fill, width.saturating_sub(len)).collect();
            Ok(Value::Str(if name == "pad_left" {
                format!("{}{}", pad, s).into()
            } else {
                format!("{}{}", s, pad).into()
            }))
        })(),
        "repeat" => (|| {
            let a = arity("repeat", args, 2, 2)?;
            let s = string(&a[0], "repeat")?;
            let n = int(&a[1], "repeat")?;
            if n < 0 || (n as u128) * (s.len() as u128) > 1 << 28 {
                return err("repeat() count out of range");
            }
            Ok(Value::Str(s.repeat(n as usize).into()))
        })(),
        "strip" | "lstrip" | "rstrip" => (|| {
            let a = arity(name, args, 1, 1)?;
            let s = string(&a[0], name)?;
            Ok(Value::Str(
                (match name {
                    "strip" => s.trim(),
                    "lstrip" => s.trim_start(),
                    _ => s.trim_end(),
                }
                .to_string())
                .into(),
            ))
        })(),
        "startsWith" | "endsWith" => (|| {
            let a = arity(name, args, 2, 2)?;
            let (s, p) = (string(&a[0], name)?, string(&a[1], name)?);
            Ok(Value::Bool(if name == "startsWith" {
                s.starts_with(p)
            } else {
                s.ends_with(p)
            }))
        })(),
        "base64_encode" => (|| {
            let a = arity("base64_encode", args, 1, 1)?;
            let data = bytes_of(&a[0], "base64_encode")?;
            crate::size_caps::check_string("base64_encode()", data.len().div_ceil(3).saturating_mul(4))?;
            Ok(Value::Str(base64_encode(&data).into()))
        })(),
        "base64_decode" => (|| {
            let a = arity("base64_decode", args, 1, 1)?;
            let bytes = base64_decode(string(&a[0], "base64_decode")?).map_err(VmError::runtime_error)?;
            Ok(match String::from_utf8(bytes) {
                Ok(s) => Value::Str(s.into()),
                Err(e) => Value::Bytes(e.into_bytes()),
            })
        })(),
        "hmac_sha256" => (|| {
            let a = arity("hmac_sha256", args, 2, 2)?;
            let mac = hmac_sha256(&bytes_of(&a[0], "hmac_sha256")?, &bytes_of(&a[1], "hmac_sha256")?);
            Ok(Value::Str(mac.iter().map(|b| format!("{:02x}", b)).collect()))
        })(),

        // ---- conversions ----
        "float" => (|| {
            let a = arity("float", args, 1, 1)?;
            match &a[0] {
                Value::Number(n) => Ok(Value::Number(*n)),
                Value::Integer(i) => Ok(Value::Number(*i as f64)),
                Value::Bool(b) => Ok(Value::Number(if *b { 1.0 } else { 0.0 })),
                Value::Str(s) => match s.trim().parse::<f64>() {
                    Ok(n) => Ok(Value::Number(n)),
                    Err(_) => err(format!("float(): cannot convert \"{}\" to a number", s)),
                },
                other => err(format!("float() cannot convert {}", other.type_name())),
            }
        })(),
        "bool" => (|| {
            let a = arity("bool", args, 1, 1)?;
            Ok(Value::Bool(truthy(&a[0])))
        })(),

        // ---- math ----
        "log" => (|| {
            let a = arity("log", args, 1, 2)?;
            let x = num(&a[0], "log")?;
            Ok(Value::Number(match a.get(1) {
                Some(b) => x.ln() / num(b, "log")?.ln(),
                None => x.ln(),
            }))
        })(),
        "log2" | "log10" | "exp" | "cbrt" | "trunc" | "sign" => (|| {
            let a = arity(name, args, 1, 1)?;
            let x = num(&a[0], name)?;
            Ok(Value::Number(match name {
                "log2" => x.log2(),
                "log10" => x.log10(),
                "exp" => x.exp(),
                "cbrt" => x.cbrt(),
                "trunc" => x.trunc(),
                _ => {
                    if x > 0.0 {
                        1.0
                    } else if x < 0.0 {
                        -1.0
                    } else {
                        0.0
                    }
                }
            }))
        })(),
        "atan2" | "hypot" => (|| {
            let a = arity(name, args, 2, 2)?;
            let (y, x) = (num(&a[0], name)?, num(&a[1], name)?);
            Ok(Value::Number(if name == "atan2" { y.atan2(x) } else { y.hypot(x) }))
        })(),
        "asin" | "acos" | "atan" | "sinh" | "cosh" | "tanh" | "degrees" | "radians" => (|| {
            let a = arity(name, args, 1, 1)?;
            let x = num(&a[0], name)?;
            Ok(Value::Number(match name {
                "asin" => x.asin(),
                "acos" => x.acos(),
                "atan" => x.atan(),
                "sinh" => x.sinh(),
                "cosh" => x.cosh(),
                "tanh" => x.tanh(),
                "degrees" => x.to_degrees(),
                _ => x.to_radians(),
            }))
        })(),
        "gcd" | "lcm" => (|| {
            let a = arity(name, args, 2, 2)?;
            let (x, y) = (int(&a[0], name)?, int(&a[1], name)?);
            if name == "gcd" {
                Ok(Value::Number(gcd(x, y) as f64))
            } else if x == 0 || y == 0 {
                Ok(Value::Number(0.0))
            } else {
                match (x / gcd(x, y)).checked_mul(y) {
                    Some(l) => Ok(Value::Number(l.abs() as f64)),
                    None => err("lcm() overflow"),
                }
            }
        })(),

        // ---- statistics ----
        "mean" | "median" | "variance" | "stdev" | "pvariance" | "pstdev" => (|| {
            let a = arity(name, args, 1, 1)?;
            let xs = numbers(&a[0], name)?;
            if xs.is_empty() {
                return err(format!("{}() of an empty array", name));
            }
            let n = xs.len() as f64;
            let mean = xs.iter().sum::<f64>() / n;
            let ss = xs.iter().map(|x| (x - mean).powi(2)).sum::<f64>();
            let sample = |label: &str| -> Result<f64, VmError> {
                if xs.len() < 2 {
                    err(format!("{}() needs at least two values", label))
                } else {
                    Ok(ss / (n - 1.0))
                }
            };
            Ok(Value::Number(match name {
                "mean" => mean,
                "median" => {
                    let mut s = xs.clone();
                    s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                    let m = s.len() / 2;
                    if s.len() % 2 == 1 {
                        s[m]
                    } else {
                        (s[m - 1] + s[m]) / 2.0
                    }
                }
                "variance" => sample("variance")?,
                "stdev" => sample("stdev")?.sqrt(),
                "pvariance" => ss / n,
                _ => (ss / n).sqrt(),
            }))
        })(),

        // ---- environment and process ----
        "env" => (|| {
            crate::security::require_process_spawn()?;
            let a = arity("env", args, 1, 2)?;
            let key = string(&a[0], "env")?;
            match std::env::var(key) {
                Ok(v) => Ok(Value::Str(v.into())),
                Err(_) => Ok(a.get(1).cloned().unwrap_or(Value::Null)),
            }
        })(),
        "args" => (|| {
            crate::security::require_process_spawn()?;
            arity("args", args, 0, 0)?;
            // arguments after the script path (flags such as --run are not the program's own)
            let all: Vec<String> = std::env::args().collect();
            let script_at = all.iter().position(|a| a.ends_with(".killer") || a.ends_with(".kl"));
            let rest: Vec<Value> = match script_at {
                Some(i) => all[i + 1..]
                    .iter()
                    .filter(|a| a.as_str() != "--run")
                    .map(|a| Value::Str(a.clone().into()))
                    .collect(),
                None => Vec::new(),
            };
            Ok(Value::from(rest))
        })(),
        "exit" => (|| {
            let a = arity("exit", args, 0, 1)?;
            let code = match a.first() {
                Some(v) => int(v, "exit")? as i32,
                None => 0,
            };
            use std::io::Write;
            let _ = std::io::stdout().flush();
            std::process::exit(code)
        })(),
        "sleep" => (|| {
            let a = arity("sleep", args, 1, 1)?;
            let seconds = num(&a[0], "sleep")?;
            if !(0.0..=3600.0).contains(&seconds) {
                return err("sleep() seconds must be between 0 and 3600");
            }
            std::thread::sleep(std::time::Duration::from_secs_f64(seconds));
            Ok(Value::Null)
        })(),
        "assert" => (|| {
            let a = arity("assert", args, 1, 2)?;
            if truthy(&a[0]) {
                Ok(Value::Null)
            } else {
                match a.get(1) {
                    Some(m) => err(format!("assertion failed: {}", m)),
                    None => err("assertion failed"),
                }
            }
        })(),

        // ---- collections ----
        "set" => (|| {
            let a = arity("set", args, 0, 1)?;
            match a.first() {
                None => set_from(&[]),
                Some(Value::Array(arr)) => set_from(&arr.to_vec()),
                Some(Value::Str(s)) => set_from(&s.chars().map(|c| Value::Str(c.into())).collect::<Vec<_>>()),
                Some(other) => err(format!("set() expects an array or string, got {}", other.type_name())),
            }
        })(),
        "dict_from_pairs" => (|| {
            let a = arity("dict_from_pairs", args, 1, 1)?;
            let Value::Array(pairs) = &a[0] else {
                return err("dict_from_pairs() expects an array of [key, value] pairs");
            };
            let mut map = std::collections::HashMap::new();
            for pair in pairs.to_vec() {
                match &pair {
                    Value::Array(kv) if kv.len() == 2 => {
                        let items = kv.to_vec();
                        map.insert(format!("{}", items[0]), items[1].clone());
                    }
                    other => return err(format!("dict_from_pairs() items must be [key, value], got {}", other)),
                }
            }
            Ok(Value::Dict(crate::value::SharedDict::new(map)))
        })(),
        "mutex_new" | "mutex_get" | "mutex_set" | "mutex_add" | "mutex_free" => mutex_call(name, args),
        "delete" => (|| {
            let a = arity("delete", args, 2, 2)?;
            match (&a[0], &a[1]) {
                (Value::Dict(d), Value::Str(k)) => Ok(d.remove(k).unwrap_or(Value::Null)),
                // number and bool keys are stored under their printed form (`d[5] = x` -> "5")
                (Value::Dict(d), k @ (Value::Number(_) | Value::Integer(_) | Value::Bool(_))) => {
                    Ok(d.remove(&format!("{}", k)).unwrap_or(Value::Null))
                }
                (Value::Array(arr), idx) => {
                    let i = int(idx, "delete")?;
                    let len = arr.len() as i64;
                    let i = if i < 0 { i + len } else { i };
                    if i < 0 || i >= len {
                        return err(format!("delete() index {} out of range", i));
                    }
                    Ok(arr
                        .drain_range(i as usize, i as usize + 1)
                        .into_iter()
                        .next()
                        .unwrap_or(Value::Null))
                }
                _ => err("delete() expects (dict, key) or (array, index)"),
            }
        })(),
        "insert" => (|| {
            let a = arity("insert", args, 3, 3)?;
            match &a[0] {
                Value::Array(arr) => {
                    let i = int(&a[1], "insert")?;
                    let len = arr.len() as i64;
                    let i = if i < 0 { (i + len).max(0) } else { i.min(len) };
                    arr.insert(i as usize, a[2].clone());
                    Ok(Value::Array(arr.clone()))
                }
                _ => err("insert() expects (array, index, value)"),
            }
        })(),
        // format("{} is {:>8.2f}", name, x): `{}` next argument, `{N}` argument N, then a Python-style
        // spec after the colon (see `format_spec`), `{{` / `}}` literal braces
        "format" => (|| {
            if args.is_empty() {
                return err("format() expects a format string");
            }
            let fmt = string(&args[0], "format")?;
            let rest = &args[1..];
            let mut out = String::new();
            let mut next = 0usize;
            let chars: Vec<char> = fmt.chars().collect();
            let mut i = 0;
            while i < chars.len() {
                let c = chars[i];
                if c == '{' && chars.get(i + 1) == Some(&'{') {
                    out.push('{');
                    i += 2;
                } else if c == '}' && chars.get(i + 1) == Some(&'}') {
                    out.push('}');
                    i += 2;
                } else if c == '{' {
                    let Some(close) = chars[i..].iter().position(|x| *x == '}') else {
                        return err("format(): unclosed `{` in the format string");
                    };
                    let spec: String = chars[i + 1..i + close].iter().collect();
                    let (which, style) = match spec.split_once(':') {
                        Some((w, st)) => (w, st),
                        None => (spec.as_str(), ""),
                    };
                    let index = if which.is_empty() {
                        next += 1;
                        next - 1
                    } else {
                        match which.parse::<usize>() {
                            Ok(n) => n,
                            Err(_) => return err(format!("format(): bad placeholder `{{{}}}`", spec)),
                        }
                    };
                    let Some(value) = rest.get(index) else {
                        return err(format!("format(): placeholder {} has no argument", index));
                    };
                    let text =
                        format_spec(value, style).map_err(|e| VmError::runtime_error(format!("format(): {}", e)))?;
                    crate::size_caps::check_string("format()", out.len().saturating_add(text.len()))?;
                    out.push_str(&text);
                    i += close + 1;
                } else {
                    out.push(c);
                    i += 1;
                }
            }
            Ok(Value::Str(out.into()))
        })(),
        // substr(s, start, len): characters, a negative start counts from the end
        "substr" => (|| {
            let a = arity("substr", args, 2, 3)?;
            let s: Vec<char> = string(&a[0], "substr")?.chars().collect();
            let n = s.len() as i64;
            let mut start = int(&a[1], "substr")?;
            if start < 0 {
                start = (n + start).max(0);
            }
            let start = start.min(n);
            let len = match a.get(2) {
                Some(v) => int(v, "substr")?.max(0),
                None => n - start,
            };
            let end = (start + len).min(n);
            Ok(Value::Str(s[start as usize..end as usize].iter().collect()))
        })(),
        // time_now(): seconds since the Unix epoch, with fractions
        "time_now" => (|| {
            arity("time_now", args, 0, 0)?;
            let d = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            Ok(Value::Number(d))
        })(),
        "to_float" => return call("float", args),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(x: f64) -> Value {
        Value::Number(x)
    }
    fn s(x: &str) -> Value {
        Value::Str(x.to_string().into())
    }
    fn run(name: &str, args: &[Value]) -> Value {
        call(name, args).expect("known builtin").expect("ok")
    }

    #[test]
    fn character_functions() {
        assert_eq!(run("ord", &[s("a")]), n(97.0));
        assert_eq!(run("ord", &[s("é")]), n(233.0));
        assert_eq!(run("chr", &[n(98.0)]), s("b"));
        assert_eq!(run("chr", &[n(8364.0)]), s("€"));
        assert!(call("chr", &[n(-1.0)]).unwrap().is_err());
        assert!(call("ord", &[s("")]).unwrap().is_err());
    }

    #[test]
    fn padding_counts_characters() {
        assert_eq!(run("pad_left", &[s("7"), n(3.0), s("0")]), s("007"));
        assert_eq!(run("pad_right", &[s("ab"), n(4.0)]), s("ab  "));
        assert_eq!(run("pad_left", &[s("héllo"), n(7.0), s("*")]), s("**héllo"));
        assert_eq!(run("pad_left", &[s("toolong"), n(3.0)]), s("toolong"));
    }

    #[test]
    fn conversions() {
        assert_eq!(run("float", &[s("2.5")]), n(2.5));
        assert_eq!(run("float", &[Value::Bool(true)]), n(1.0));
        assert!(call("float", &[s("x")]).unwrap().is_err());
        assert_eq!(run("bool", &[n(0.0)]), Value::Bool(false));
        assert_eq!(run("bool", &[s("")]), Value::Bool(false));
        assert_eq!(run("bool", &[s("0")]), Value::Bool(true));
        assert_eq!(run("bool", &[Value::Null]), Value::Bool(false));
    }

    #[test]
    fn math_functions() {
        assert_eq!(run("gcd", &[n(12.0), n(18.0)]), n(6.0));
        assert_eq!(run("gcd", &[n(-12.0), n(18.0)]), n(6.0));
        assert_eq!(run("gcd", &[n(0.0), n(5.0)]), n(5.0));
        assert_eq!(run("lcm", &[n(4.0), n(6.0)]), n(12.0));
        assert_eq!(run("lcm", &[n(0.0), n(6.0)]), n(0.0));
        assert!(call("gcd", &[n(1.5), n(2.0)]).unwrap().is_err());
        assert_eq!(run("log", &[n(1.0)]), n(0.0));
        assert_eq!(run("log", &[n(8.0), n(2.0)]), n(3.0));
        assert_eq!(run("log10", &[n(1000.0)]), n(3.0));
        assert_eq!(run("exp", &[n(0.0)]), n(1.0));
        assert_eq!(run("sign", &[n(-4.0)]), n(-1.0));
    }

    #[test]
    fn statistics_match_known_values() {
        let xs = Value::from(vec![n(2.0), n(4.0), n(4.0), n(4.0), n(5.0), n(5.0), n(7.0), n(9.0)]);
        assert_eq!(run("mean", std::slice::from_ref(&xs)), n(5.0));
        assert_eq!(run("median", std::slice::from_ref(&xs)), n(4.5));
        assert_eq!(run("pstdev", std::slice::from_ref(&xs)), n(2.0));
        assert_eq!(run("pvariance", std::slice::from_ref(&xs)), n(4.0));
        match run("stdev", &[xs]) {
            Value::Number(v) => assert!((v - 2.138089935299395).abs() < 1e-12),
            other => panic!("{:?}", other),
        }
        assert!(call("mean", &[Value::from(Vec::new())]).unwrap().is_err());
        assert!(call("stdev", &[Value::from(vec![n(1.0)])]).unwrap().is_err());
    }

    #[test]
    fn base64_round_trips_and_matches_rfc4648() {
        for (plain, enc) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(run("base64_encode", &[s(plain)]), s(enc));
            assert_eq!(run("base64_decode", &[s(enc)]), s(plain));
        }
        assert!(call("base64_decode", &[s("@@@@")]).unwrap().is_err());
    }

    #[test]
    fn hmac_sha256_matches_rfc4231() {
        // RFC 4231 test case 2
        let mac = run("hmac_sha256", &[s("Jefe"), s("what do ya want for nothing?")]);
        assert_eq!(
            mac,
            s("5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843")
        );
    }

    #[test]
    fn slice_bounds_follow_python_rules() {
        let b = |a: Value, e: Value, len| slice_bounds(&a, &e, len).unwrap();
        assert_eq!(b(n(1.0), n(3.0), 5), (1, 3));
        assert_eq!(b(Value::Null, n(2.0), 5), (0, 2));
        assert_eq!(b(n(2.0), Value::Null, 5), (2, 5));
        assert_eq!(b(n(-2.0), Value::Null, 5), (3, 5));
        assert_eq!(b(n(0.0), n(-1.0), 5), (0, 4));
        assert_eq!(b(n(-99.0), n(99.0), 5), (0, 5));
        assert_eq!(b(n(4.0), n(2.0), 5), (4, 2)); // empty: start > end is handled by the caller
    }

    #[test]
    fn sets_and_collection_editing() {
        let st = run("set", &[Value::from(vec![n(1.0), n(2.0), n(2.0), n(3.0)])]);
        match st {
            Value::Set(inner) => assert_eq!(inner.len(), 3),
            other => panic!("{:?}", other),
        }
        let arr = Value::from(vec![n(10.0), n(20.0), n(30.0)]);
        assert_eq!(run("delete", &[arr.clone(), n(-1.0)]), n(30.0));
        run("insert", &[arr.clone(), n(0.0), n(5.0)]);
        assert_eq!(format!("{}", arr), "[5, 10, 20]");
        assert!(call("delete", &[arr, n(9.0)]).unwrap().is_err());
    }

    #[test]
    fn char_helpers_handle_non_ascii() {
        assert_eq!(char_len("héllo"), 5);
        assert_eq!(char_len("hello"), 5);
        assert_eq!(char_at("héllo", 1), Some("é".to_string()));
        assert_eq!(char_at("hello", 9), None);
    }

    #[test]
    fn mutex_cells_hold_plain_data_and_add_atomically() {
        let m = run("mutex_new", &[n(1.0)]);
        assert_eq!(run("mutex_get", std::slice::from_ref(&m)), n(1.0));
        assert_eq!(run("mutex_add", &[m.clone(), n(4.0)]), n(5.0));
        run("mutex_set", &[m.clone(), Value::from(vec![n(1.0), s("x")])]);
        assert_eq!(format!("{}", run("mutex_get", std::slice::from_ref(&m))), "[1, x]");
        assert_eq!(run("mutex_free", std::slice::from_ref(&m)), Value::Bool(true));
        assert!(call("mutex_get", &[m]).unwrap().is_err());
        // many threads incrementing one counter never lose an update
        let counter = run("mutex_new", &[n(0.0)]);
        let id = match counter {
            Value::Number(x) => x,
            _ => unreachable!(),
        };
        let handles: Vec<_> = (0..8)
            .map(|_| {
                std::thread::spawn(move || {
                    for _ in 0..500 {
                        call("mutex_add", &[Value::Number(id), Value::Number(1.0)])
                            .unwrap()
                            .unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(run("mutex_get", &[Value::Number(id)]), n(4000.0));
    }

    #[test]
    fn unknown_names_fall_through() {
        assert!(call("definitely_not_mine", &[]).is_none());
    }
}
