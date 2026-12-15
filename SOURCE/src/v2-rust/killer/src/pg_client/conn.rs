//! `conn_open("postgres://user:password@host:5432/db")`: the PostgreSQL side of the `conn_*` API, on the connection
//! table and the wire code of `pg_client` (plaintext, no TLS; see its docs). Differences from `pg_query`:
//!
//! * `?` placeholders are numbered into `$1`, `$2`, ... (outside quotes and comments) when the SQL has no `$n` of its
//!   own, so the same SQL works on every engine. Parameters go through the extended protocol as text, so values are
//!   never pasted into the SQL. Without parameters the simple protocol runs, so `conn_query` and `conn_exec` accept
//!   several statements and return the last result.
//! * `conn_query` returns an array of row dicts with values typed by the column's type OID: `bool` -> true/false,
//!   `int2`/`int4`/`int8`/`oid` -> number (an `int8` beyond 2^53 is an exact big integer so no digits are lost), `float4`/`float8`
//!   -> number, `numeric` -> number up to 15 digits and text beyond, `bytea` -> `0x..` hex text. Everything else
//!   (text, dates and times, uuid, json, arrays, ...) is the text PostgreSQL sends; NULL is null.
//! * `conn_exec` returns the affected rows of the command tag; `conn_script` runs the simple protocol and returns
//!   nothing; `conn_load` creates the table (BOOLEAN, BIGINT, DOUBLE PRECISION, TEXT) and fills it with multi-row
//!   parameterized INSERTs, in one transaction unless the connection is already inside one.

use super::*;
use crate::parquet::{Column, ColumnData};

/// Rows per INSERT in `conn_load`, bounded so a statement stays under the protocol's 32767 parameters.
const LOAD_BATCH_ROWS: usize = 500;
const LOAD_BATCH_PARAMS: usize = 30_000;

fn fail<T>(who: &str, msg: impl std::fmt::Display) -> Result<T, VmError> {
    Err(VmError::runtime_error(format!("{who}: {msg}")))
}

/// Re-labels a `pg_connect(): ...` configuration error as the `conn_*` function that failed.
fn retag(who: &str, e: VmError) -> VmError {
    match e {
        VmError::RuntimeError { message, .. } => {
            VmError::runtime_error(format!("{who}: {}", message.trim_start_matches("pg_connect(): ")))
        }
        other => other,
    }
}

/// Connects; returns the handle in `pg_client`'s connection table.
pub fn open(who: &str, url: &str) -> Result<u64, VmError> {
    crate::security::require_network()?;
    let cfg = config(&[Value::Str(url.into())]).map_err(|e| retag(who, e))?;
    let stream = connect(&cfg).map_err(|e| VmError::runtime_error(format!("{who}: {}", e.text())))?;
    let id = NEXT.with(|n| {
        let mut n = n.borrow_mut();
        let id = *n;
        *n += 1;
        id
    });
    CONNS.with(|c| {
        c.borrow_mut().insert(
            id,
            PgConn {
                stream: Some(stream),
                broken: None,
                timeout_ms: cfg.timeout_ms,
            },
        )
    });
    Ok(id)
}

pub fn close(id: u64) {
    let _ = dispatch("pg_close", &[Value::Number(id as f64)]);
}

fn run(who: &str, id: u64, sql: &str, params: Option<Vec<Option<String>>>) -> Result<QueryResult, VmError> {
    crate::security::require_network()?;
    if sql.as_bytes().contains(&0) {
        return fail(who, "the SQL contains a NUL character");
    }
    with_conn(id, who, |s, dl| match &params {
        None => simple_query(s, sql, dl),
        Some(p) => extended_query(s, sql, p, dl),
    })
}

/// The SQL and parameters in the form `run` takes; no parameters means the simple protocol.
fn bind(who: &str, sql: &str, args: &[Value]) -> Result<(String, Option<Vec<Option<String>>>), VmError> {
    if args.is_empty() {
        return Ok((sql.to_string(), None));
    }
    Ok((number_marks(sql), Some(params_text(args, who)?)))
}

