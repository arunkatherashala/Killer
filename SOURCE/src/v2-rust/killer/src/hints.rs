//! Friendlier explanations for compile errors that have a well-known cause.

/// Byte offset of a `//` that starts a comment (not inside a string or backticks).
fn comment_start(line: &str) -> Option<usize> {
    let at = crate::linemask::comment_start(line)?;
    line[at..].starts_with("//").then_some(at)
}

/// True when `rest` (the text after `//`) reads like the right operand of a division
/// (`2`, `(n + 1)`, `step)`) rather than a sentence.
fn looks_like_operand(rest: &str) -> bool {
    let r = rest.trim();
    let Some(first) = r.chars().next() else { return false };
    if !(first.is_alphanumeric() || first == '_' || first == '(') {
        return false;
    }
    let chars: Vec<char> = r.chars().collect();
    // two words in a row ("first arg") means prose
    !chars
        .windows(3)
        .any(|w| w[0].is_alphanumeric() && w[1] == ' ' && w[2].is_alphanumeric())
}

/// If `line` looks like it used `//` as integer division (the comment swallowed an operand and
/// left brackets open or a dangling operator), return the explanation.
pub fn floor_division_hint(line: &str) -> Option<&'static str> {
    let at = comment_start(line)?;
    let before = &line[..at];
    let after = &line[at + 2..];
    if before.trim().is_empty() || !looks_like_operand(after) {
        return None;
    }
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    for c in before.chars() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => match c {
                '"' | '\'' | '`' => quote = Some(c),
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                _ => {}
            },
        }
    }
    let dangling = before
        .trim_end()
        .ends_with(['+', '-', '*', '/', '%', '=', ',', '<', '>', '&', '|']);
    if depth > 0 || dangling {
        Some("// starts a comment in Killer; use floor(a / b) for integer division")
    } else {
        None
    }
}

/// The message for a `//` that was meant as integer division.
pub const FLOOR_DIVISION_MESSAGE: &str = "// starts a comment in Killer; use floor(a / b) for integer division";

/// True when the text after a `//` reads like the right operand of a division: starts like an
/// operand and is not followed by a plain word (that would be prose: `// 2 steps left`).
fn operand_like(rest: &str) -> bool {
    let words: Vec<&str> = rest.split_whitespace().collect();
    let Some(first) = words.first() else { return false };
    let c = first.chars().next().unwrap();
    if !(c.is_alphanumeric() || c == '_' || c == '(') {
        return false;
    }
    !words
        .get(1)
        .is_some_and(|w| w.chars().next().is_some_and(|c| c.is_alphabetic()))
}

/// Keywords after which a `//` can only be a comment (they do not end an expression).
const NOT_EXPRESSION_END: &[&str] = &[
    "return", "else", "break", "continue", "try", "finally", "do", "then", "yield", "throw", "in", "of", "and", "or",
    "not", "if", "while", "for", "elif", "catch", "match", "switch", "case", "default", "fn", "kfn", "class", "let",
];

