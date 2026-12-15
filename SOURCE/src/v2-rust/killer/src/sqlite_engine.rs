//! SQLite inside Killer (`--features sqlite`): the engine behind `conn_open("sqlite:...")`.
//!
//! SQLite's SQL can reach files (`ATTACH`, `VACUUM INTO`), which would walk around Killer's capability checks. A file
//! database is only opened when the running script may read and write files, and otherwise the database is in memory
//! with `ATTACH` (and the `temp_store_directory` pragma) refused by an authorizer and `VACUUM` refused outright (SQLite
//! switches the authorizer off while it vacuums). Extension loading is not compiled in.

use crate::parquet::{Column, ColumnData};
use crate::value::{SharedArray, SharedDict, Value};
use rusqlite::config::DbConfig;
use rusqlite::hooks::{AuthAction, Authorization};
use rusqlite::types::{Value as S, ValueRef};
use rusqlite::{params_from_iter, Connection, OpenFlags};

pub struct Lite {
    conn: Connection,
    /// whether the script may read and write files, so its SQL may too
    files: bool,
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn text(e: rusqlite::Error) -> String {
    e.to_string()
}

/// An in-memory database, or the database file at `path` (created when missing; needs file capabilities).
pub fn open(path: Option<&str>) -> Result<Lite, String> {
    let caps = crate::security::current_capabilities();
    let files = caps.allow_file_read && caps.allow_file_write;
    let mut conn = match path {
        Some(_) if !files => return Err("a SQLite database file needs the file read and write capabilities".into()),
        Some(p) => Connection::open_with_flags(
            p,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        ),
        None => Connection::open_in_memory(),
    }
    .map_err(text)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)
        .map_err(text)?;
    if !files {
        conn.authorizer(Some(|ctx: rusqlite::hooks::AuthContext<'_>| match ctx.action {
            AuthAction::Attach { .. } => Authorization::Deny,
            AuthAction::Pragma { pragma_name, .. }
                if pragma_name.eq_ignore_ascii_case("temp_store_directory")
                    || pragma_name.eq_ignore_ascii_case("data_store_directory") =>
            {
                Authorization::Deny
            }
            _ => Authorization::Allow,
        }))
        .map_err(text)?;
    }
    Ok(Lite { conn, files })
}

/// True when `sql` has the bare word VACUUM outside quotes and comments.
fn mentions_vacuum(sql: &str) -> bool {
    let b = sql.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            q @ (b'\'' | b'"' | b'`') => {
                i += 1;
                while i < b.len() && b[i] != q {
                    i += 1;
                }
                i += 1;
            }
            b'[' => {
                while i < b.len() && b[i] != b']' {
                    i += 1;
                }
                i += 1;
            }
            b'-' if b.get(i + 1) == Some(&b'-') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i < b.len() && !(b[i] == b'*' && b.get(i + 1) == Some(&b'/')) {
                    i += 1;
                }
                i += 2;
            }
            c if c.is_ascii_alphanumeric() || c == b'_' => {
                let start = i;
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                if sql[start..i].eq_ignore_ascii_case("vacuum") {
                    return true;
                }
            }
            _ => i += 1,
        }
    }
    false
}

fn param(v: &Value) -> Result<S, String> {
    Ok(match v {
        Value::Null => S::Null,
        Value::Bool(b) => S::Integer(i64::from(*b)),
        Value::Number(n) if n.fract() == 0.0 && n.abs() < 9.2e18 => S::Integer(*n as i64),
        Value::Number(n) => S::Real(*n),
        Value::Integer(i) => S::Integer(*i),
        Value::BigInt(b) => S::Integer(
            b.to_i64()
                .ok_or_else(|| "an integer beyond 64 bits cannot be a SQL parameter".to_string())?,
        ),
        Value::Str(s) => S::Text(s.to_string()),
        other => {
            return Err(format!(
                "a {} cannot be a SQL parameter (use numbers, strings, booleans and null)",
                other.type_name()
            ))
        }
    })
}

fn params(values: &[Value]) -> Result<Vec<S>, String> {
    values.iter().map(param).collect()
}

fn hex(bytes: &[u8]) -> Value {
    let mut s = String::with_capacity(2 + bytes.len() * 2);
    s.push_str("0x");
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    Value::Str(s.into())
}

/// Integers beyond 2^53 come back as exact big integers, so no digit is lost.
fn to_killer(v: ValueRef<'_>) -> Value {
    match v {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => crate::bigint_ops::from_i64(i),
        ValueRef::Real(f) => Value::Number(f),
        ValueRef::Text(t) => Value::Str(String::from_utf8_lossy(t).into_owned().into()),
        ValueRef::Blob(b) => hex(b),
    }
}

impl Lite {
    fn guard(&self, sql: &str) -> Result<(), String> {
        if !self.files && mentions_vacuum(sql) {
            return Err("VACUUM can write files, so it needs the file read and write capabilities".into());
        }
        Ok(())
    }

