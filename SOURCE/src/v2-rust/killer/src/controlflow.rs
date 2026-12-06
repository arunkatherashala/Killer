//! Lowers statement forms that have no bytecode of their own into the core `if` / `while` / `for`
//! the compiler already knows. Runs on brace-style source text, before the lambda pass (so that
//! the `=>` of `match` arms is never mistaken for an arrow function).
//!
//! ```text
//! match x { 1 => a()  2 | 3 => b()  n if n > 9 => c(n)  _ => d() }
//!     __m_0 = x ; if __m_0 == 1 { a() } else if (__m_0 == 2) || (__m_0 == 3) { b() } else if ... else { d() }
//! switch x { case 1: a()  case 2, 3: b()  default: d() }          (no fallthrough)
//! do { body } while cond          while true { <skip the test on the first pass> body }
//! for (i = 0; i < n; i++) { body } init ; while true { <step except on the first pass> if !cond break ; body }
//! for a, b in pairs { body }      for __it_0 in pairs { a = __it_0[0] ; b = __it_0[1] ; body }
//! enum Color { RED, GREEN = 5 }  Color = {"RED": 0, "GREEN": 5}    (read as Color.RED)
//! {a, b: c} = expr                __ds = expr ; a = __ds["a"] ; c = __ds["b"]
//! abstract fn area()              fn area() { throw ... }   (also: interface I { fn m() }, class C implements I)
//! get name() { body }            fn __get_name() { body }      (property getter; `set name(v)` is `__set_name`)
//! with expr as name { body }      __w = expr ; name = __w.__enter__() ; try { body } catch ... finally { __w.__exit__(err) }
//! ```
//! `continue` keeps working in `do`/`for(;;)` because the test/step sit at the top of the loop.
//! Strings and comments are never touched.

use crate::lambda::mask;
use std::collections::HashMap;

/// A byte of an identifier. Bytes of a multi-byte UTF-8 character (every one is >= 0x80) count, so names such as
/// `naïve` or `π` are one word; strings and comments are masked before any scanning.
fn is_word(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80
}

pub(crate) fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_alphabetic() || c == '_' => chars.all(|c| c.is_alphanumeric() || c == '_'),
        _ => false,
    }
}