pub fn exec(who: &str, id: u64, sql: &str, args: &[Value]) -> Result<Value, VmError> {
    let (sql, params) = bind(who, sql, args)?;
    let r = run(who, id, &sql, params)?;
    Ok(Value::Number(affected(&r.tag) as f64))
}

pub fn script(who: &str, id: u64, sql: &str) -> Result<Value, VmError> {
    run(who, id, sql, None).map(|_| Value::Null)
}

pub fn query(who: &str, id: u64, sql: &str, args: &[Value]) -> Result<Value, VmError> {
    let (sql, params) = bind(who, sql, args)?;
    let QueryResult {
        columns, oids, rows, ..
    } = run(who, id, &sql, params)?;
    let rows = rows
        .into_iter()
        .map(|row| {
            let pairs = columns
                .iter()
                .zip(row)
                .enumerate()
                .map(|(i, (name, cell))| {
                    let oid = oids.get(i).copied().unwrap_or(0);
                    (name.clone(), cell.map_or(Value::Null, |text| typed(oid, text)))
                })
                .collect();
            Value::Dict(SharedDict::from_pairs(pairs))
        })
        .collect();
    Ok(Value::Array(SharedArray::new(rows)))
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn cell(c: &Column, r: usize) -> Value {
    match &c.data {
        ColumnData::Bool(v) => v.get(r).copied().flatten().map_or(Value::Null, Value::Bool),
        ColumnData::Int(v) => v.get(r).copied().flatten().map_or(Value::Null, Value::Integer),
        ColumnData::Double(v) => v.get(r).copied().flatten().map_or(Value::Null, Value::Number),
        ColumnData::Str(v) => v
            .get(r)
            .and_then(Option::as_ref)
            .map_or(Value::Null, |s| Value::Str(s.as_str().into())),
    }
}

pub fn load(who: &str, id: u64, table: &str, columns: &[Column]) -> Result<Value, VmError> {
    if columns.is_empty() {
        return fail(who, "the table has no columns");
    }
    let rows = columns.first().map_or(0, |c| c.data.len());
    // an empty query only reports the transaction status: BEGIN would warn inside a transaction and COMMIT would
    // end the caller's own
    let own_transaction = run(who, id, "", None)?.status == b'I';
    if own_transaction {
        run(who, id, "BEGIN", None)?;
    }
    match fill(who, id, table, columns, rows) {
        Ok(()) => {
            if own_transaction {
                run(who, id, "COMMIT", None)?;
            }
            Ok(Value::Number(rows as f64))
        }
        Err(e) => {
            if own_transaction {
                let _ = run(who, id, "ROLLBACK", None);
            }
            Err(e)
        }
    }
}

fn fill(who: &str, id: u64, table: &str, columns: &[Column], rows: usize) -> Result<(), VmError> {
    let names: Vec<String> = columns.iter().map(|c| quote_ident(&c.name)).collect();
    let defs: Vec<String> = columns
        .iter()
        .zip(&names)
        .map(|(c, name)| {
            let ty = match c.data {
                ColumnData::Bool(_) => "BOOLEAN",
                ColumnData::Int(_) => "BIGINT",
                ColumnData::Double(_) => "DOUBLE PRECISION",
                ColumnData::Str(_) => "TEXT",
            };
            format!("{name} {ty}")
        })
        .collect();
    let table = quote_ident(table);
    run(who, id, &format!("CREATE TABLE {table} ({})", defs.join(", ")), None)?;
    let per_batch = (LOAD_BATCH_PARAMS / columns.len()).clamp(1, LOAD_BATCH_ROWS);
    let mut start = 0;
    while start < rows {
        let end = (start + per_batch).min(rows);
        let mut values = Vec::with_capacity((end - start) * columns.len());
        let mut groups = Vec::with_capacity(end - start);
        for r in start..end {
            let first = values.len();
            values.extend(columns.iter().map(|c| cell(c, r)));
            let marks: Vec<String> = (first + 1..=values.len()).map(|n| format!("${n}")).collect();
            groups.push(format!("({})", marks.join(", ")));
        }
        let sql = format!(
            "INSERT INTO {table} ({}) VALUES {}",
            names.join(", "),
            groups.join(", ")
        );
        run(who, id, &sql, Some(params_text(&values, who)?))?;
        start = end;
    }
    Ok(())
}

/// A text value of the column type `oid` as a Killer value (see the module docs for the mapping).
fn typed(oid: u32, text: String) -> Value {
    const BOOL: u32 = 16;
    const BYTEA: u32 = 17;
    const INT8: u32 = 20;
    const INT2: u32 = 21;
    const INT4: u32 = 23;
    const OID: u32 = 26;
    const FLOAT4: u32 = 700;
    const FLOAT8: u32 = 701;
    const NUMERIC: u32 = 1700;
    match oid {
        BOOL => match text.as_str() {
            "t" => Value::Bool(true),
            "f" => Value::Bool(false),
            _ => Value::Str(text.into()),
        },
        INT2 | INT4 | INT8 | OID => match text.parse::<i64>() {
            Ok(n) => crate::bigint_ops::from_i64(n),
            _ => Value::Str(text.into()),
        },
        FLOAT4 | FLOAT8 => text
            .parse::<f64>()
            .map_or_else(|_| Value::Str(text.into()), Value::Number),
        NUMERIC if text.bytes().filter(u8::is_ascii_digit).count() <= 15 => text
            .parse::<f64>()
            .map_or_else(|_| Value::Str(text.into()), Value::Number),
        // a long whole number keeps every digit as a big integer; a long fraction stays text
        NUMERIC => crate::bigint_ops::from_decimal_text(&text).unwrap_or_else(|| Value::Str(text.into())),
        BYTEA => match text.strip_prefix("\\x") {
            Some(hex) => Value::Str(format!("0x{hex}").into()),
            None => Value::Str(text.into()),
        },
        _ => Value::Str(text.into()),
    }
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80
}

/// The index just past the quoted string, quoted identifier, dollar-quoted string or comment that starts at `i`;
/// `i` itself when none starts there.
fn skip_quoted(b: &[u8], i: usize) -> usize {
    let n = b.len();
    match b.get(i) {
        Some(&q @ (b'\'' | b'"')) => {
            // E'...' takes backslash escapes
            let escapes = q == b'\'' && i > 0 && matches!(b[i - 1], b'e' | b'E') && (i < 2 || !is_ident(b[i - 2]));
            let mut j = i + 1;
            while j < n {
                if escapes && b[j] == b'\\' {
                    j += 2;
                } else if b[j] == q {
                    if b.get(j + 1) == Some(&q) {
                        j += 2;
                    } else {
                        return j + 1;
                    }
                } else {
                    j += 1;
                }
            }
            n
        }
        Some(b'-') if b.get(i + 1) == Some(&b'-') => b[i..].iter().position(|&c| c == b'\n').map_or(n, |p| i + p),
        Some(b'/') if b.get(i + 1) == Some(&b'*') => {
            let (mut j, mut depth) = (i + 2, 1);
            while j < n && depth > 0 {
                if b[j] == b'*' && b.get(j + 1) == Some(&b'/') {
                    depth -= 1;
                    j += 2;
                } else if b[j] == b'/' && b.get(j + 1) == Some(&b'*') {
                    depth += 1;
                    j += 2;
                } else {
                    j += 1;
                }
            }
            j.min(n)
        }
        Some(b'$') => {
            let mut j = i + 1;
            while j < n && is_ident(b[j]) {
                j += 1;
            }
            let tag_ok = j < n && b[j] == b'$' && !b.get(i + 1).is_some_and(u8::is_ascii_digit);
            if !tag_ok {
                return i;
            }
            let tag = &b[i..=j];
            let body = j + 1;
            b[body..]
                .windows(tag.len())
                .position(|w| w == tag)
                .map_or(n, |p| body + p + tag.len())
        }
        _ => i,
    }
}

/// `?` placeholders as `$1`, `$2`, ...; SQL that already has a `$n` is left alone (so jsonb's `?` operator survives).
fn number_marks(sql: &str) -> String {
    let b = sql.as_bytes();
    let mut out = String::with_capacity(sql.len() + 8);
    let (mut i, mut last, mut count) = (0, 0, 0);
    while i < b.len() {
        let j = skip_quoted(b, i);
        if j > i {
            i = j;
            continue;
        }
        match b[i] {
            b'$' if b.get(i + 1).is_some_and(u8::is_ascii_digit) => return sql.to_string(),
            b'?' => {
                count += 1;
                out.push_str(&sql[last..i]);
                out.push_str(&format!("${count}"));
                last = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push_str(&sql[last..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &Value) -> String {
        match v {
            Value::Str(t) => t.to_string(),
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn question_marks_become_numbered_parameters_outside_quotes() {
        assert_eq!(
            number_marks("SELECT ?, ? FROM t WHERE a = ?"),
            "SELECT $1, $2 FROM t WHERE a = $3"
        );
        assert_eq!(
            number_marks("SELECT '?', \"?\", E'\\'?', $q$ ? $q$, ? -- ?\n, /* ? /* ? */ ? */ ?"),
            "SELECT '?', \"?\", E'\\'?', $q$ ? $q$, $1 -- ?\n, /* ? /* ? */ ? */ $2"
        );
        assert_eq!(number_marks("SELECT 'it''s ?', ?"), "SELECT 'it''s ?', $1");
        assert_eq!(
            number_marks("SELECT doc ? 'k' FROM t WHERE id = $1"),
            "SELECT doc ? 'k' FROM t WHERE id = $1",
            "explicit $n placeholders are left alone"
        );
        assert_eq!(number_marks("SELECT 'é', ?, 'ü'"), "SELECT 'é', $1, 'ü'");
        assert_eq!(number_marks("SELECT $1$a"), "SELECT $1$a");
        assert_eq!(number_marks("SELECT 'unterminated ?"), "SELECT 'unterminated ?");
    }

    #[test]
    fn values_follow_the_column_type() {
        let t = |oid: u32, text: &str| typed(oid, text.to_string());
        assert_eq!(t(16, "t"), Value::Bool(true));
        assert_eq!(t(16, "f"), Value::Bool(false));
        assert_eq!(t(23, "-42"), Value::Number(-42.0));
        assert_eq!(t(21, "7"), Value::Number(7.0));
        assert_eq!(
            t(20, "9007199254740993"),
            crate::bigint_ops::from_i64(9_007_199_254_740_993),
            "an int8 beyond 2^53 is an exact big integer"
        );
        assert!(matches!(t(20, "9007199254740993"), Value::BigInt(_)));
        assert_eq!(t(20, "9007199254740992"), Value::Number(9007199254740992.0));
        assert_eq!(t(701, "1.5"), Value::Number(1.5));
        assert_eq!(t(1700, "12.50"), Value::Number(12.5));
        assert_eq!(s(&t(1700, "12345678901234567.89")), "12345678901234567.89");
        assert!(matches!(t(1700, "123456789012345678901234567890"), Value::BigInt(_)));
        assert_eq!(s(&t(17, "\\xdeadbeef")), "0xdeadbeef");
        assert_eq!(s(&t(25, "42")), "42", "text stays text");
        assert_eq!(s(&t(1082, "2024-02-29")), "2024-02-29");
        assert_eq!(s(&t(23, "not a number")), "not a number");
        assert!(matches!(t(701, "NaN"), Value::Number(n) if n.is_nan()));
    }
}