    /// Runs one statement and returns the number of rows it changed.
    pub fn exec(&self, sql: &str, args: &[Value]) -> Result<f64, String> {
        self.guard(sql)?;
        let p = params(args)?;
        self.conn
            .execute(sql, params_from_iter(p))
            .map(|n| n as f64)
            .map_err(text)
    }

    /// Runs several statements separated by `;`.
    pub fn script(&self, sql: &str) -> Result<(), String> {
        self.guard(sql)?;
        self.conn.execute_batch(sql).map_err(text)
    }

    /// The rows of a query as an array of dicts, columns in the order the query names them.
    pub fn query(&self, sql: &str, args: &[Value]) -> Result<Value, String> {
        self.guard(sql)?;
        let p = params(args)?;
        let mut stmt = self.conn.prepare(sql).map_err(text)?;
        let names: Vec<String> = stmt.column_names().map(str::to_string).collect();
        let mut rows = stmt.query(params_from_iter(p)).map_err(text)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(text)? {
            let mut pairs = Vec::with_capacity(names.len());
            for (i, name) in names.iter().enumerate() {
                pairs.push((name.clone(), to_killer(row.get_ref(i).map_err(text)?)));
            }
            out.push(Value::Dict(SharedDict::from_pairs(pairs)));
        }
        Ok(Value::Array(SharedArray::new(out)))
    }

