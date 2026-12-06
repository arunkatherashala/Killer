//! Structural limits checked before compilation.
//!
//! The compiler works on text and re-scans an expression at every level of nesting, so its cost
//! grows with the *product* of nesting depth and expression length (and its native recursion with
//! the depth). Real programs never come close to the limits below, but a hostile or generated
//! input (`((((...))))`, a 100,000-term sum, 500 nested lambdas) would otherwise take minutes or
//! overflow the native stack. They are refused up front with a clear error instead.

use crate::error::VmError;

/// Deepest nesting of `(`, `[` and `{` (blocks, calls, literals and lambdas all count).
pub const MAX_NESTING: usize = 200;
/// Most binary operators in one operand sequence (between commas / brackets / statement ends).
pub const MAX_OPERATORS: usize = 1000;
/// Deepest recursion of the expression compiler. [`MAX_NESTING`] bounds brackets, but prefix words
/// (`not not ... x`, `await await ...`), chained conditionals (`a if c else b if d else ...`) and
/// lambdas whose bodies hold more lambdas (`|a| x = |a| x = ...`) recurse without any bracket; with
/// no bound they overflowed the native stack. 200 nested brackets inside an operator use about 400
/// levels, so real code stays far below this; at roughly 50 KB per level (debug build) the limit fits
/// the 128 MB stack of `spawn` threads, where `eval` compiles too.
pub const MAX_EXPR_DEPTH: usize = 1000;