/// Scan a whole program for a `//` that is really floor division (`x // 2`), which would silently
/// become a comment. Returns the 1-based line of the first one.
///
/// Rule: a `//` is a comment when it starts a line, follows something that cannot end an
/// expression (an operator, `(`, `,`, a keyword), or is followed by prose (`// 2 steps left`,
/// `// TODO`). It is the mistake when an expression-ending token (name, number, `)`, `]`, string)
/// comes before it and an operand follows it: a number or `(` after the `//`, a lowercase name
/// glued to it (`a //b`), or a name that is already used earlier in the program (`a // b`).
/// `@lang { ... }` blocks are not Killer and are skipped.
pub fn silent_floor_division(source: &str) -> Option<usize> {
    let mut known: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut poly_depth = 0i32;
    let mut in_backtick = false;
    for (index, line) in source.lines().enumerate() {
        let trimmed = line.trim();
        if poly_depth > 0 {
            poly_depth += trimmed.matches('{').count() as i32 - trimmed.matches('}').count() as i32;
            continue;
        }
        if trimmed.starts_with('@') && trimmed.contains('{') {
            let open = trimmed.matches('{').count() as i32 - trimmed.matches('}').count() as i32;
            if open > 0 {
                poly_depth = open;
            }
            continue;
        }
        let b = line.as_bytes();
        let mut quote: Option<u8> = if in_backtick { Some(b'`') } else { None };
        let mut i = 0;
        let mut found: Option<usize> = None;
        // inside a string the plain text up to its quote or a backslash is skipped at once
        let mut run: Option<crate::linemask::StringRun> = None;
        while i < b.len() {
            let c = b[i];
            match quote {
                Some(q) if c != q && !(c == b'\\' && q != b'`') => {
                    i = run
                        .get_or_insert_with(|| crate::linemask::StringRun::new(q, q != b'`'))
                        .next_stop(line, i);
                    continue;
                }
                Some(q) => {
                    if c == b'\\' && q != b'`' {
                        i += 1;
                    } else if c == q {
                        quote = None;
                    }
                }
                None => {
                    if c == b'"' || c == b'\'' || c == b'`' {
                        quote = Some(c);
                        run = None;
                    } else if c == b'#' || (c == b'-' && b.get(i + 1) == Some(&b'-')) {
                        break;
                    } else if c == b'/' && b.get(i + 1) == Some(&b'/') {
                        found = Some(i);
                        break;
                    }
                }
            }
            i += 1;
        }
        in_backtick = quote == Some(b'`');
        let code_end = found.unwrap_or(line.len());
        let before = &line[..code_end];
        let flagged = found.is_some_and(|at| {
            let after = &line[at + 2..];
            let before_trim = before.trim_end();
            let last = before_trim.chars().last();
            let ends_expression =
                last.is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | ')' | ']' | '"' | '\''));
            let last_word: String = {
                let mut w: Vec<char> = before_trim
                    .chars()
                    .rev()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                w.reverse();
                w.into_iter().collect()
            };
            if !ends_expression || NOT_EXPRESSION_END.contains(&last_word.as_str()) {
                return false;
            }
            let spaced = after.starts_with(char::is_whitespace);
            let rest = after.trim();
            if !operand_like(rest) {
                return false;
            }
            let first = rest.chars().next().unwrap();
            if first.is_ascii_digit() || first == '(' {
                return true;
            }
            let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            if spaced {
                known.contains(&name)
            } else {
                first.is_lowercase() || first == '_'
            }
        });
        if flagged {
            return Some(index + 1);
        }
        // remember the names used so far (outside comments and strings)
        // (a string is skipped to its closing quote with memchr; it does not end the word around it)
        let mut word = String::new();
        let mut k = 0;
        let mut unterminated = false;
        while let Some(c) = before[k..].chars().next() {
            if c == '"' || c == '\'' {
                match before[k + 1..].find(c) {
                    Some(p) => k += 1 + p + 1,
                    None => {
                        unterminated = true;
                        break;
                    }
                }
                continue;
            }
            if c.is_alphanumeric() || c == '_' {
                word.push(c);
            } else if !word.is_empty() {
                known.insert(std::mem::take(&mut word));
            }
            k += c.len_utf8();
        }
        if !unterminated && !word.is_empty() {
            known.insert(word);
        }
    }
    None
}

/// Scan a program for a `"..."` or `'...'` string that is not closed on the line it starts on
/// (Killer strings are one line; `"""..."""`, `'''...'''` and backtick strings may span lines).
/// Returns the 1-based line where that string starts and its quote character. Comments
/// (`#` after whitespace, `//`, `--`) and `@lang { }` blocks are skipped. Only called after a
/// compile already failed, so it costs nothing on a program that compiles.
pub fn unterminated_string(source: &str) -> Option<(usize, char)> {
    let mut poly_depth = 0i32;
    // a multi-line string still open from an earlier line: its closing delimiter
    let mut open_multi: Option<&'static str> = None;
    for (index, line) in source.lines().enumerate() {
        let trimmed = line.trim();
        if open_multi.is_none() {
            if poly_depth > 0 {
                poly_depth += trimmed.matches('{').count() as i32 - trimmed.matches('}').count() as i32;
                continue;
            }
            if trimmed.starts_with('@') && trimmed.contains('{') {
                poly_depth = trimmed.matches('{').count() as i32 - trimmed.matches('}').count() as i32;
                continue;
            }
        }
        let b = line.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if let Some(delim) = open_multi {
                match line[i..].find(delim) {
                    Some(p) => {
                        i += p + delim.len();
                        open_multi = None;
                        continue;
                    }
                    None => break,
                }
            }
            let c = b[i];
            let comment = (c == b'#' && (i == 0 || b[i - 1].is_ascii_whitespace()))
                || ((c == b'/' || c == b'-') && b.get(i + 1) == Some(&c));
            if comment {
                break;
            }
            if c == b'`' {
                open_multi = Some("`");
                i += 1;
                continue;
            }
            if c == b'"' || c == b'\'' {
                if b.get(i + 1) == Some(&c) && b.get(i + 2) == Some(&c) {
                    open_multi = Some(if c == b'"' { "\"\"\"" } else { "'''" });
                    i += 3;
                    continue;
                }
                let mut j = i + 1;
                let mut closed = false;
                while j < b.len() {
                    if b[j] == b'\\' {
                        j += 2;
                        continue;
                    }
                    if b[j] == c {
                        closed = true;
                        break;
                    }
                    j += 1;
                }
                if !closed {
                    return Some((index + 1, c as char));
                }
                i = j + 1;
                continue;
            }
            i += 1;
        }
    }
    None
}