    /// Creates `table` from Killer columns and fills it in one savepoint; returns the number of rows.
    pub fn load(&self, table: &str, columns: &[Column]) -> Result<f64, String> {
        if columns.is_empty() {
            return Err("the table has no columns".into());
        }
        self.conn.execute_batch("SAVEPOINT killer_load").map_err(text)?;
        match self.fill(table, columns) {
            Ok(rows) => {
                self.conn.execute_batch("RELEASE killer_load").map_err(text)?;
                Ok(rows as f64)
            }
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK TO killer_load; RELEASE killer_load");
                Err(e)
            }
        }
    }

    fn fill(&self, table: &str, columns: &[Column]) -> Result<usize, String> {
        let defs: Vec<String> = columns
            .iter()
            .map(|c| {
                let ty = match c.data {
                    ColumnData::Bool(_) => "BOOLEAN",
                    ColumnData::Int(_) => "INTEGER",
                    ColumnData::Double(_) => "REAL",
                    ColumnData::Str(_) => "TEXT",
                };
                format!("{} {ty}", quote_ident(&c.name))
            })
            .collect();
        self.conn
            .execute_batch(&format!("CREATE TABLE {} ({})", quote_ident(table), defs.join(", ")))
            .map_err(text)?;
        let rows = columns.first().map_or(0, |c| c.data.len());
        let marks = vec!["?"; columns.len()].join(", ");
        let mut insert = self
            .conn
            .prepare(&format!("INSERT INTO {} VALUES ({marks})", quote_ident(table)))
            .map_err(text)?;
        for r in 0..rows {
            let row: Vec<S> = columns
                .iter()
                .map(|c| match &c.data {
                    ColumnData::Bool(v) => v[r].map_or(S::Null, |b| S::Integer(i64::from(b))),
                    ColumnData::Int(v) => v[r].map_or(S::Null, S::Integer),
                    ColumnData::Double(v) => v[r].map_or(S::Null, S::Real),
                    ColumnData::Str(v) => v[r].clone().map_or(S::Null, S::Text),
                })
                .collect();
            insert.execute(params_from_iter(row)).map_err(text)?;
        }
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::{CapabilityScopeGuard, CapabilitySet};

    fn fresh_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("killer_sqlite_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sql_path(file: &std::path::Path) -> String {
        file.display().to_string().replace('\\', "/")
    }

    #[test]
    fn sql_cannot_reach_files_when_the_script_may_not() {
        let _caps = CapabilityScopeGuard::install(CapabilitySet::restricted());
        assert!(open(Some("never.db")).is_err());
        let db = open(None).unwrap();
        let dir = fresh_dir("denied");
        let attached = dir.join("a.db");
        let vacuumed = dir.join("v.db");
        let e = db
            .script(&format!("ATTACH DATABASE '{}' AS other", sql_path(&attached)))
            .unwrap_err();
        assert!(e.contains("not authorized"), "{e}");
        assert!(db.script("ATTACH ':memory:' AS other").is_err());
        assert!(db
            .script(&format!("VACUUM INTO '{}'", sql_path(&vacuumed)))
            .unwrap_err()
            .contains("VACUUM"));
        assert!(db.script("/* c */ vacuum").is_err());
        assert!(db.script("PRAGMA temp_store_directory = 'x'").is_err());
        assert!(db.exec("SELECT load_extension('x')", &[]).is_err());
        db.script("CREATE TABLE \"vacuum\" (x); INSERT INTO \"vacuum\" VALUES ('vacuum')")
            .unwrap();
        assert!(!attached.exists() && !vacuumed.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn with_the_default_capabilities_files_work() {
        let _caps = CapabilityScopeGuard::install(CapabilitySet::trusted_local());
        let dir = fresh_dir("files");
        let file = dir.join("kept.db");
        {
            let db = open(Some(&sql_path(&file))).unwrap();
            db.script("CREATE TABLE t (x INTEGER); INSERT INTO t VALUES (41), (1)")
                .unwrap();
            let other = dir.join("other.db");
            db.script(&format!("ATTACH DATABASE '{}' AS o", sql_path(&other)))
                .unwrap();
        }
        let db = open(Some(&sql_path(&file))).unwrap();
        let rows = db.query("SELECT sum(x) AS s FROM t", &[]).unwrap();
        match rows {
            Value::Array(a) => assert_eq!(a.to_vec().len(), 1),
            other => panic!("rows should be an array, got {other:?}"),
        }
        db.script(&format!("VACUUM INTO '{}'", sql_path(&dir.join("copy.db"))))
            .unwrap();
        assert!(dir.join("copy.db").exists());
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Runs a Killer script; `assert_eq` in the script checks the results.
    fn run(src: &str) -> Result<(), String> {
        crate::run_killer_source(src).map_err(|e| e.to_string())
    }

    #[test]
    fn queries_parameters_types_and_nulls() {
        run(r#"h = conn_open("sqlite:")
conn_exec(h, "CREATE TABLE people (id INTEGER, name TEXT, score REAL, pic BLOB)")
assert_eq(conn_exec(h, "INSERT INTO people VALUES (?, ?, ?, x'00ff10')", [1, "ann", 1.5]), 1)
assert_eq(conn_exec(h, "INSERT INTO people VALUES (?, NULL, NULL, NULL)", [2]), 1)
conn_exec(h, "INSERT INTO people VALUES (3, ?, ?, NULL)", ["bo", true])
rows = conn_query(h, "SELECT id, name, score, pic FROM people ORDER BY id")
assert_eq(len(rows), 3)
assert_eq(rows[0]["name"], "ann")
assert_eq(rows[0]["score"], 1.5)
assert_eq(rows[0]["pic"], "0x00ff10")
assert_eq(rows[1]["name"], null)
assert_eq(rows[1]["pic"], null)
assert_eq(rows[2]["score"], 1)
assert_eq(keys(rows[0]), ["id", "name", "score", "pic"])
r = conn_query(h, "SELECT count(*) AS n, sum(id) AS total FROM people WHERE id >= ?", [2])
assert_eq(r[0]["n"], 2)
assert_eq(r[0]["total"], 5)
assert_eq(conn_query(h, "SELECT 9007199254740993 AS big")[0]["big"], 9007199254740993n)
assert_eq(type(conn_query(h, "SELECT 9007199254740993 AS big")[0]["big"]), "bigint")
assert_eq(conn_query(h, "SELECT ? AS big", [9223372036854775807n])[0]["big"], 9223372036854775807n)
assert_eq(conn_query(h, "SELECT 5 AS small")[0]["small"], 5)
conn_script(h, "CREATE TABLE a (x INT); INSERT INTO a VALUES (1), (2); INSERT INTO a VALUES (3)")
assert_eq(conn_query(h, "SELECT sum(x) AS s FROM a")[0]["s"], 6)
conn_close(h)
"#)
        .unwrap();
    }

    #[test]
    fn killer_tables_load_into_sqlite_atomically() {
        run(r#"h = conn_open("sqlite::memory:")
cols = {"city": ["a", "b", "a", "c"], "n": [1, 2, 3, null], "ok": [true, false, true, true]}
assert_eq(conn_load(h, "t", cols), 4)
r = conn_query(h, "SELECT city, sum(n) AS total FROM t GROUP BY city ORDER BY city")
assert_eq(len(r), 3)
assert_eq(r[0]["total"], 4)
assert_eq(r[2]["total"], null)
assert_eq(conn_query(h, "SELECT ok FROM t ORDER BY rowid")[1]["ok"], 0)
assert_eq(conn_load(h, "r", [{"k": 1, "v": "x"}, {"k": 2}]), 2)
r = conn_query(h, "SELECT k, v FROM r ORDER BY k")
assert_eq(r[0]["v"], "x")
assert_eq(r[1]["v"], null)
try {
  conn_load(h, "t", cols)
} catch e {
  println("exists")
}
assert_eq(conn_query(h, "SELECT count(*) AS n FROM t")[0]["n"], 4)
"#)
        .unwrap();
    }

    #[test]
    fn errors_name_the_problem() {
        for (src, want) in [
            ("h = conn_open(\"sqlite:\")\nconn_query(h, \"SELEC 1\")", "conn_query:"),
            (
                "h = conn_open(\"sqlite:\")\nconn_query(h, \"SELECT ?\", [[1]])",
                "cannot be a SQL parameter",
            ),
            (
                "h = conn_open(\"sqlite:\")\nconn_close(h)\nconn_query(h, \"SELECT 1\")",
                "closed",
            ),
        ] {
            let e = run(src).unwrap_err();
            assert!(e.contains(want), "{src}: {e}");
        }
    }
}