/// Index of the bracket matching the opener at `open` (masked text).
fn matching(m: &[u8], open: usize) -> Option<usize> {
    let (o, c) = match m[open] {
        b'(' => (b'(', b')'),
        b'[' => (b'[', b']'),
        b'{' => (b'{', b'}'),
        _ => return None,
    };
    let mut depth = 0i32;
    for (i, &ch) in m.iter().enumerate().skip(open) {
        if ch == o {
            depth += 1;
        } else if ch == c {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

/// Positions of `target` at bracket depth 0 within `m[from..to]`.
fn top_level_positions(m: &[u8], from: usize, to: usize, target: u8) -> Vec<usize> {
    let mut depth = 0i32;
    let mut out = Vec::new();
    for i in from..to {
        match m[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            c if c == target && depth == 0 => out.push(i),
            _ => {}
        }
    }
    out
}

/// True when the statement starting at `pos` really is at the start of a statement.
fn at_statement_start(m: &[u8], pos: usize) -> bool {
    let mut i = pos;
    while i > 0 && (m[i - 1] == b' ' || m[i - 1] == b'\t') {
        i -= 1;
    }
    i == 0 || matches!(m[i - 1], b'\n' | b';' | b'{' | b'}')
}

fn keyword_at(m: &[u8], pos: usize, kw: &str) -> bool {
    let k = kw.as_bytes();
    m.len() > pos + k.len()
        && &m[pos..pos + k.len()] == k
        && !is_word(m[pos + k.len()])
        && (pos == 0 || !is_word(m[pos - 1]))
}

fn indent_of(src: &str, pos: usize) -> String {
    let line_start = src[..pos].rfind('\n').map_or(0, |p| p + 1);
    src[line_start..pos]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect()
}

/// The `{` that opens the block whose header starts at `from`: the first top-level `{`.
/// True when the `{` at `open` starts a dict literal (it follows an operator, `(`, `[`, `,` or
/// `in`/`of`/`and`/`or`/`not`) instead of a block: `for k, v in {"a": 1} {`.
fn brace_is_literal(m: &[u8], from: usize, open: usize) -> bool {
    let mut j = open;
    while j > from && matches!(m[j - 1], b' ' | b'\t') {
        j -= 1;
    }
    if j == from {
        return false;
    }
    let last = m[j - 1];
    // `i++ {` / `i-- {` end a header, they are not binary operators
    if (last == b'+' || last == b'-') && j - 1 > from && m[j - 2] == last {
        return false;
    }
    if b",=([:+-*/%<>!&|?".contains(&last) {
        return true;
    }
    let end = j;
    while j > from && (m[j - 1].is_ascii_alphanumeric() || m[j - 1] == b'_') {
        j -= 1;
    }
    let word = &m[j..end];
    let boundary = j == from || matches!(m[j - 1], b' ' | b'\t');
    boundary && matches!(word, b"in" | b"of" | b"and" | b"or" | b"not" | b"return")
}

fn find_block_open(m: &[u8], from: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut i = from;
    while i < m.len() {
        if m[i] == b'{' && depth == 0 && brace_is_literal(m, from, i) {
            if let Some(close) = matching(m, i) {
                i = close + 1;
                continue;
            }
        }
        match m[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            b'{' if depth == 0 => return Some(i),
            b'\n' if depth == 0 => {
                // the brace may sit on the next line
                let mut j = i + 1;
                while j < m.len() && (m[j] == b' ' || m[j] == b'\t' || m[j] == b'\r' || m[j] == b'\n') {
                    j += 1;
                }
                return if j < m.len() && m[j] == b'{' { Some(j) } else { None };
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// `(a + b)` -> `a + b` only when the parentheses enclose the whole text.
fn strip_outer_parens(s: &str) -> &str {
    let m = mask(s);
    if s.starts_with('(') && matching(&m, 0) == Some(s.len() - 1) {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

struct Counter(usize);
impl Counter {
    fn next(&mut self) -> usize {
        self.0 += 1;
        self.0 - 1
    }
}

/// Lower every supported construct in `src`. Returns `src` unchanged when there are none.
pub fn lower(src: &str) -> String {
    lower_mapped(src).0
}

/// Like [`lower`], also returning for every output line the index of the input line it came from.
pub fn lower_mapped(src: &str) -> (String, Vec<usize>) {
    match expand_macros(src) {
        Some((text, macro_map)) => {
            let (out, map) = lower_after_macros(&text);
            let composed = map.iter().map(|&l| macro_map.get(l).copied().unwrap_or(0)).collect();
            (out, composed)
        }
        None => lower_after_macros(src),
    }
}

fn lower_after_macros(src: &str) -> (String, Vec<usize>) {
    match lower_labeled_do_whiles(src) {
        Some((pre, pre_map)) => {
            let (out, map) = lower_mapped_inner(&pre);
            let composed = map.iter().map(|&l| pre_map.get(l).copied().unwrap_or(0)).collect();
            (out, composed)
        }
        None => lower_mapped_inner(src),
    }
}

/// `label: do { ... } while cond` becomes `label: while true { ... }` (with the do-while flag), so the label pass
/// sees an ordinary loop. `None` when there is no labeled `do`.
fn lower_labeled_do_whiles(src: &str) -> Option<(String, Vec<usize>)> {
    if !crate::linemask::has(src, "do") {
        return None;
    }
    let m = mask(src);
    let mut counter = Counter(1_000_000);
    let mut out = crate::sourcemap::Rewriter::new(src);
    let mut copied = 0usize;
    let mut i = 0usize;
    let mut changed = false;
    while i < m.len() {
        if (m[i].is_ascii_alphabetic() || m[i] == b'_') && (i == 0 || !is_word(m[i - 1])) && at_statement_start(&m, i) {
            let mut j = i;
            while j < m.len() && is_word(m[j]) {
                j += 1;
            }
            let k0 = skip_blanks(&m, j);
            if k0 < m.len() && m[k0] == b':' && m.get(k0 + 1) != Some(&b':') && src.is_char_boundary(j) {
                let k = skip_blanks(&m, k0 + 1);
                if keyword_at(&m, k, "do") {
                    if let Some((lowered, end)) = lower_do_while(src, &m, k, &mut counter) {
                        let label = &src[i..j];
                        let lowered = lowered.replacen("while true {", &format!("{label}: while true {{"), 1);
                        out.copy(copied, i);
                        out.replace(i, end, &lowered);
                        copied = end;
                        i = end;
                        changed = true;
                        continue;
                    }
                }
            }
            i = j;
            continue;
        }
        i += 1;
    }
    if !changed {
        return None;
    }
    out.copy(copied, src.len());
    Some(out.finish())
}

fn lower_mapped_inner(src: &str) -> (String, Vec<usize>) {
    let probe = mask(src);
    let text = String::from_utf8_lossy(&probe).to_string();
    let mut counter = Counter(0);
    // labeled loops first: they only rewrite loop headers, jumps and the line after an inner loop
    let labeled = if crate::linemask::has_any(&text, &["for", "while"]) {
        lower_labels_mapped(src, &mut counter)
    } else {
        None
    };
    let (src_owned, label_map) = match labeled {
        Some((t, m)) => (t, Some(m)),
        None => (src.to_string(), None),
    };
    let src2 = src_owned.as_str();
    let probe = mask(src2);
    let text = String::from_utf8_lossy(&probe).to_string();
    let has_any = crate::linemask::has_any(
        &text,
        &[
            "match",
            "switch",
            "do",
            "for",
            "with",
            "get",
            "set",
            "enum",
            "abstract",
            "interface",
            "implements",
            "} =",
            "}=",
        ],
    );
    let (out, map) = if has_any {
        lower_with_map(src2, &mut counter)
    } else {
        let n = crate::sourcemap::line_count(src2);
        (src2.to_string(), (0..n).collect())
    };
    match label_map {
        Some(lm) => {
            let composed = map.iter().map(|&l| lm.get(l).copied().unwrap_or(0)).collect();
            (out, composed)
        }
        None => (out, map),
    }
}

fn lower_with(src: &str, counter: &mut Counter) -> String {
    lower_with_map(src, counter).0
}

fn lower_with_map(src: &str, counter: &mut Counter) -> (String, Vec<usize>) {
    let m = mask(src);
    let mut out = crate::sourcemap::Rewriter::new(src);
    let mut copied = 0usize; // everything before `copied` is already in `out`
    let mut i = 0usize;
    while i < src.len() {
        if !src.is_char_boundary(i) {
            i += 1;
            continue;
        }
        let c = m[i];
        if !(c == b'm'
            || c == b's'
            || c == b'd'
            || c == b'f'
            || c == b'w'
            || c == b'g'
            || c == b'e'
            || c == b'a'
            || c == b'i'
            || c == b'c'
            || c == b'{')
            || !at_statement_start(&m, i)
        {
            i += 1;
            continue;
        }
        let lowered = if keyword_at(&m, i, "match") {
            lower_match(src, &m, i, counter)
        } else if keyword_at(&m, i, "switch") {
            lower_switch(src, &m, i, counter)
        } else if keyword_at(&m, i, "do") {
            lower_do_while(src, &m, i, counter)
        } else if keyword_at(&m, i, "for") {
            lower_for(src, &m, i, counter)
        } else if keyword_at(&m, i, "with") {
            lower_with_block(src, &m, i, counter)
        } else if keyword_at(&m, i, "get") || keyword_at(&m, i, "set") {
            lower_property(src, &m, i)
        } else if keyword_at(&m, i, "enum") {
            lower_enum(src, &m, i)
        } else if keyword_at(&m, i, "abstract") {
            lower_abstract(src, &m, i)
        } else if keyword_at(&m, i, "interface") {
            lower_interface(src, &m, i)
        } else if keyword_at(&m, i, "class") {
            lower_implements(src, &m, i)
        } else if c == b'{' {
            lower_dict_destructure(src, &m, i, counter)
        } else {
            None
        };
        match lowered {
            Some((replacement, end)) => {
                out.copy(copied, i);
                out.replace(i, end, &replacement);
                copied = end;
                i = end;
            }
            None => i += 1,
        }
    }
    out.copy(copied, src.len());
    out.finish()
}

// ---------------------------------------------------------------------------------------------
// match

struct Arm {
    pattern: String,
    body: String,
}

/// Split a `match` body into arms: `pattern => statement` or `pattern => { block }`.
fn parse_arms(body: &str) -> Option<Vec<Arm>> {
    let m = mask(body);
    let mut arms = Vec::new();
    let mut i = 0;
    while i < body.len() {
        while i < body.len() && (m[i].is_ascii_whitespace() || m[i] == b',' || m[i] == b';') {
            i += 1;
        }
        if i >= body.len() {
            break;
        }
        // pattern up to the top-level `=>`
        let mut j = i;
        let mut depth = 0i32;
        let mut arrow = None;
        while j + 1 < body.len() {
            match m[j] {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                b'=' if depth == 0 && m[j + 1] == b'>' => {
                    arrow = Some(j);
                    break;
                }
                b'\n' if depth == 0 => return None, // a pattern must be followed by `=>` on its line
                _ => {}
            }
            j += 1;
        }
        let arrow = arrow?;
        let pattern = body[i..arrow].trim().to_string();
        let mut k = arrow + 2;
        while k < body.len() && (m[k] == b' ' || m[k] == b'\t') {
            k += 1;
        }
        let (stmt, next) = if k < body.len() && m[k] == b'{' {
            let close = matching(&m, k)?;
            (body[k + 1..close].to_string(), close + 1)
        } else {
            // a single statement: to the end of the line or the next top-level comma
            let mut e = k;
            let mut d = 0i32;
            while e < body.len() {
                match m[e] {
                    b'(' | b'[' | b'{' => d += 1,
                    b')' | b']' | b'}' => d -= 1,
                    b'\n' | b',' | b';' if d == 0 => break,
                    _ => {}
                }
                e += 1;
            }
            (body[k..e].trim().to_string(), e)
        };
        arms.push(Arm { pattern, body: stmt });
        i = next;
    }
    if arms.is_empty() {
        None
    } else {
        Some(arms)
    }
}

/// Replace whole-word occurrences of `name` in `text` by `with` (strings untouched).
fn replace_word(text: &str, name: &str, with: &str) -> String {
    let m = mask(text);
    let mut out = String::new();
    let mut i = 0;
    while i < text.len() {
        if text.is_char_boundary(i)
            && m[i..].starts_with(name.as_bytes())
            && (i == 0 || !is_word(m[i - 1]))
            && (i + name.len() >= m.len() || !is_word(m[i + name.len()]))
        {
            out.push_str(with);
            i += name.len();
        } else {
            let ch = text[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn lower_match(src: &str, m: &[u8], at: usize, counter: &mut Counter) -> Option<(String, usize)> {
    let header_start = at + "match".len();
    let open = find_block_open(m, header_start)?;
    let header = src[header_start..open].trim();
    let header = strip_outer_parens(header);
    if header.is_empty() || header.starts_with('=') || header.starts_with('.') {
        return None;
    }
    let close = matching(m, open)?;
    let arms = parse_arms(&src[open + 1..close])?;
    let indent = indent_of(src, at);
    let id = counter.next();
    let var = format!("__m_{}", id);

    let mut out = format!("{var} = {header}\n");
    let mut first = true;
    let mut default_body: Option<String> = None;
    for arm in &arms {
        let (pattern, guard) = match split_guard(&arm.pattern) {
            Some((p, g)) => (p, Some(g)),
            None => (arm.pattern.clone(), None),
        };
        let body = lower_with(&arm.body, counter);
        if pattern == "_" && guard.is_none() {
            default_body = Some(body);
            continue;
        }
        let mut list_binds: Vec<(String, String)> = Vec::new();
        let (mut cond, bind) = if pattern == "_" {
            ("true".to_string(), None)
        } else if let Some((c, b)) = list_pattern(&pattern, &var).or_else(|| dict_pattern(&pattern, &var)) {
            list_binds = b;
            (c, None)
        } else if is_ident(&pattern) && !matches!(pattern.as_str(), "true" | "false" | "null" | "nil") {
            ("true".to_string(), Some(pattern.clone()))
        } else {
            let alts: Vec<String> = split_alternatives(&pattern)
                .into_iter()
                .map(|p| format!("({var} == {})", p.trim()))
                .collect();
            (alts.join(" || "), None)
        };
        if let Some(g) = guard {
            let g = match &bind {
                Some(name) => replace_word(&g, name, &var),
                None => g,
            };
            let mut g = g;
            for (name, expr) in &list_binds {
                g = replace_word(&g, name, expr);
            }
            cond = if cond == "true" {
                format!("({g})")
            } else {
                format!("({cond}) && ({g})")
            };
        }
        let mut block = String::new();
        if let Some(name) = bind {
            block.push_str(&format!("{indent}  {name} = {var}\n"));
        }
        for (name, expr) in &list_binds {
            block.push_str(&format!("{indent}  {name} = {expr}\n"));
        }
        block.push_str(&format!("{indent}  {}\n", body.trim()));
        out.push_str(&format!(
            "{indent}{}if {cond} {{\n{block}{indent}}}",
            if first { "" } else { " else " }
        ));
        if first {
            first = false;
        }
    }
    if let Some(body) = default_body {
        if first {
            out.push_str(&format!("{indent}{}\n", body.trim()));
        } else {
            out.push_str(&format!(" else {{\n{indent}  {}\n{indent}}}", body.trim()));
        }
    }
    out.push('\n');
    // swallow the rest of the closing line's newline so line structure stays tidy
    Some((out.trim_end_matches('\n').to_string(), close + 1))
}

/// Split `a, b: c, "k": [x]` at top-level commas.
fn split_top_commas(inner: &str) -> Vec<String> {
    let m = mask(inner);
    let mut items: Vec<String> = Vec::new();
    let (mut depth, mut last) = (0i32, 0usize);
    for i in 0..inner.len() {
        match m[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b',' if depth == 0 => {
                items.push(inner[last..i].trim().to_string());
                last = i + 1;
            }
            _ => {}
        }
    }
    let tail = inner[last..].trim();
    if !tail.is_empty() || !items.is_empty() {
        items.push(tail.to_string());
    }
    items
}

/// `{name, age: years, "kind": "user", pos: [x, y]}` -> (condition, bindings) over `var`. Every key must be present;
/// a bare key binds a variable of that name, `key: name` binds `name`, `key: literal` must be equal, and a nested
/// list or dict pattern may follow the colon. Extra keys in the value are ignored.
fn dict_pattern(pattern: &str, var: &str) -> Option<(String, Vec<(String, String)>)> {
    let p = pattern.trim();
    if !(p.starts_with('{') && p.ends_with('}')) || p.len() < 3 {
        return None;
    }
    let mut conds = vec![format!("type_of({var}) == \"dict\"")];
    let mut binds = Vec::new();
    for item in split_top_commas(&p[1..p.len() - 1]) {
        if item.is_empty() {
            return None;
        }
        let m = mask(&item);
        let colon = m.iter().position(|&c| c == b':');
        let (key, sub) = match colon {
            Some(i) => (item[..i].trim().to_string(), Some(item[i + 1..].trim().to_string())),
            None => (item.trim().to_string(), None),
        };
        let key_expr = if is_ident(&key) {
            format!("\"{key}\"")
        } else if key.starts_with('"') && key.ends_with('"') && key.len() >= 2 {
            key.clone()
        } else {
            return None;
        };
        conds.push(format!("({key_expr} in {var})"));
        let slot = format!("{var}[{key_expr}]");
        match sub {
            None => {
                if !is_ident(&key) {
                    return None;
                }
                binds.push((key.clone(), slot));
            }
            Some(sub) => {
                if sub.is_empty() {
                    return None;
                }
                if sub.starts_with('[') || sub.starts_with('{') {
                    let (c, b) = list_pattern(&sub, &slot).or_else(|| dict_pattern(&sub, &slot))?;
                    conds.push(c);
                    binds.extend(b);
                } else if sub == "_" {
                } else if is_ident(&sub) && !matches!(sub.as_str(), "true" | "false" | "null" | "nil") {
                    binds.push((sub, slot));
                } else {
                    conds.push(format!("{slot} == {sub}"));
                }
            }
        }
    }
    Some((conds.join(" && "), binds))
}

/// `[a, 1, _]` / `[head, ...rest]` / `[]` -> (condition, bindings) over the matched value `var`.
/// A bare name binds, `_` ignores, anything else must equal the item. Not a list pattern -> None.
fn list_pattern(pattern: &str, var: &str) -> Option<(String, Vec<(String, String)>)> {
    let p = pattern.trim();
    if !(p.starts_with('[') && p.ends_with(']')) {
        return None;
    }
    let inner = &p[1..p.len() - 1];
    let m = mask(inner);
    let mut items: Vec<String> = Vec::new();
    let (mut depth, mut last) = (0i32, 0usize);
    for i in 0..inner.len() {
        match m[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b',' if depth == 0 => {
                items.push(inner[last..i].trim().to_string());
                last = i + 1;
            }
            _ => {}
        }
    }
    let tail = inner[last..].trim();
    if !tail.is_empty() || !items.is_empty() {
        items.push(tail.to_string());
    }
    let mut rest: Option<String> = None;
    if let Some(r) = items.last().and_then(|x| x.strip_prefix("...")) {
        let r = r.trim();
        if !is_ident(r) {
            return None;
        }
        rest = Some(r.to_string());
        items.pop();
    }
    let n = items.len();
    let mut conds = vec![format!("type_of({var}) == \"array\"")];
    conds.push(if rest.is_some() {
        format!("len({var}) >= {n}")
    } else {
        format!("len({var}) == {n}")
    });
    let mut binds = Vec::new();
    for (i, it) in items.iter().enumerate() {
        if it.is_empty() {
            return None;
        }
        if it == "_" {
            continue;
        }
        if it.starts_with('[') || it.starts_with('{') {
            let sub = format!("{var}[{i}]");
            if let Some((c, b)) = list_pattern(it, &sub).or_else(|| dict_pattern(it, &sub)) {
                // the length is tested before the item is indexed, so a short list never reads past its end
                conds.push(c);
                binds.extend(b);
                continue;
            }
        }
        if is_ident(it) && !matches!(it.as_str(), "true" | "false" | "null" | "nil") {
            binds.push((it.clone(), format!("{var}[{i}]")));
        } else {
            conds.push(format!("{var}[{i}] == {it}"));
        }
    }
    if let Some(r) = rest {
        binds.push((r, format!("slice({var}, {n})")));
    }
    Some((conds.join(" && "), binds))
}

/// `pattern if guard` -> (pattern, guard)
fn split_guard(pattern: &str) -> Option<(String, String)> {
    let m = mask(pattern);
    let mut depth = 0i32;
    let b = pattern.as_bytes();
    for i in 0..b.len().saturating_sub(4) {
        match m[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b' ' if depth == 0 && m[i..].starts_with(b" if ") => {
                return Some((pattern[..i].trim().to_string(), pattern[i + 4..].trim().to_string()));
            }
            _ => {}
        }
    }
    None
}

/// `1 | 2 | 3` -> ["1", "2", "3"] (top-level single `|`)
fn split_alternatives(pattern: &str) -> Vec<String> {
    let m = mask(pattern);
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut last = 0;
    for i in 0..pattern.len() {
        match m[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'|' if depth == 0 && m.get(i + 1) != Some(&b'|') && (i == 0 || m[i - 1] != b'|') => {
                parts.push(pattern[last..i].to_string());
                last = i + 1;
            }
            _ => {}
        }
    }
    parts.push(pattern[last..].to_string());
    parts
}

// ---------------------------------------------------------------------------------------------
// switch

fn lower_switch(src: &str, m: &[u8], at: usize, counter: &mut Counter) -> Option<(String, usize)> {
    let header_start = at + "switch".len();
    let open = find_block_open(m, header_start)?;
    let header = src[header_start..open].trim();
    let header = strip_outer_parens(header);
    if header.is_empty() || header.starts_with('=') {
        return None;
    }
    let close = matching(m, open)?;
    let body = &src[open + 1..close];
    let bm = mask(body);

    // labels: `case a, b:` / `default:` at the start of a line
    struct Case {
        values: Vec<String>, // empty = default
        stmts: String,
    }
    let mut cases: Vec<Case> = Vec::new();
    let mut pos = 0;
    let mut cur: Option<Case> = None;
    for line in body.split_inclusive('\n') {
        let t = line.trim();
        let lm = &bm[pos..pos + line.len()];
        let lead = line.len() - line.trim_start().len();
        pos += line.len();
        let is_case = keyword_at(lm, lead, "case");
        let is_default =
            keyword_at(lm, lead, "default") && t.trim_start_matches("default").trim_start().starts_with(':');
        if is_case || is_default {
            if let Some(c) = cur.take() {
                cases.push(c);
            }
            let after = if is_case {
                &t["case".len()..]
            } else {
                &t["default".len()..]
            };
            let am = mask(after);
            let colons = top_level_positions(&am, 0, after.len(), b':');
            let colon = *colons.first()?;
            let values: Vec<String> = if is_case {
                let vm = &am[..colon];
                let commas = top_level_positions(vm, 0, vm.len(), b',');
                let mut vs = Vec::new();
                let mut last = 0;
                for c in commas {
                    vs.push(after[last..c].trim().to_string());
                    last = c + 1;
                }
                vs.push(after[last..colon].trim().to_string());
                vs
            } else {
                Vec::new()
            };
            let rest = after[colon + 1..].trim();
            cur = Some(Case {
                values,
                stmts: if rest.is_empty() {
                    String::new()
                } else {
                    format!("{rest}\n")
                },
            });
        } else if let Some(c) = cur.as_mut() {
            c.stmts.push_str(line);
        } else if !t.is_empty() {
            return None; // statements before the first label
        }
    }
    if let Some(c) = cur.take() {
        cases.push(c);
    }
    if cases.is_empty() {
        return None;
    }
    // an empty body followed by another label looks like C fall-through, which does not exist here
    for pair in cases.windows(2) {
        if pair[0].stmts.trim().is_empty() {
            let line = src[..at].matches('\n').count() + 1;
            eprintln!(
                "warning: switch near line {line}: an empty `case` body does nothing (switch has no fall-through); list the values together instead, e.g. `case 1, 2:`"
            );
            break;
        }
    }

    let indent = indent_of(src, at);
    let var = format!("__s_{}", counter.next());
    let mut out = format!("{var} = {header}\n");
    let mut first = true;
    let mut default_body: Option<String> = None;
    for case in &cases {
        // a trailing `break` ends the case (there is no fallthrough)
        let mut stmts = case.stmts.trim_end().to_string();
        if stmts.trim_end().ends_with("break") {
            let cut = stmts.trim_end().len() - "break".len();
            if cut == 0 || !is_word(stmts.as_bytes()[cut - 1]) {
                stmts.truncate(cut);
            }
        }
        let stmts = lower_with(stmts.trim(), counter);
        if case.values.is_empty() {
            default_body = Some(stmts);
            continue;
        }
        let cond: Vec<String> = case.values.iter().map(|v| format!("({var} == {v})")).collect();
        out.push_str(&format!(
            "{indent}{}if {} {{\n{indent}  {}\n{indent}}}",
            if first { "" } else { " else " },
            cond.join(" || "),
            stmts.replace('\n', &format!("\n{indent}  "))
        ));
        first = false;
    }
    if let Some(body) = default_body {
        if first {
            out.push_str(&format!("{indent}{}\n", body));
        } else {
            out.push_str(&format!(
                " else {{\n{indent}  {}\n{indent}}}",
                body.replace('\n', &format!("\n{indent}  "))
            ));
        }
    }
    Some((out.trim_end_matches('\n').to_string(), close + 1))
}

// ---------------------------------------------------------------------------------------------
// do { } while cond

fn lower_do_while(src: &str, m: &[u8], at: usize, counter: &mut Counter) -> Option<(String, usize)> {
    let mut p = at + "do".len();
    while p < m.len() && (m[p] == b' ' || m[p] == b'\t' || m[p] == b'\n' || m[p] == b'\r') {
        p += 1;
    }
    if p >= m.len() || m[p] != b'{' {
        return None;
    }
    let close = matching(m, p)?;
    let mut q = close + 1;
    while q < m.len() && (m[q] == b' ' || m[q] == b'\t') {
        q += 1;
    }
    if !keyword_at(m, q, "while") {
        return None;
    }
    let cond_start = q + "while".len();
    let mut cond_end = cond_start;
    let mut depth = 0i32;
    while cond_end < m.len() {
        match m[cond_end] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'\n' | b';' if depth == 0 => break,
            _ => {}
        }
        cond_end += 1;
    }
    let cond = src[cond_start..cond_end].trim();
    if cond.is_empty() {
        return None;
    }
    let body = lower_with(&src[p + 1..close], counter);
    let indent = indent_of(src, at);
    let flag = format!("__dw_{}", counter.next());
    let out = format!(
        "{flag} = true\n{indent}while true {{\n{indent}  if {flag} {{\n{indent}    {flag} = false\n{indent}  }} else {{\n{indent}    if !({cond}) {{\n{indent}      break\n{indent}    }}\n{indent}  }}{}\n{indent}}}",
        body.trim_end_matches(|c| c == ' ' || c == '\t')
    );
    Some((out, cond_end))
}

// ---------------------------------------------------------------------------------------------
// enum, dict destructuring, abstract methods, interface, implements

/// End of the statement that starts at `from`: the next newline or `;` outside brackets.
fn statement_end(m: &[u8], from: usize) -> usize {
    let mut depth = 0i32;
    let mut i = from;
    while i < m.len() {
        match m[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'\n' | b';' if depth <= 0 => return i,
            _ => {}
        }
        i += 1;
    }
    m.len()
}

fn skip_blanks(m: &[u8], mut p: usize) -> usize {
    while p < m.len() && (m[p] == b' ' || m[p] == b'\t') {
        p += 1;
    }
    p
}

fn read_ident(src: &str, p: usize) -> Option<(&str, usize)> {
    let b = src.as_bytes();
    let mut q = p;
    while q < b.len() && is_word(b[q]) {
        q += 1;
    }
    let name = &src[p..q];
    if is_ident(name) {
        Some((name, q))
    } else {
        None
    }
}

/// `enum Color { RED, GREEN = 5, BLUE }` -> `Color = {"RED": 0, "GREEN": 5, "BLUE": 6}` (a dict, read as
/// `Color.RED`). Members count up from 0 (or from the last explicit number); a member whose value is not a
/// number needs no counting (`NAME = "text"`), but an automatic member after one is left unsupported.
fn lower_enum(src: &str, m: &[u8], at: usize) -> Option<(String, usize)> {
    let mut p = at + "enum".len();
    if p >= m.len() || !(m[p] == b' ' || m[p] == b'\t') {
        return None;
    }
    p = skip_blanks(m, p);
    let (name, q) = read_ident(src, p)?;
    let open = skip_blanks(m, q);
    if open >= m.len() || m[open] != b'{' {
        return None;
    }
    let close = matching(m, open)?;
    let body = &src[open + 1..close];
    // a `# comment` that follows a member on its line is not blanked by `mask` (only whole-line comments are),
    // and it may contain commas, so blank it here before splitting
    let mut bm_owned = m[open + 1..close].to_vec();
    let mut line_start = 0usize;
    while line_start < bm_owned.len() {
        let line_end = bm_owned[line_start..]
            .iter()
            .position(|c| *c == b'\n')
            .map_or(bm_owned.len(), |e| line_start + e);
        if let Some(h) = bm_owned[line_start..line_end].iter().position(|c| *c == b'#') {
            for c in &mut bm_owned[line_start + h..line_end] {
                *c = b' ';
            }
        }
        line_start = line_end + 1;
    }
    let bm = &bm_owned[..];
    // split into members at top-level commas and newlines
    let mut members: Vec<(usize, usize)> = Vec::new();
    let (mut depth, mut start) = (0i32, 0usize);
    for i in 0..=bm.len() {
        let at_end = i == bm.len();
        let split = at_end || (depth == 0 && (bm[i] == b',' || bm[i] == b'\n'));
        if !at_end {
            match bm[i] {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                _ => {}
            }
        }
        if split {
            members.push((start, i));
            start = i + 1;
        }
    }
    let mut entries: Vec<String> = Vec::new();
    let mut next: Option<f64> = Some(0.0);
    let mut seen: Vec<&str> = Vec::new();
    for (s, e) in members {
        let mtext = String::from_utf8_lossy(&bm[s..e]).to_string();
        let mtrim = mtext.trim();
        if mtrim.is_empty() {
            continue; // blank line or comment
        }
        // the member as written, without a trailing comment (the masked text has comments blanked)
        let lead = mtext.len() - mtext.trim_start().len();
        let written = body[s + lead..s + lead + mtrim.len()].trim();
        let (mname, value) = match top_level_positions(mtrim.as_bytes(), 0, mtrim.len(), b'=').first() {
            Some(&eq) if mtrim.as_bytes().get(eq + 1) != Some(&b'=') => {
                (written[..eq].trim(), Some(written[eq + 1..].trim()))
            }
            _ => (written, None),
        };
        if !is_ident(mname) || seen.contains(&mname) {
            return None;
        }
        seen.push(mname);
        let text = match value {
            Some(v) if !v.is_empty() => {
                next = v.parse::<f64>().ok().map(|n| n + 1.0);
                v.to_string()
            }
            Some(_) => return None,
            None => {
                let n = next?;
                next = Some(n + 1.0);
                format!("{}", n)
            }
        };
        entries.push(format!("\"{}\": {}", mname, text));
    }
    if entries.is_empty() {
        return None;
    }
    Some((format!("{} = {{{}}}", name, entries.join(", ")), close + 1))
}

/// `{a, b: c} = expr` -> `__ds_0 = expr` then `a = __ds_0["a"]`, `c = __ds_0["b"]` (a missing key is `null`).
fn lower_dict_destructure(src: &str, m: &[u8], at: usize, counter: &mut Counter) -> Option<(String, usize)> {
    let close = matching(m, at)?;
    let q = skip_blanks(m, close + 1);
    if q >= m.len() || m[q] != b'=' || matches!(m.get(q + 1), Some(b'=') | Some(b'>')) {
        return None;
    }
    let inner = &src[at + 1..close];
    let im = &m[at + 1..close];
    let mut bounds = vec![0usize];
    bounds.extend(top_level_positions(im, 0, im.len(), b',').into_iter().map(|p| p + 1));
    bounds.push(im.len() + 1);
    let mut pairs: Vec<(String, String)> = Vec::new(); // (key text, variable)
    for w in bounds.windows(2) {
        let part = inner[w[0]..(w[1] - 1).min(inner.len())].trim();
        if part.is_empty() {
            continue;
        }
        match part.split_once(':') {
            Some((k, v)) => {
                let (k, v) = (k.trim(), v.trim());
                let key = if is_ident(k) {
                    format!("\"{}\"", k)
                } else if k.len() >= 2 && k.starts_with('"') && k.ends_with('"') {
                    k.to_string()
                } else {
                    return None;
                };
                if !is_ident(v) {
                    return None;
                }
                pairs.push((key, v.to_string()));
            }
            None => {
                if !is_ident(part) {
                    return None;
                }
                pairs.push((format!("\"{}\"", part), part.to_string()));
            }
        }
    }
    if pairs.is_empty() {
        return None;
    }
    let end = statement_end(m, q + 1);
    let expr = src[q + 1..end].trim();
    if expr.is_empty() {
        return None;
    }
    let indent = indent_of(src, at);
    let tmp = format!("__ds_{}", counter.next());
    let mut out = format!("{tmp} = {expr}");
    for (key, var) in pairs {
        out.push_str(&format!("\n{indent}{var} = {tmp}[{key}]"));
    }
    Some((out, end))
}

/// `abstract fn area()` (no body) -> a method that throws when called; `abstract class X` -> `class X`.
fn lower_abstract(src: &str, m: &[u8], at: usize) -> Option<(String, usize)> {
    let after = at + "abstract".len();
    if after >= m.len() || !(m[after] == b' ' || m[after] == b'\t') {
        return None;
    }
    let p = skip_blanks(m, after);
    if keyword_at(m, p, "class") {
        return Some((String::new(), p)); // drop the word `abstract` and the blanks after it
    }
    if !keyword_at(m, p, "fn") {
        return None;
    }
    let eol = m[p..].iter().position(|c| *c == b'\n').map_or(m.len(), |e| p + e);
    let header = src[p..eol].trim_end();
    if m[p..eol].contains(&b'{') || !header.contains('(') {
        return None;
    }
    let (name, _) = read_ident(src, skip_blanks(m, p + 2))?;
    Some((
        format!("{header} {{ throw \"{name}() is abstract: a subclass must define it\" }}"),
        eol,
    ))
}

/// `interface Shape { fn area() ... }` -> `class Shape { ... }` where a method with no body throws when called
/// (a method with a body is a default). A class takes an interface with `implements`.
fn lower_interface(src: &str, m: &[u8], at: usize) -> Option<(String, usize)> {
    let p = skip_blanks(m, at + "interface".len());
    let (name, q) = read_ident(src, p)?;
    let open = skip_blanks(m, q);
    if open >= m.len() || m[open] != b'{' {
        return None;
    }
    let close = matching(m, open)?;
    let mut body = String::new();
    for (i, line) in src[open + 1..close].split('\n').enumerate() {
        let lm = mask(line);
        let t = String::from_utf8_lossy(&lm).trim().to_string();
        if i > 0 {
            body.push('\n');
        }
        let is_bodiless_fn = t.starts_with("fn ") && t.contains('(') && !t.contains('{');
        if is_bodiless_fn {
            let header = line.trim_end();
            let fname = header.trim_start()[3..]
                .trim_start()
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .next()
                .unwrap_or("");
            body.push_str(&format!(
                "{header} {{ throw \"{fname}() is part of interface {name}: the class must define it\" }}"
            ));
        } else {
            body.push_str(line);
        }
    }
    Some((format!("class {name} {{{body}}}"), close + 1))
}

/// `class C implements A, B {` -> `class C extends A {` (a class has one parent, so the first interface is
/// the parent and the rest are not enforced); with an `extends` already present the `implements` part is dropped.
fn lower_implements(src: &str, m: &[u8], at: usize) -> Option<(String, usize)> {
    let eol = m[at..].iter().position(|c| *c == b'\n').map_or(m.len(), |e| at + e);
    let line_m = &m[at..eol];
    let pos = (0..line_m.len()).find(|&i| keyword_at(line_m, i, "implements") && (i == 0 || line_m[i - 1] == b' '))?;
    let brace = line_m.iter().position(|c| *c == b'{')?;
    if brace < pos {
        return None;
    }
    let before = src[at..at + pos].trim_end();
    let list = src[at + pos + "implements".len()..at + brace].trim();
    let first = list.split(',').next()?.trim();
    if !is_ident(first) {
        return None;
    }
    let tail = &src[at + brace..eol];
    let head = if before.contains(" extends ") {
        before.to_string()
    } else {
        format!("{before} extends {first}")
    };
    Some((format!("{head} {tail}"), eol))
}

// ---------------------------------------------------------------------------------------------
// labeled loops

struct LabelEdit {
    start: usize,
    end: usize,
    text: String,
}

/// Lower every `label: for ... { }` / `label: while ... { }` that is the target of a `break label` or
/// `continue label` inside a nested loop, until none are left. `None` when the source has no labeled loop.
fn lower_labels_mapped(src: &str, counter: &mut Counter) -> Option<(String, Vec<usize>)> {
    let mut text = src.to_string();
    let mut map: Vec<usize> = (0..crate::sourcemap::line_count(src)).collect();
    let mut changed = false;
    for _ in 0..64 {
        match lower_one_label(&text, counter) {
            Some((new_text, new_map)) => {
                map = new_map.iter().map(|&l| map.get(l).copied().unwrap_or(0)).collect();
                text = new_text;
                changed = true;
            }
            None => break,
        }
    }
    changed.then_some((text, map))
}

/// Lower the first labeled loop in `src`: a jump out of an inner loop sets a flag (1 = break, 2 = continue) and
/// breaks the inner loop; after every inner loop that contains such a jump the flag is tested to break (or
/// continue) the next loop out, up to the labeled loop. Jumps directly in the labeled loop's body are plain.
fn lower_one_label(src: &str, counter: &mut Counter) -> Option<(String, Vec<usize>)> {
    let m = mask(src);
    let mut found: Option<(usize, String, usize, usize)> = None; // (start, label, loop keyword position, keyword length)
    let mut i = 0usize;
    while i < m.len() {
        if (m[i].is_ascii_alphabetic() || m[i] == b'_') && (i == 0 || !is_word(m[i - 1])) && at_statement_start(&m, i) {
            let mut j = i;
            while j < m.len() && is_word(m[j]) {
                j += 1;
            }
            let k0 = skip_blanks(&m, j);
            if k0 < m.len() && m[k0] == b':' && m.get(k0 + 1) != Some(&b':') && &src[i..j] != "default" {
                let k = skip_blanks(&m, k0 + 1);
                if keyword_at(&m, k, "for") {
                    found = Some((i, src[i..j].to_string(), k, 3));
                    break;
                }
                if keyword_at(&m, k, "while") {
                    found = Some((i, src[i..j].to_string(), k, 5));
                    break;
                }
            }
            i = j;
            continue;
        }
        i += 1;
    }
    let (label_at, label, kw, kwlen) = found?;
    let open = find_block_open(&m, kw + kwlen)?;
    let close = matching(&m, open)?;

    // loops nested anywhere inside the body: (start of the loop statement incl. any label, closing brace)
    let mut nested: Vec<(usize, usize)> = Vec::new();
    let mut p = open + 1;
    while p < close {
        if (m[p].is_ascii_alphabetic() || m[p] == b'_') && (p == 0 || !is_word(m[p - 1])) && at_statement_start(&m, p) {
            let mut j = p;
            while j < m.len() && is_word(m[j]) {
                j += 1;
            }
            // an inner `label: for ...` counts as a loop too
            let k0 = skip_blanks(&m, j);
            let k = if k0 < m.len() && m[k0] == b':' && m.get(k0 + 1) != Some(&b':') {
                skip_blanks(&m, k0 + 1)
            } else {
                p
            };
            let len = if keyword_at(&m, k, "for") {
                3
            } else if keyword_at(&m, k, "while") {
                5
            } else {
                0
            };
            if len > 0 {
                if let Some(o2) = find_block_open(&m, k + len) {
                    if let Some(c2) = matching(&m, o2) {
                        if c2 < close {
                            nested.push((p, c2));
                        }
                    }
                }
                p = k + len;
                continue;
            }
            p = j.max(p + 1);
            continue;
        }
        p += 1;
    }

    // jumps to this label: (start, end, is_break)
    let mut jumps: Vec<(usize, usize, bool)> = Vec::new();
    let mut q = open + 1;
    while q < close {
        if (m[q] == b'b' || m[q] == b'c') && at_statement_start(&m, q) {
            let (len, is_break) = if keyword_at(&m, q, "break") {
                (5, true)
            } else if keyword_at(&m, q, "continue") {
                (8, false)
            } else {
                (0, false)
            };
            if len > 0 {
                let r = skip_blanks(&m, q + len);
                if let Some((word, end)) = read_ident(src, r) {
                    if word == label {
                        jumps.push((q, end, is_break));
                    }
                }
                q += len;
                continue;
            }
        }
        q += 1;
    }

    let indent = indent_of(src, label_at);
    let mut edits: Vec<LabelEdit> = Vec::new();
    if jumps.is_empty() {
        edits.push(LabelEdit {
            start: label_at,
            end: kw,
            text: String::new(),
        });
    } else {
        let flag = format!("__lb_{}", counter.next());
        edits.push(LabelEdit {
            start: label_at,
            end: kw,
            text: format!("{flag} = 0\n{indent}"),
        });
        let inside = |s: usize, e: usize, pos: usize| s < pos && pos < e;
        let mut needs_check: Vec<(usize, usize)> = Vec::new();
        for &(start, end, is_break) in &jumps {
            let enclosing: Vec<&(usize, usize)> = nested.iter().filter(|(s, e)| inside(*s, *e, start)).collect();
            let text = if enclosing.is_empty() {
                (if is_break { "break" } else { "continue" }).to_string()
            } else {
                for l in enclosing {
                    if !needs_check.contains(l) {
                        needs_check.push(*l);
                    }
                }
                format!("{flag} = {}; break", if is_break { 1 } else { 2 })
            };
            edits.push(LabelEdit { start, end, text });
        }
        for &(s, c) in &needs_check {
            let has_parent = nested.iter().any(|(s2, e2)| *s2 < s && c < *e2);
            let after = if has_parent {
                format!("}} if {flag} != 0 {{ break }}")
            } else {
                format!("}} if {flag} == 1 {{ break }} if {flag} == 2 {{ {flag} = 0; continue }}")
            };
            edits.push(LabelEdit {
                start: c,
                end: c + 1,
                text: after,
            });
        }
    }
    edits.sort_by_key(|e| e.start);
    let mut out = crate::sourcemap::Rewriter::new(src);
    let mut copied = 0usize;
    for e in &edits {
        out.copy(copied, e.start);
        out.replace(e.start, e.end, &e.text);
        copied = e.end;
    }
    out.copy(copied, src.len());
    Some(out.finish())
}

// ---------------------------------------------------------------------------------------------
// const

/// True when the text after a name at `p` (blanks skipped) is an assignment to it: `=`, `+=`, `-=`, `*=`, `/=`,
/// `%=`, `++` or `--` (not `==`, `=>`).
fn assigns_at(m: &[u8], after_name: usize) -> bool {
    let p = skip_blanks(m, after_name);
    match m.get(p) {
        Some(b'=') => !matches!(m.get(p + 1), Some(b'=') | Some(b'>')),
        Some(c @ (b'+' | b'-' | b'*' | b'/' | b'%')) => {
            m.get(p + 1) == Some(&b'=') || ((*c == b'+' || *c == b'-') && m.get(p + 1) == Some(c))
        }
        _ => false,
    }
}

/// `const NAME = value` declares a name that cannot be assigned again in the block it is declared in (for a
/// top-level constant: anywhere in the file, except in a function that has its own local of that name; a function
/// that says `global NAME` is checked too). Assigning to a constant, or declaring it twice, is a compile error;
/// the contents of a constant list or dict can still change (as in JavaScript). Returns the source with the
/// word `const` removed (line numbers unchanged).
pub fn check_consts(src: &str) -> Result<String, crate::error::VmError> {
    if !crate::linemask::has(src, "const") {
        return Ok(src.to_string());
    }
    let m = mask(src);
    let line_of = |pos: usize| src[..pos.min(src.len())].matches('\n').count() + 1;
    let fail = |pos: usize, msg: String| -> Result<String, crate::error::VmError> {
        Err(crate::error::VmError::parse_error_simple(format!(
            "Line {}: {}",
            line_of(pos),
            msg
        )))
    };

    // declarations: (name, start of `const`, start of the name, end of the statement, block depth)
    let mut decls: Vec<(String, usize, usize, usize, i32)> = Vec::new();
    let mut depth = 0i32;
    for i in 0..m.len() {
        match m[i] {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            b'c' if keyword_at(&m, i, "const") && at_statement_start(&m, i) => {
                let p = skip_blanks(&m, i + 5);
                if p > i + 5 {
                    if let Some((name, q)) = read_ident(src, p) {
                        let q2 = skip_blanks(&m, q);
                        if q2 < m.len() && m[q2] == b'=' && !matches!(m.get(q2 + 1), Some(b'=') | Some(b'>')) {
                            decls.push((name.to_string(), i, p, statement_end(&m, q2 + 1), depth));
                        } else {
                            return fail(i, format!("a constant needs a value: const {} = ...", name));
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if decls.is_empty() {
        return Ok(src.to_string());
    }

    for (idx, (name, _, name_at, stmt_end, decl_depth)) in decls.iter().enumerate() {
        // the block the constant lives in ends at the `}` that closes it (or at the end of the file)
        let mut scope_end = m.len();
        let mut d = *decl_depth;
        for pos in *stmt_end..m.len() {
            match m[pos] {
                b'{' => d += 1,
                b'}' => {
                    if d == *decl_depth {
                        scope_end = pos;
                        break;
                    }
                    d -= 1;
                }
                _ => {}
            }
        }
        // function bodies inside the scope that are skipped (their locals may reuse the name) unless they
        // declare `global NAME`
        let mut skipped: Vec<(usize, usize)> = Vec::new();
        let mut p = *stmt_end;
        while p < scope_end {
            let is_fn = m[p] == b'f'
                && keyword_at(&m, p, "fn")
                && (at_statement_start(&m, p) || (p >= 6 && &m[p - 6..p] == b"async "));
            if is_fn {
                if let Some(open) = find_block_open(&m, p + 2) {
                    if let Some(close) = matching(&m, open) {
                        let body = String::from_utf8_lossy(&m[open..close]).to_string();
                        let declares_global = body.lines().any(|l| {
                            let t = l.trim_start();
                            t.strip_prefix("global ").map_or(false, |rest| {
                                rest.split(|c: char| c == ',' || c.is_whitespace()).any(|w| w == name)
                            })
                        });
                        if !declares_global {
                            skipped.push((open, close));
                        }
                        p = open + 1;
                        continue;
                    }
                }
            }
            p += 1;
        }
        let mut q = *stmt_end;
        while q < scope_end {
            if (m[q].is_ascii_alphabetic() || m[q] == b'_') && (q == 0 || !is_word(m[q - 1])) {
                let mut e = q;
                while e < m.len() && is_word(m[e]) {
                    e += 1;
                }
                if &src[q..e] == name.as_str()
                    && at_statement_start(&m, q)
                    && !skipped.iter().any(|(s, c)| *s < q && q < *c)
                {
                    if assigns_at(&m, e) {
                        return fail(
                            q,
                            format!(
                                "cannot assign to constant `{}` (declared with const on line {})",
                                name,
                                line_of(*name_at)
                            ),
                        );
                    }
                }
                // a second declaration of the same name in the same block
                if &src[q..e] == "const" {
                    let n2 = skip_blanks(&m, e);
                    if let Some((other, _)) = read_ident(src, n2) {
                        if other == name
                            && at_statement_start(&m, q)
                            && decls
                                .iter()
                                .enumerate()
                                .any(|(j, d)| j != idx && d.1 == q && d.4 == *decl_depth)
                            && !skipped.iter().any(|(s, c)| *s < q && q < *c)
                        {
                            return fail(
                                q,
                                format!(
                                    "the constant `{}` is already declared (line {})",
                                    name,
                                    line_of(*name_at)
                                ),
                            );
                        }
                    }
                }
                q = e;
                continue;
            }
            q += 1;
        }
    }

    // remove the word `const` and the blanks after it
    let mut out = String::with_capacity(src.len());
    let mut copied = 0usize;
    for (_, kw, name_at, _, _) in &decls {
        out.push_str(&src[copied..*kw]);
        copied = *name_at;
    }
    out.push_str(&src[copied..]);
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// get / set properties

/// `get name() {` / `set name(v) {` -> `fn __get_name() {` / `fn __set_name(v) {` (same line). Only when the
/// word is followed by an identifier and `(`, so a call such as `get(d, k)` or a variable `get = 1` is untouched.
fn lower_property(src: &str, m: &[u8], at: usize) -> Option<(String, usize)> {
    let kind = if keyword_at(m, at, "get") { "get" } else { "set" };
    let mut p = at + 3;
    if p >= m.len() || !(m[p] == b' ' || m[p] == b'\t') {
        return None;
    }
    while p < m.len() && (m[p] == b' ' || m[p] == b'\t') {
        p += 1;
    }
    let start = p;
    while p < m.len() && is_word(m[p]) {
        p += 1;
    }
    let name = &src[start..p];
    if !is_ident(name) || p >= m.len() || m[p] != b'(' {
        return None;
    }
    // the header must open a block on this line (`get x() {`); anything else is not a property
    let eol = m[p..].iter().position(|c| *c == b'\n').map_or(m.len(), |e| p + e);
    if !m[p..eol].contains(&b'{') {
        return None;
    }
    Some((format!("fn __{kind}_{name}"), p))
}

// ---------------------------------------------------------------------------------------------
// with

/// `with expr as name { body }` (or without `as name`): the value's `__enter__()` runs first (its result
/// is `name`), the body runs, and `__exit__(error)` runs afterwards on every path - normal end, `return`,
/// `break`, `continue` or an error (which is passed to `__exit__` and then re-thrown; `__exit__` cannot
/// swallow it). One item only: `with a as x, b as y` is left alone and stays a parse error.
fn lower_with_block(src: &str, m: &[u8], at: usize, counter: &mut Counter) -> Option<(String, usize)> {
    let header_start = at + "with".len();
    if header_start >= m.len() || !(m[header_start] == b' ' || m[header_start] == b'\t') {
        return None; // `with(...)` or an identifier that merely starts with "with"
    }
    let open = find_block_open(m, header_start)?;
    let header = src[header_start..open].trim();
    if header.is_empty() {
        return None;
    }
    let hm = mask(header);
    if !top_level_positions(&hm, 0, header.len(), b',').is_empty() {
        return None;
    }
    // the last top-level " as "
    let mut depth = 0i32;
    let mut as_at = None;
    for i in 0..hm.len() {
        match hm[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b' ' if depth == 0 && hm[i..].starts_with(b" as ") => as_at = Some(i),
            _ => {}
        }
    }
    let (expr, name) = match as_at {
        Some(i) => (header[..i].trim(), Some(header[i + 4..].trim())),
        None => (header, None),
    };
    if expr.is_empty() || name.map_or(false, |n| !is_ident(n)) {
        return None;
    }
    let close = matching(m, open)?;
    let body = lower_with(&src[open + 1..close], counter);
    let indent = indent_of(src, at);
    let n = counter.next();
    let (w, e, c) = (format!("__with_{n}"), format!("__werr_{n}"), format!("__wexc_{n}"));
    let enter = match name {
        Some(name) => format!("{name} = {w}.__enter__()"),
        None => format!("{w}.__enter__()"),
    };
    let out = format!(
        "{w} = {expr}
{indent}{enter}
{indent}{e} = null
{indent}try {{{body}}} catch {c} {{
{indent}  {e} = {c}
{indent}  throw {c}
{indent}}} finally {{
{indent}  {w}.__exit__({e})
{indent}}}",
        body = body.trim_end_matches(|ch| ch == ' ' || ch == '\t')
    );
    Some((out, close + 1))
}

// ---------------------------------------------------------------------------------------------
// for

fn lower_for(src: &str, m: &[u8], at: usize, counter: &mut Counter) -> Option<(String, usize)> {
    let header_start = at + "for".len();
    let open = find_block_open(m, header_start)?;
    let header = src[header_start..open].trim();
    let hm = mask(header);
    let close = matching(m, open)?;
    let indent = indent_of(src, at);

    // C-style: `for (init; cond; step)` or `for init; cond; step`
    let inner = if header.starts_with('(') && matching(&hm, 0) == Some(header.len() - 1) {
        &header[1..header.len() - 1]
    } else {
        header
    };
    let im = mask(inner);
    let semis = top_level_positions(&im, 0, inner.len(), b';');
    if semis.len() == 2 {
        let init = inner[..semis[0]].trim();
        let cond = inner[semis[0] + 1..semis[1]].trim();
        let step = inner[semis[1] + 1..].trim();
        let body = lower_with(&src[open + 1..close], counter);
        let flag = format!("__fs_{}", counter.next());
        let mut out = String::new();
        if !init.is_empty() {
            out.push_str(&format!("{init}\n{indent}"));
        }
        out.push_str(&format!("{flag} = true\n{indent}while true {{\n"));
        if step.is_empty() {
            out.push_str(&format!("{indent}  {flag} = false\n"));
        } else {
            out.push_str(&format!(
                "{indent}  if {flag} {{\n{indent}    {flag} = false\n{indent}  }} else {{\n{indent}    {}\n{indent}  }}\n",
                step
            ));
        }
        if !cond.is_empty() {
            out.push_str(&format!("{indent}  if !({cond}) {{\n{indent}    break\n{indent}  }}\n"));
        }
        out.push_str(body.trim_matches(|c| c == '\n' || c == '\r'));
        out.push_str(&format!("\n{indent}}}"));
        return Some((out, close + 1));
    }

    // destructuring: `for a, b in expr` / `for (a, b) of expr`
    let sep = [" in ", " of "].iter().filter_map(|s| hm_find(&hm, s)).min()?;
    let names_part = header[..sep].trim();
    let names_part = names_part
        .strip_prefix('(')
        .and_then(|n| n.strip_suffix(')'))
        .unwrap_or(names_part);
    let names: Vec<&str> = names_part.split(',').map(|n| n.trim()).collect();
    if names.len() < 2 || !names.iter().all(|n| is_ident(n)) {
        return None;
    }
    let iterable = header[sep + 4..].trim();
    let body = lower_with(&src[open + 1..close], counter);
    let tmp = format!("__it_{}", counter.next());
    // a dict iterates as (key, value) pairs here (`for k, v in d`); anything else is unchanged
    let mut out = format!("for {tmp} in __iter_pairs({iterable}) {{\n");
    for (k, n) in names.iter().enumerate() {
        out.push_str(&format!("{indent}  {n} = {tmp}[{k}]\n"));
    }
    out.push_str(body.trim_matches(|c| c == '\n' || c == '\r'));
    out.push_str(&format!("\n{indent}}}"));
    Some((out, close + 1))
}

fn hm_find(masked: &[u8], pat: &str) -> Option<usize> {
    let p = pat.as_bytes();
    let mut depth = 0i32;
    for i in 0..masked.len() {
        match masked[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            _ => {}
        }
        if depth == 0 && masked[i..].starts_with(p) {
            return Some(i);
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// private members

/// `private fn name(...)` and `private a, b` (a list of field names) inside a class make those members private to
/// that class: inside the class body every `.name` / `fn name` becomes a mangled name, so `obj.name` anywhere else
/// is a compile error (a subclass counts as "elsewhere"). Line numbers are unchanged. Returns `src` untouched when
/// there is no `private`.
pub fn check_private(src: &str) -> Result<String, crate::error::VmError> {
    if !crate::linemask::has(src, "private") {
        return Ok(src.to_string());
    }
    let m = mask(src);
    let line_of = |pos: usize| src[..pos.min(src.len())].matches('\n').count() + 1;
    let fail = |pos: usize, msg: String| {
        Err(crate::error::VmError::parse_error_simple(format!(
            "Line {}: {}",
            line_of(pos),
            msg
        )))
    };

    // class bodies: (name, open brace, close brace)
    let mut classes: Vec<(String, usize, usize)> = Vec::new();
    for i in 0..m.len() {
        if m[i] == b'c' && keyword_at(&m, i, "class") && at_statement_start(&m, i) {
            let p = skip_blanks(&m, i + 5);
            if let Some((name, q)) = read_ident(src, p) {
                if let Some(open) = find_block_open(&m, q) {
                    if let Some(close) = matching(&m, open) {
                        classes.push((name.to_string(), open, close));
                    }
                }
            }
        }
    }
    // edits: (start, end, replacement); private names per class index
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut privs: Vec<(usize, String)> = Vec::new();
    for (ci, (_, open, close)) in classes.iter().enumerate() {
        let mut i = *open + 1;
        while i < *close {
            if m[i] == b'p' && keyword_at(&m, i, "private") && at_statement_start(&m, i) {
                let after = skip_blanks(&m, i + 7);
                if after == i + 7 {
                    i += 1;
                    continue;
                }
                if keyword_at(&m, after, "fn") {
                    let q = skip_blanks(&m, after + 2);
                    match read_ident(src, q) {
                        Some((name, _)) => {
                            privs.push((ci, name.to_string()));
                            edits.push((i, after, String::new()));
                        }
                        None => return fail(i, "private fn needs a name".to_string()),
                    }
                    i = after;
                    continue;
                }
                let end = statement_end(&m, after);
                let mut names = Vec::new();
                for part in src[after..end].split(',') {
                    let n = part.trim();
                    if !is_ident(n) {
                        return fail(
                            i,
                            format!(
                                "private expects `fn name(...)` or a list of field names, got `{}`",
                                src[i..end].trim()
                            ),
                        );
                    }
                    names.push(n.to_string());
                }
                for n in names {
                    privs.push((ci, n));
                }
                edits.push((i, end, String::new())); // the declaration line becomes empty
                i = end;
                continue;
            }
            i += 1;
        }
    }
    // rename inside the declaring class body
    for (ci, name) in &privs {
        let (cname, open, close) = &classes[*ci];
        let mangled = format!("_priv_{}_{}", cname, name);
        let mut p = *open + 1;
        while p + name.len() <= *close {
            if m[p..].starts_with(name.as_bytes())
                && (p + name.len() >= m.len() || !is_word(m[p + name.len()]))
                && p > 0
                && (m[p - 1] == b'.' || (p >= 3 && &m[p - 3..p] == b"fn "))
                && !edits.iter().any(|(s, e, _)| p >= *s && p < *e)
            {
                edits.push((p, p + name.len(), mangled.clone()));
                p += name.len();
            } else {
                p += 1;
            }
        }
    }
    // use outside the class
    for (ci, name) in &privs {
        let (cname, open, close) = &classes[*ci];
        let defined_elsewhere = {
            let needle = format!("fn {}", name);
            let this_dot = format!("this.{}", name);
            (0..m.len()).any(|p| {
                (p < *open || p > *close)
                    && ((m[p..].starts_with(needle.as_bytes()) && !is_word(*m.get(p + needle.len()).unwrap_or(&b' ')))
                        // another class's own field: `this.name` inside a different class body
                        || (m[p..].starts_with(this_dot.as_bytes())
                            && !is_word(*m.get(p + this_dot.len()).unwrap_or(&b' '))
                            && {
                                // an assignment (`this.name = ...`), not a read
                                let a = skip_blanks(&m, p + this_dot.len());
                                m.get(a) == Some(&b'=') && m.get(a + 1) != Some(&b'=')
                            }
                            && classes.iter().any(|(_, o, c)| p > *o && p < *c)))
            })
        };
        if defined_elsewhere {
            continue;
        }
        let mut p = 0usize;
        while p + name.len() < m.len() {
            if (p < *open || p > *close)
                && p > 0
                && m[p - 1] == b'.'
                && m[p..].starts_with(name.as_bytes())
                && !is_word(*m.get(p + name.len()).unwrap_or(&b' '))
            {
                return fail(
                    p,
                    format!("`{}` is private to class {} and cannot be used outside it", name, cname),
                );
            }
            p += 1;
        }
    }
    edits.sort_by_key(|e| e.0);
    let mut out = String::with_capacity(src.len());
    let mut last = 0usize;
    for (s, e, r) in edits {
        if s < last {
            continue;
        }
        out.push_str(&src[last..s]);
        out.push_str(&r);
        last = e;
    }
    out.push_str(&src[last..]);
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// macros

struct Macro {
    params: Vec<String>,
    body: String,
}

/// `macro name(a, b) { text }` defines a text template; `name!(x, y)` is replaced by the text with each parameter
/// word replaced by the argument text (not evaluated first, so a macro can wrap code: `macro twice(s) { s; s }`).
/// A one-line body used inside an expression is wrapped in parentheses. Macros are hygienic: names the body itself
/// introduces are renamed per expansion (`hygienic_body`), `$name` opts out. Expansion is limited to 16 levels (a macro that expands to itself stops there).
fn expand_macros(src: &str) -> Option<(String, Vec<usize>)> {
    if !crate::linemask::has(src, "macro") {
        return None;
    }
    let m = mask(src);
    let mut macros: HashMap<String, Macro> = HashMap::new();
    let mut defs: Vec<(usize, usize)> = Vec::new();
    for i in 0..m.len() {
        if m[i] == b'm' && keyword_at(&m, i, "macro") && at_statement_start(&m, i) {
            let p = skip_blanks(&m, i + 5);
            if p == i + 5 {
                continue;
            }
            let (name, q) = match read_ident(src, p) {
                Some(x) => x,
                None => continue,
            };
            let q = skip_blanks(&m, q);
            if q >= m.len() || m[q] != b'(' {
                continue;
            }
            let (close_p, open_b) = match matching(&m, q).map(|c| (c, skip_blanks(&m, c + 1))) {
                Some((c, b)) if b < m.len() && m[b] == b'{' => (c, b),
                _ => continue,
            };
            let close_b = match matching(&m, open_b) {
                Some(c) => c,
                None => continue,
            };
            let params: Vec<String> = src[q + 1..close_p]
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if !params.iter().all(|p| is_ident(p)) {
                continue;
            }
            macros.insert(
                name.to_string(),
                Macro {
                    params,
                    body: src[open_b + 1..close_b].trim().to_string(),
                },
            );
            defs.push((i, close_b + 1));
        }
    }
    if macros.is_empty() {
        return None;
    }
    let mut counter = 0usize;
    let mut out = crate::sourcemap::Rewriter::new(src);
    let mut copied = 0usize;
    let mut i = 0usize;
    while i < src.len() {
        if !src.is_char_boundary(i) {
            i += 1;
            continue;
        }
        if let Some(&(s, e)) = defs.iter().find(|d| d.0 == i) {
            out.copy(copied, s);
            out.replace(s, e, &"\n".repeat(src[s..e].matches('\n').count())); // keep the line count
            copied = e;
            i = e;
            continue;
        }
        if is_word(m[i]) && (i == 0 || !is_word(m[i - 1])) {
            let mut j = i;
            while j < m.len() && is_word(m[j]) {
                j += 1;
            }
            if m.get(j) == Some(&b'!') && m.get(j + 1) == Some(&b'(') && macros.contains_key(&src[i..j]) {
                if let Some(close) = matching(&m, j + 1) {
                    let args = split_top_commas(&src[j + 2..close]);
                    let indent = indent_of(src, i);
                    let expanded = expand_one(
                        &macros[&src[i..j]],
                        &args,
                        &macros,
                        &indent,
                        at_statement_start(&m, i),
                        0,
                        &mut counter,
                    );
                    out.copy(copied, i);
                    out.replace(i, close + 1, &expanded);
                    copied = close + 1;
                    i = close + 1;
                    continue;
                }
            }
            i = j;
            continue;
        }
        i += 1;
    }
    out.copy(copied, src.len());
    Some(out.finish())
}

/// An argument that is an expression is wrapped in parentheses, so `square!(3 + 1)` means `(3 + 1) * (3 + 1)`;
/// a statement (an assignment, a block, several lines) is passed through unchanged.
fn protect_arg(arg: &str) -> String {
    let a = arg.trim();
    let m = mask(a);
    let simple = a.is_empty() || m.iter().all(|&c| is_word(c) || c == b'.' || c == b'"' || c == b'\'');
    let mut assigns = false;
    for i in 0..m.len() {
        if m[i] == b'=' {
            let prev = if i > 0 { m[i - 1] } else { b' ' };
            let next = m.get(i + 1).copied().unwrap_or(b' ');
            if next != b'=' && !matches!(prev, b'=' | b'!' | b'<' | b'>') && next != b'>' {
                assigns = true;
            }
        }
    }
    let blocky = m.iter().any(|&c| matches!(c, b'{' | b'\n' | b';'));
    if simple || assigns || blocky || (a.starts_with('(') && matching(&m, 0) == Some(a.len() - 1)) {
        a.to_string()
    } else {
        format!("({a})")
    }
}

const HYGIENE_KEYWORDS: &[&str] = &[
    "if", "else", "while", "for", "in", "fn", "return", "let", "const", "var", "class", "try", "catch", "finally",
    "throw", "match", "switch", "case", "default", "do", "break", "continue", "this", "self", "true", "false", "null",
    "new", "import", "from", "as", "with", "and", "or", "not", "is", "yield", "await", "async", "enum", "super",
    "private", "static",
];

fn prev_nonblank(m: &[u8], i: usize) -> Option<u8> {
    m[..i].iter().rev().find(|c| !c.is_ascii_whitespace()).copied()
}

fn word_end(m: &[u8], i: usize) -> usize {
    let mut j = i;
    while j < m.len() && is_word(m[j]) {
        j += 1;
    }
    j
}

/// The names a macro body introduces itself: assignments at statement start, `let`/`const`/`var`, `for` variables
/// (also the init of `for (i = 0; ...)`), `catch e`, and parameters of `fn(...)` and `(a, b) => ...` lambdas.
fn introduced_names(body: &str, m: &[u8]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let mut add = |s: &str| {
        if is_ident(s) && !HYGIENE_KEYWORDS.contains(&s) && !found.iter().any(|f| f == s) {
            found.push(s.to_string());
        }
    };
    let mut i = 0;
    while i < m.len() {
        if !(is_word(m[i]) && (i == 0 || !is_word(m[i - 1]))) {
            if m[i] == b'(' {
                if let Some(c) = matching(m, i) {
                    let after = skip_blanks(m, c + 1);
                    if m.get(after) == Some(&b'=') && m.get(after + 1) == Some(&b'>') {
                        for p in body[i + 1..c].split(',') {
                            add(p.trim());
                        }
                    }
                }
            }
            i += 1;
            continue;
        }
        let j = word_end(m, i);
        let w = &body[i..j];
        let q = skip_blanks(m, j);
        match w {
            "let" | "const" | "var" | "catch" => {
                if let Some((n, _)) = read_ident(body, q) {
                    add(n);
                }
            }
            "for" => {
                if m.get(q) == Some(&b'(') {
                    let r = skip_blanks(m, q + 1);
                    if let Some((n, e)) = read_ident(body, r) {
                        if m.get(skip_blanks(m, e)) == Some(&b'=') {
                            add(n);
                        }
                    }
                } else {
                    let mut r = q;
                    let mut names: Vec<&str> = Vec::new();
                    while let Some((n, e)) = read_ident(body, r) {
                        if n == "in" {
                            break;
                        }
                        names.push(n);
                        r = skip_blanks(m, e);
                        if m.get(r) == Some(&b',') {
                            r = skip_blanks(m, r + 1);
                        } else {
                            break;
                        }
                    }
                    if read_ident(body, r).map(|x| x.0) == Some("in") {
                        for n in names {
                            add(n);
                        }
                    }
                }
            }
            "fn" => {
                let mut r = q;
                if let Some((_, e)) = read_ident(body, r) {
                    r = skip_blanks(m, e);
                }
                if m.get(r) == Some(&b'(') {
                    if let Some(c) = matching(m, r) {
                        for p in body[r + 1..c].split(',') {
                            add(p.split('=').next().unwrap_or("").trim());
                        }
                    }
                }
            }
            _ => {
                if at_statement_start(m, i)
                    && m.get(q) == Some(&b'=')
                    && !matches!(m.get(q + 1), Some(b'=') | Some(b'>'))
                {
                    add(w);
                }
            }
        }
        i = j;
    }
    found
}

/// Hygiene: every name the macro body introduces (not a parameter) gets a unique name for this expansion
/// (`_m3__tmp`), so it can neither capture nor clobber a caller variable. Free names (globals, functions, builtins),
/// member names after `.`, dict keys and string text are left alone; `{expr}` inside `f"..."` is renamed too.
/// `$name` in the body is an intentional capture: the `$` is dropped and the name is left as the caller sees it.
fn hygienic_body(body: &str, params: &[String], n: usize) -> String {
    let m = mask(body);
    let names: Vec<String> = introduced_names(body, &m)
        .into_iter()
        .filter(|x| !params.contains(x))
        .collect();
    if names.is_empty() && !body.contains('$') {
        return body.to_string();
    }
    let rename = |at: usize, end: usize, m: &[u8], key_check: bool| -> Option<String> {
        let w = &body[at..end];
        if !names.iter().any(|x| x == w) || m[at].is_ascii_digit() {
            return None;
        }
        if at > 0 && matches!(m[at - 1], b'.' | b'$') {
            return None;
        }
        if key_check
            && m.get(skip_blanks(m, end)) == Some(&b':')
            && matches!(prev_nonblank(m, at), Some(b'{') | Some(b','))
        {
            return None;
        }
        Some(format!("_m{n}__{w}"))
    };
    let mut out = String::new();
    let mut last = 0usize;
    let mut in_str = false;
    let mut i = 0usize;
    while i < body.len() {
        if !body.is_char_boundary(i) {
            i += 1;
            continue;
        }
        let c = m[i];
        if c == b'"' || c == b'`' {
            if !in_str && c == b'"' && i > 0 && matches!(m[i - 1], b'f' | b'k') && (i < 2 || !is_word(m[i - 2])) {
                // an interpolated string: rename inside its `{...}` parts (raw text, the mask hides them)
                let close = m[i + 1..]
                    .iter()
                    .position(|&x| x == b'"')
                    .map(|p| p + i + 1)
                    .unwrap_or(m.len());
                let raw = body.as_bytes();
                let mut k = i + 1;
                let mut depth = 0u32;
                while k < close {
                    if depth == 0 && raw[k] == b'{' && raw.get(k + 1) == Some(&b'{') {
                        k += 2;
                        continue;
                    }
                    if raw[k] == b'{' {
                        depth += 1;
                    } else if raw[k] == b'}' && depth > 0 {
                        depth -= 1;
                    } else if depth > 0 && is_word(raw[k]) && !is_word(raw[k - 1]) {
                        let e = word_end(raw, k).min(close);
                        if let Some(r) = rename(k, e, raw, false) {
                            out.push_str(&body[last..k]);
                            out.push_str(&r);
                            last = e;
                        }
                        k = e;
                        continue;
                    }
                    k += 1;
                }
                i = (close + 1).min(body.len());
                continue;
            }
            in_str = !in_str;
            i += 1;
            continue;
        }
        if in_str {
            i += 1;
            continue;
        }
        if c == b'$' && m.get(i + 1).map_or(false, |&x| is_word(x) && !x.is_ascii_digit()) {
            out.push_str(&body[last..i]);
            last = i + 1;
            i = word_end(&m, i + 1);
            continue;
        }
        if is_word(c) && (i == 0 || !is_word(m[i - 1])) {
            let e = word_end(&m, i);
            if let Some(r) = rename(i, e, &m, true) {
                out.push_str(&body[last..i]);
                out.push_str(&r);
                last = e;
            }
            i = e;
            continue;
        }
        i += 1;
    }
    out.push_str(&body[last..]);
    out
}

fn expand_one(
    mac: &Macro,
    args: &[String],
    all: &HashMap<String, Macro>,
    indent: &str,
    statement: bool,
    depth: u32,
    counter: &mut usize,
) -> String {
    *counter += 1;
    let mut text = hygienic_body(&mac.body, &mac.params, *counter);
    for (k, p) in mac.params.iter().enumerate() {
        let arg = args.get(k).map(|s| s.as_str()).unwrap_or("null");
        text = replace_word(&text, p, &protect_arg(arg));
    }
    if depth < 16 {
        // expand macros used inside the expansion
        let m = mask(&text);
        let mut out = String::new();
        let mut last = 0usize;
        let mut i = 0usize;
        while i < text.len() {
            if text.is_char_boundary(i) && is_word(m[i]) && (i == 0 || !is_word(m[i - 1])) {
                let mut j = i;
                while j < m.len() && is_word(m[j]) {
                    j += 1;
                }
                if m.get(j) == Some(&b'!') && m.get(j + 1) == Some(&b'(') {
                    if let (Some(inner), Some(close)) = (all.get(&text[i..j]), matching(&m, j + 1)) {
                        let a = split_top_commas(&text[j + 2..close]);
                        out.push_str(&text[last..i]);
                        out.push_str(&expand_one(
                            inner,
                            &a,
                            all,
                            indent,
                            at_statement_start(&m, i),
                            depth + 1,
                            counter,
                        ));
                        last = close + 1;
                        i = close + 1;
                        continue;
                    }
                }
                i = j;
                continue;
            }
            i += 1;
        }
        out.push_str(&text[last..]);
        text = out;
    }
    if statement {
        // several statements: one per line at the caller's indentation (`;` separates statements in the body)
        let parts: Vec<String> = text
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        parts.join(&format!("\n{indent}"))
    } else if text.contains('\n') {
        text
    } else {
        format!("({})", text.trim())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_map_follows_lowered_constructs() {
        let s = "a = 1\nmatch a {\n  1 => foo()\n  _ => bar()\n}\nz = 2\n";
        let (out, map) = lower_mapped(s);
        assert_eq!(map.len(), crate::sourcemap::line_count(&out), "{out}");
        let line_of = |needle: &str| out.split('\n').position(|l| l.contains(needle)).unwrap();
        assert_eq!(map[line_of("a = 1")], 0, "{out}");
        assert_eq!(map[line_of("foo()")], 2, "{out}");
        assert_eq!(map[line_of("bar()")], 3, "{out}");
        assert_eq!(map[line_of("z = 2")], 5, "{out}");
        // a do-while: the body keeps its own lines, the trailing statement its own
        let s = "n = 0\ndo {\n  n = n + 1\n  work(n)\n} while n < 3\nafter()\n";
        let (out, map) = lower_mapped(s);
        assert_eq!(map.len(), crate::sourcemap::line_count(&out), "{out}");
        let line_of = |needle: &str| out.split('\n').position(|l| l.contains(needle)).unwrap();
        assert_eq!(map[line_of("work(n)")], 3, "{out}");
        assert_eq!(map[line_of("after()")], 5, "{out}");
    }

    #[test]
    fn plain_source_is_unchanged() {
        let s = "x = 1\nfor i in range(3) {\n  println(i)\n}\nwhile x < 3 {\n  x = x + 1\n}\n";
        assert_eq!(lower(s), s);
    }

    #[test]
    fn match_becomes_an_if_chain() {
        let out =
            lower("match x {\n  1 => println(\"one\")\n  2 | 3 => println(\"few\")\n  _ => println(\"other\")\n}\n");
        assert!(out.contains("__m_0 = x"), "{out}");
        assert!(out.contains("if (__m_0 == 1)"), "{out}");
        assert!(out.contains("else if (__m_0 == 2) || (__m_0 == 3)"), "{out}");
        assert!(out.contains("else {"), "{out}");
        assert!(!out.contains("=>"), "{out}");
    }

    #[test]
    fn match_binding_and_guard() {
        let out = lower("match v {\n  n if n > 9 => big(n)\n  _ => small()\n}\n");
        assert!(out.contains("if (__m_0 > 9)"), "{out}");
        assert!(out.contains("n = __m_0"), "{out}");
    }

    #[test]
    fn match_as_identifier_or_call_is_left_alone() {
        let s = "match = 5\nr = match(a, b)\n";
        assert_eq!(lower(s), s);
    }

    #[test]
    fn switch_has_no_fallthrough_and_drops_trailing_break() {
        let out = lower("switch x {\n  case 1:\n    a()\n    break\n  case 2, 3:\n    b()\n  default:\n    c()\n}\n");
        assert!(out.contains("if (__s_0 == 1)"), "{out}");
        assert!(out.contains("(__s_0 == 2) || (__s_0 == 3)"), "{out}");
        assert!(!out.contains("break"), "{out}");
        assert!(out.contains("else {"), "{out}");
    }

    #[test]
    fn do_while_tests_at_the_top_after_the_first_pass() {
        let out = lower("do {\n  i = i + 1\n} while i < 3\nprintln(i)\n");
        assert!(out.contains("while true {"), "{out}");
        assert!(out.contains("if !(i < 3)"), "{out}");
        assert!(out.contains("println(i)"), "{out}");
    }

    #[test]
    fn c_style_for_with_and_without_parentheses() {
        for header in ["for (i = 0; i < 4; i++) {", "for i = 0; i < 4; i++ {"] {
            let out = lower(&format!("{header}\n  t = t + i\n}}\n"));
            assert!(out.contains("i = 0\n"), "{out}");
            assert!(out.contains("while true {"), "{out}");
            assert!(out.contains("i++"), "{out}");
            assert!(out.contains("if !(i < 4)"), "{out}");
        }
    }

    #[test]
    fn for_destructuring() {
        let out = lower("for i, x in enumerate(xs) {\n  println(i)\n}\n");
        assert!(out.contains("for __it_0 in __iter_pairs(enumerate(xs)) {"), "{out}");
        assert!(out.contains("i = __it_0[0]"), "{out}");
        assert!(out.contains("x = __it_0[1]"), "{out}");
    }

    #[test]
    fn nested_constructs_and_strings() {
        let out = lower("match a {\n  1 => {\n    do {\n      n = n + 1\n    } while n < 2\n  }\n  _ => println(\"match x { 1 => 2 }\")\n}\n");
        assert!(out.contains("while true"), "{out}");
        assert!(out.contains("\"match x { 1 => 2 }\""), "{out}");
    }
}