thread_local! {
    static EXPR_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// One level of expression-compiler recursion; the level is given back on drop (also on `?` and unwinding).
#[derive(Debug)]
pub struct ExprDepth(());

impl ExprDepth {
    pub fn enter(line: usize) -> Result<ExprDepth, VmError> {
        let d = EXPR_DEPTH.with(|c| c.get());
        if d >= MAX_EXPR_DEPTH {
            return Err(VmError::parse_error_simple(format!(
                "Line {line}: expression is nested too deeply (more than {MAX_EXPR_DEPTH} levels of operators, conditionals or lambdas)"
            )));
        }
        EXPR_DEPTH.with(|c| c.set(d + 1));
        Ok(ExprDepth(()))
    }
}

impl Drop for ExprDepth {
    fn drop(&mut self) {
        EXPR_DEPTH.with(|c| c.set(c.get().saturating_sub(1)));
    }
}

fn too_long(line: usize) -> VmError {
    VmError::parse_error_simple(format!(
        "Line {line}: expression is too long (more than {MAX_OPERATORS} operators in one expression); split it into several statements"
    ))
}

/// Check `source` against the structural limits. Strings and comments are ignored.
///
/// Operators counted per expression: arithmetic, bitwise, comparison (`<`, `>`, `==`, `!=`),
/// `&&` / `||` / `and` / `or`, `??`, `?` and the `else` of inline conditionals. Runs of the prefix
/// words `not` / `await` are limited like runs of `!` / `~`. The compiler splits chains of them by rescanning the
/// rest of the text, so an unbounded `a and b and c ...` chain was quadratic (8000 terms: 25 s).
/// The count restarts at every statement: at `;`, `,`, and at a line end that does not continue
/// the expression (inside `{ }` blocks too, so a long function body is not one expression).
pub fn check_source(source: &str) -> Result<(), VmError> {
    let masked = crate::lambda::mask(source);
    let mut depth: usize = 0;
    // operator count of each open group; the last entry is the group being scanned
    let mut counts: Vec<usize> = vec![0];
    // true for a `{` group that is a block (not a dict literal): its lines are separate statements
    let mut braces: Vec<bool> = vec![true];
    let mut line = 1usize;
    let mut prev: u8 = b'\n'; // previous non-space byte
    let mut prefix_run = 0usize; // length of the current run of `!` / `~`
                                 // length of the current run of the prefix words `not` / `await` (`not not not x`): each one is
                                 // a level of compiler recursion without a bracket
    let mut word_run = 0usize;
    // a line ended: restart the count unless the next token continues the expression
    let mut pending_reset = false;
    let (mut wbuf, mut wlen) = ([0u8; 5], 0usize);
    let mut at = 0usize;
    while at < masked.len() {
        let c = masked[at];
        // within a run of `_` (the masked contents of a string) each further byte only lengthens the current
        // word, so the run is skipped at once: a multi-megabyte literal is not walked through the full step
        if c == b'_' && prev == b'_' && !pending_reset {
            let run = masked[at..]
                .iter()
                .position(|&x| x != b'_')
                .unwrap_or(masked.len() - at);
            wlen += run;
            at += run;
            continue;
        }
        at += 1;
        // `and` / `or` as whole words
        if c.is_ascii_alphanumeric() || c == b'_' {
            if wlen < 5 {
                wbuf[wlen] = c;
            }
            wlen += 1;
        } else {
            if wlen > 0 {
                if (wlen == 3 && wbuf[..3] == *b"not") || (wlen == 5 && wbuf == *b"await") {
                    word_run += 1;
                    if word_run > MAX_NESTING {
                        return Err(VmError::parse_error_simple(format!(
                            "Line {line}: too many `not` / `await` in a row (limit {MAX_NESTING})"
                        )));
                    }
                } else {
                    word_run = 0;
                }
            }
            // `else` of an inline conditional (`a if c else b if d else ...`) chains like an operator;
            // after a block's `}` (statement `if` / `else`) the count has just restarted
            if (wlen == 3 && wbuf[..3] == *b"and")
                || (wlen == 2 && wbuf[..2] == *b"or")
                || (wlen == 4 && wbuf[..4] == *b"else")
            {
                if let Some(last) = counts.last_mut() {
                    *last += 1;
                    if *last > MAX_OPERATORS {
                        return Err(too_long(line));
                    }
                }
            }
            wlen = 0;
        }
        if c == b'\n' {
            line += 1;
            let continues = matches!(
                prev,
                b'+' | b'-' | b'*' | b'/' | b'%' | b'<' | b'>' | b'&' | b'|' | b'^' | b'=' | b'?' | b'(' | b'[' | b','
            );
            if depth == 0 {
                counts[0] = 0;
                pending_reset = false;
            } else if !continues && braces.last() == Some(&true) {
                pending_reset = true;
            }
            prev = b'\n';
            continue;
        }
        if matches!(c, b' ' | b'\t' | b'\r') {
            continue;
        }
        if !(c.is_ascii_alphanumeric() || c == b'_') {
            word_run = 0;
        }
        if pending_reset {
            pending_reset = false;
            if !matches!(
                c,
                b'+' | b'*' | b'/' | b'%' | b'<' | b'>' | b'&' | b'|' | b'^' | b'?' | b'.' | b','
            ) {
                if let Some(last) = counts.last_mut() {
                    *last = 0;
                }
            }
        }
        // postfix chains (`a.b.c`, `x[0][1]`, `f(1)(2)`) are split one link at a time as well
        let postfix_link = match c {
            b'.' => prev.is_ascii_alphabetic() || matches!(prev, b')' | b']' | b'_'),
            b'[' | b'(' => matches!(prev, b')' | b']'),
            _ => false,
        };
        if postfix_link {
            if let Some(last) = counts.last_mut() {
                *last += 1;
                if *last > MAX_OPERATORS {
                    return Err(too_long(line));
                }
            }
        }
        match c {
            b'(' | b'[' | b'{' => {
                depth += 1;
                if depth > MAX_NESTING {
                    return Err(VmError::parse_error_simple(format!(
                        "Line {line}: nesting is too deep (more than {MAX_NESTING} levels of brackets, blocks or lambdas)"
                    )));
                }
                counts.push(0);
                // `{` after an operand (`)`, a word, `else`) opens a block; after `=`, `(`, `,`, an
                // operator or at the start of a statement it is a dict literal
                braces.push(
                    c == b'{'
                        && !matches!(
                            prev,
                            b'=' | b'('
                                | b'['
                                | b','
                                | b':'
                                | b'+'
                                | b'-'
                                | b'*'
                                | b'/'
                                | b'%'
                                | b'<'
                                | b'>'
                                | b'&'
                                | b'|'
                                | b'^'
                                | b'?'
                                | b'!'
                                | b'~'
                        ),
                );
            }
            b')' | b']' | b'}' => {
                if depth > 0 {
                    depth -= 1;
                    counts.pop();
                    // a finished block ends the statement that opened it (`} else if x == 1 {`
                    // chains must not add up across branches)
                    if braces.pop() == Some(true) && c == b'}' {
                        if let Some(last) = counts.last_mut() {
                            *last = 0;
                        }
                    }
                }
            }
            b'!' | b'~' => {
                prefix_run = if prev == c { prefix_run + 1 } else { 1 };
                if prefix_run > MAX_NESTING {
                    return Err(VmError::parse_error_simple(format!(
                        "Line {line}: too many `{}` operators in a row (limit {MAX_NESTING})",
                        c as char
                    )));
                }
            }
            b',' | b';' => {
                if let Some(last) = counts.last_mut() {
                    *last = 0;
                }
            }
            b'+' | b'-' | b'*' | b'/' | b'%' | b'<' | b'>' | b'&' | b'|' | b'^' | b'?' | b'=' => {
                let operand_before =
                    prev.is_ascii_alphanumeric() || matches!(prev, b')' | b']' | b'}' | b'_' | b'"' | b'\'' | b'`');
                // `==` and `!=` count at their second character; a lone `=` is an assignment
                let counts_here = if c == b'=' {
                    matches!(prev, b'=' | b'!')
                } else {
                    operand_before
                };
                if counts_here {
                    if let Some(last) = counts.last_mut() {
                        *last += 1;
                        if *last > MAX_OPERATORS {
                            return Err(too_long(line));
                        }
                    }
                }
            }
            _ => {}
        }
        prev = c;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_code_passes() {
        assert!(check_source("fn f(a, b) {\n  return (a + b) * [1, 2, -3][0]\n}\nx = f(1, 2) - 4\n").is_ok());
        let long_literal = format!(
            "x = [{}]\n",
            (0..100_000).map(|i| format!("-{i}")).collect::<Vec<_>>().join(", ")
        );
        assert!(check_source(&long_literal).is_ok());
    }

    #[test]
    fn long_function_bodies_and_logical_chains() {
        // 3000 statements with an operator each, in one block: not one expression
        let body: String = (0..3000)
            .map(|i| {
                format!(
                    "  a = a + {i}
"
                )
            })
            .collect();
        assert!(check_source(&format!(
            "fn f(a) {{
{body}  return a
}}
"
        ))
        .is_ok());
        // but one endless logical chain is refused, whatever the spelling
        for join in [" and ", " or ", " && ", " || ", " == ", " ?? "] {
            let e = check_source(&format!(
                "x = {}
",
                vec!["a"; 3000].join(join)
            ))
            .unwrap_err()
            .to_string();
            assert!(e.contains("expression is too long"), "{join}: {e}");
        }
        // postfix chains count too
        assert!(check_source(&format!(
            "x = d{}
",
            ".a".repeat(3000)
        ))
        .is_err());
        assert!(check_source(&format!(
            "x = d{}
",
            "[0]".repeat(3000)
        ))
        .is_err());
        assert!(check_source(&format!(
            "x = d{}
",
            ".a".repeat(100)
        ))
        .is_ok());
        assert!(check_source(
            "x = 1.5 + 2.25
y = a.b(c)[0].d
"
        )
        .is_ok());
        // across lines, a continuation does not restart the count
        let chain: String = (0..3000)
            .map(|_| {
                "  a +
"
            })
            .collect();
        assert!(check_source(&format!(
            "fn f(a) {{
  x = {chain}  1
}}
"
        ))
        .is_err());
    }

    #[test]
    fn deep_nesting_is_refused() {
        let src = format!("x = {}1{}\n", "(".repeat(300), ")".repeat(300));
        let e = check_source(&src).unwrap_err().to_string();
        assert!(e.contains("nesting is too deep"), "{e}");
        assert!(check_source(&format!("x = {}1{}\n", "(".repeat(150), ")".repeat(150))).is_ok());
    }

    #[test]
    fn prefix_word_runs_and_conditional_chains_are_refused() {
        // fuzz_smoke: `not not ... x` / `await await ...` recursed once per word with no bracket
        for w in ["not ", "await "] {
            let e = check_source(&format!("x = {}1\n", w.repeat(5000)))
                .unwrap_err()
                .to_string();
            assert!(e.contains("in a row"), "{w}: {e}");
            assert!(check_source(&format!("x = {}1\n", w.repeat(150))).is_ok(), "{w}");
            // separated by other tokens they are no run
            assert!(
                check_source(&format!("x = {}1\n", format!("{w}a and ").repeat(400))).is_ok(),
                "{w}"
            );
        }
        assert!(check_source("nothing = not notable\nawaited = await f()\n").is_ok());
        let e = check_source(&format!("x = {}1\n", "1 if c else ".repeat(3000)))
            .unwrap_err()
            .to_string();
        assert!(e.contains("expression is too long"), "{e}");
        // a statement `if` / `else if` chain is not one expression
        let chain: String = (0..3000)
            .map(|i| format!("if a == {i} {{\n  x = 1\n}} else "))
            .collect();
        assert!(check_source(&format!("fn f(a) {{\n{chain}{{\n  x = 2\n}}\n}}\n")).is_ok());
    }

    #[test]
    fn expression_depth_is_bounded_and_given_back() {
        let mut held = Vec::new();
        for _ in 0..MAX_EXPR_DEPTH {
            held.push(ExprDepth::enter(1).unwrap());
        }
        assert!(ExprDepth::enter(7)
            .unwrap_err()
            .to_string()
            .contains("Line 7: expression is nested too deeply"));
        held.clear();
        assert!(ExprDepth::enter(1).is_ok());
    }

    #[test]
    fn endless_operator_chains_are_refused() {
        let src = format!("x = {}\n", vec!["1"; 5000].join(" + "));
        let e = check_source(&src).unwrap_err().to_string();
        assert!(e.contains("expression is too long"), "{e}");
        assert!(check_source(&format!("x = {}\n", vec!["1"; 500].join(" + "))).is_ok());
    }

    #[test]
    fn long_prefix_operator_chains_are_refused() {
        let e = check_source(&format!(
            "x = {}true
",
            "!".repeat(5000)
        ))
        .unwrap_err()
        .to_string();
        assert!(e.contains("in a row"), "{e}");
        assert!(check_source(
            "x = !!!true
y = a != b
"
        )
        .is_ok());
    }

    #[test]
    fn strings_and_comments_do_not_count() {
        let s = format!("x = \"{}\"\n// {}\n", "(".repeat(1000), "+ ".repeat(5000));
        assert!(check_source(&s).is_ok());
    }
}