/// The message for a string literal that does not end on its line.
pub fn unterminated_string_message(quote: char) -> String {
    format!(
        "unterminated string literal: the {q} opened on this line is never closed (a {q}...{q} string must end on \
         the line it starts on; use triple quotes {q}{q}{q}...{q}{q}{q} for multi-line text, or \\n for a line break)",
        q = quote
    )
}

/// The message for a `x--` that was meant as a decrement.
pub const DECREMENT_MESSAGE: &str = "-- starts a comment in Killer, so `x--` would do nothing; write x -= 1";

/// Scan a whole program for a decrement written as `x--` (or `a[i]--;`), which would silently
/// become a comment and leave the variable unchanged (an endless loop in a `while`).
/// Returns the 1-based line of the first one. The mistake is a name, `)` or `]` with `--` glued
/// to it and nothing but `;` after. `x --` (with a space), `-- comment` lines, strings and `@lang`
/// blocks are untouched.
pub fn silent_decrement(source: &str) -> Option<usize> {
    let mut poly_depth = 0i32;
    let mut in_backtick = false;
    for (index, line) in source.lines().enumerate() {
        let trimmed = line.trim();
        if poly_depth > 0 {
            poly_depth += trimmed.matches('{').count() as i32 - trimmed.matches('}').count() as i32;
            continue;
        }
        if !in_backtick && trimmed.starts_with('@') && trimmed.contains('{') {
            poly_depth = trimmed.matches('{').count() as i32 - trimmed.matches('}').count() as i32;
            continue;
        }
        let b = line.as_bytes();
        let mut quote: Option<u8> = if in_backtick { Some(b'`') } else { None };
        let mut i = 0;
        // inside a string the plain text up to its quote or a backslash is skipped at once
        let mut run: Option<crate::linemask::StringRun> = None;
        while i < b.len() {
            let c = b[i];
            match quote {
                Some(q) if c != q && !(c == 92 && q != b'`') => {
                    i = run
                        .get_or_insert_with(|| crate::linemask::StringRun::new(q, q != b'`'))
                        .next_stop(line, i);
                    continue;
                }
                Some(q) => {
                    if c == 92 && q != b'`' {
                        i += 1;
                    } else if c == q {
                        quote = None;
                    }
                }
                None => {
                    if c == b'"' || c == 39 || c == b'`' {
                        quote = Some(c);
                        run = None;
                    } else if (c == b'#' && (i == 0 || b[i - 1].is_ascii_whitespace()))
                        || (c == b'/' && b.get(i + 1) == Some(&b'/'))
                    {
                        break;
                    } else if c == b'-' && b.get(i + 1) == Some(&b'-') {
                        let glued =
                            i > 0 && (b[i - 1].is_ascii_alphanumeric() || matches!(b[i - 1], b'_' | b')' | b']'));
                        let rest = line[i + 2..].trim();
                        if glued && (rest.is_empty() || rest == ";") {
                            return Some(index + 1);
                        }
                        break; // any other `--` starts a comment
                    }
                }
            }
            i += 1;
        }
        in_backtick = quote == Some(b'`');
    }
    None
}

/// Names other languages (and earlier guesses) use for a Killer builtin: `now_ms` is too far from
/// `time_ms` for an edit-distance match.
const ALIASES: &[(&str, &str)] = &[
    ("now_ms", "time_ms"),
    ("millis", "time_ms"),
    ("current_time_ms", "time_ms"),
    ("print_line", "println"),
    ("puts", "println"),
    ("length", "len"),
];

/// Levenshtein distance between two names.
pub fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = if ca == *cb {
                diagonal
            } else {
                1 + diagonal.min(above).min(row[j])
            };
            diagonal = above;
        }
    }
    row[b.len()]
}

/// The closest of `candidates` to the unknown `name`, when it is near enough to be a typo (about one
/// edit per three letters, at most three), or a known alias for a builtin among the candidates.
pub fn closest_name<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let limit = (name.chars().count() / 3).clamp(1, 3);
    let mut best: Option<(&str, usize)> = None;
    let mut alias: Option<&str> = None;
    for candidate in candidates {
        if candidate == name {
            continue;
        }
        if ALIASES.iter().any(|(from, to)| *from == name && *to == candidate) {
            alias = Some(candidate);
        }
        let dist = edit_distance(name, candidate);
        if dist <= limit && best.is_none_or(|(_, d)| dist < d) {
            best = Some((candidate, dist));
        }
    }
    alias.or(best.map(|(c, _)| c))
}

/// ` -- did you mean 'x'?` for an unknown function, or an empty string when nothing is close.
pub fn did_you_mean<'a>(name: &str, candidates: impl IntoIterator<Item = &'a str>) -> String {
    closest_name(name, candidates).map_or_else(String::new, |c| format!(" -- did you mean `{c}`?"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_distance_counts_single_character_edits() {
        assert_eq!(edit_distance("", ""), 0);
        assert_eq!(edit_distance("abc", "abc"), 0);
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        assert_eq!(edit_distance("", "abc"), 3);
        assert_eq!(edit_distance("héllo", "hello"), 1);
    }

    #[test]
    fn closest_name_suggests_typos_and_aliases_only() {
        let names = ["time_ms", "println", "helper_one", "len"];
        assert_eq!(closest_name("helper_on", names), Some("helper_one"));
        assert_eq!(closest_name("printn", names), Some("println"));
        assert_eq!(closest_name("now_ms", names), Some("time_ms"));
        assert_eq!(closest_name("totally_different", names), None);
        // a short name must not match everything within three edits
        assert_eq!(closest_name("ab", names), None);
        assert_eq!(did_you_mean("zzz_zzz", names), "");
        assert_eq!(did_you_mean("printn", names), " -- did you mean `println`?");
    }
    #[test]
    fn unterminated_strings_are_found_on_their_starting_line() {
        assert_eq!(unterminated_string("x = 1\ns = \"abc\ndef\"\n"), Some((2, '"')));
        assert_eq!(unterminated_string("s = 'it\n"), Some((1, '\'')));
        assert_eq!(
            unterminated_string("s = \"a\\\"b\"\n# don't\nt = \"\"\"x\ny\"\"\"\n// it's\nu = `p\nq`\n"),
            None
        );
        assert_eq!(unterminated_string("@python {\nprint('x)\n}\n"), None);
        assert_eq!(unterminated_string("x = 1 -- it's\n"), None);
    }

    #[test]
    fn silent_floor_division_is_found() {
        assert_eq!(silent_floor_division("x = 10\ny = x // 2\n"), Some(2));
        assert_eq!(silent_floor_division("mid = (lo + hi) // 2"), Some(1));
        assert_eq!(silent_floor_division("a = 7\nb = 2\nc = a // b\n"), Some(3));
        assert_eq!(silent_floor_division("n = 9\nh = n //2\n"), Some(2));
        assert_eq!(silent_floor_division("h = xs[1] // (k + 1)"), Some(1));
    }

    #[test]
    fn comments_are_not_flagged_by_the_floor_division_scan() {
        assert_eq!(silent_floor_division("// whole line\nx = 1 // set x\n"), None);
        assert_eq!(silent_floor_division("x = 1 // 2 items\n"), None);
        assert_eq!(silent_floor_division("x = 1 //TODO later\n"), None);
        assert_eq!(silent_floor_division("x = 1 // increment\n"), None);
        assert_eq!(silent_floor_division("return // nothing\n"), None);
        assert_eq!(silent_floor_division("s = \"a // b\"\n"), None);
        assert_eq!(silent_floor_division("f(a, // first\n  b)\n"), None);
        assert_eq!(silent_floor_division("@python {\n  x = 4 // 2\n}\n"), None);
        assert_eq!(silent_floor_division("# 4 // 2\n"), None);
    }

    #[test]
    fn detects_floor_division_that_left_brackets_open() {
        assert!(floor_division_hint("x = (a // 2) + 1").is_some());
        assert!(floor_division_hint("fn half(n) { return n // 2 }").is_some());
        assert!(floor_division_hint("mid = (lo + hi) // 2").is_none()); // balanced: nothing broke
    }

    #[test]
    fn ordinary_comments_are_not_flagged() {
        assert!(floor_division_hint("fn f(a, // first arg").is_none());
        assert!(floor_division_hint("x = (1 + // sum of the parts").is_none());
        assert!(floor_division_hint("// just a comment").is_none());
        assert!(floor_division_hint("s = \"a // b\" + (1").is_none());
    }

    #[test]
    fn prefixed_single_quote_strings_hide_their_slashes() {
        // `//` inside f'..' / k'..' is string text, not a comment, so no false hint even with a bracket open
        assert!(floor_division_hint("s = (f'a//b2'").is_none());
        assert!(floor_division_hint("s = (k'a//b2'").is_none());
        assert!(floor_division_hint("s = f'a//b'").is_none());
        // a real floor division after such a string still gets the hint
        assert!(floor_division_hint("x = (f'ab' + a // 2").is_some());
        assert!(floor_division_hint("x = (n // 2").is_some());
    }
}
