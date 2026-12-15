//! DuckDB inside Killer (`--features duckdb`): the engine behind `db_open("duckdb:...")`.
//!
//! DuckDB's SQL can read and write files and fetch extensions, which would walk around Killer's capability checks. So
//! external access is only switched on when the running script may read files, write files and use the network (the
//! default), extensions are never auto-installed or auto-loaded, and the configuration is locked after opening.

use crate::parquet::{self, Column, ColumnData};
use crate::value::{SharedArray, SharedDict, Value};
use duckdb::types::{TimeUnit, Value as D};
use duckdb::{params_from_iter, Config, Connection};

pub struct Duck(Connection);

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn text(e: duckdb::Error) -> String {
    e.to_string()
}

/// An in-memory database, or the database file at `path` (created when missing).
pub fn open(path: Option<&str>) -> Result<Duck, String> {
    let caps = crate::security::current_capabilities();
    let external = caps.allow_file_read && caps.allow_file_write && caps.allow_network;
    let mut config = Config::default().enable_autoload_extension(false).map_err(text)?;
    if !external {
        config = config.enable_external_access(false).map_err(text)?;
    }
    let conn = match path {
        Some(p) => Connection::open_with_flags(p, config),
        None => Connection::open_in_memory_with_flags(config),
    }
    .map_err(text)?;
    conn.execute_batch("SET autoinstall_known_extensions = false; SET lock_configuration = true;")
        .map_err(text)?;
    Ok(Duck(conn))
}

fn param(v: &Value) -> Result<D, String> {
    Ok(match v {
        Value::Null => D::Null,
        Value::Bool(b) => D::Boolean(*b),
        Value::Number(n) if n.fract() == 0.0 && n.abs() < 9.2e18 => D::BigInt(*n as i64),
        Value::Number(n) => D::Double(*n),
        Value::Integer(i) => D::BigInt(*i),
        Value::BigInt(b) => match b.to_i64() {
            Some(n) => D::BigInt(n),
            None => D::HugeInt(
                b.to_decimal()
                    .parse::<i128>()
                    .map_err(|_| "an integer beyond 128 bits cannot be a SQL parameter".to_string())?,
            ),
        },
        Value::Str(s) => D::Text(s.to_string()),
        other => {
            return Err(format!(
                "a {} cannot be a SQL parameter (use numbers, strings, booleans and null)",
                other.type_name()
            ))
        }
    })
}

fn params(values: &[Value]) -> Result<Vec<D>, String> {
    values.iter().map(param).collect()
}

fn unit_nanos(unit: &TimeUnit, v: i64) -> i128 {
    match unit {
        TimeUnit::Second => i128::from(v) * 1_000_000_000,
        TimeUnit::Millisecond => i128::from(v) * 1_000_000,
        TimeUnit::Microsecond => i128::from(v) * 1_000,
        TimeUnit::Nanosecond => i128::from(v),
    }
}

/// `HH:MM:SS[.fraction]` of a time of day.
fn time_text(unit: &TimeUnit, v: i64) -> String {
    let t = parquet::timestamp_text(unit_nanos(unit, v).rem_euclid(86_400_000_000_000));
    t.split_once(' ').map_or(t.clone(), |(_, clock)| clock.to_string())
}

fn timestamp(unit: &TimeUnit, v: i64) -> Value {
    Value::Str(parquet::timestamp_text(unit_nanos(unit, v)).into())
}

fn hex(bytes: &[u8]) -> Value {
    let mut s = String::with_capacity(2 + bytes.len() * 2);
    s.push_str("0x");
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    Value::Str(s.into())
}

fn to_killer(v: D) -> Value {
    match v {
        D::Null => Value::Null,
        D::Boolean(b) => Value::Bool(b),
        D::TinyInt(n) => Value::Number(f64::from(n)),
        D::SmallInt(n) => Value::Number(f64::from(n)),
        D::Int(n) => Value::Number(f64::from(n)),
        D::BigInt(n) => crate::bigint_ops::from_i64(n),
        D::HugeInt(n) => crate::bigint_ops::from_i128(n),
        D::UHugeInt(n) => i128::try_from(n).map_or(Value::Number(n as f64), crate::bigint_ops::from_i128),
        D::UTinyInt(n) => Value::Number(f64::from(n)),
        D::USmallInt(n) => Value::Number(f64::from(n)),
        D::UInt(n) => Value::Number(f64::from(n)),
        D::UBigInt(n) => crate::bigint_ops::from_u64(n),
        D::Float(n) => Value::Number(f64::from(n)),
        D::Double(n) => Value::Number(n),
        D::Decimal(d) => d
            .to_string()
            .parse::<f64>()
            .map_or_else(|_| Value::Str(d.to_string().into()), Value::Number),
        D::Timestamp(unit, v) => timestamp(&unit, v),
        D::Date32(days) => Value::Str(parquet::date_text(i64::from(days)).into()),
        D::Time64(unit, v) => Value::Str(time_text(&unit, v).into()),
        D::Text(s) | D::Enum(s) => Value::Str(s.into()),
        D::Blob(b) | D::Geometry(b) => hex(&b),
        D::Interval { months, days, nanos } => Value::Str(format!("{months} months {days} days {nanos} ns").into()),
        D::List(items) | D::Array(items) => Value::Array(SharedArray::new(items.into_iter().map(to_killer).collect())),
        D::Struct(map) => Value::Dict(SharedDict::from_pairs(
            map.iter()
                .map(|(k, v)| (k.clone(), to_killer(v.clone())))
                .collect::<Vec<_>>(),
        )),
        D::Map(map) => Value::Array(SharedArray::new(
            map.iter()
                .map(|(k, v)| {
                    Value::Dict(SharedDict::from_pairs(vec![
                        ("key", to_killer(k.clone())),
                        ("value", to_killer(v.clone())),
                    ]))
                })
                .collect(),
        )),
        D::Union(inner) => to_killer(*inner),
        other => Value::Str(format!("{other:?}").into()),
    }
}

impl Duck {
    /// Runs one statement and returns the number of rows it changed.
    pub fn exec(&self, sql: &str, args: &[Value]) -> Result<f64, String> {
        let p = params(args)?;
        self.0.execute(sql, params_from_iter(p)).map(|n| n as f64).map_err(text)
    }

    /// Runs several statements separated by `;`.
    pub fn script(&self, sql: &str) -> Result<(), String> {
        self.0.execute_batch(sql).map_err(text)
    }

    /// The rows of a query as an array of dicts, columns in the order the query names them.
    pub fn query(&self, sql: &str, args: &[Value]) -> Result<Value, String> {
        let p = params(args)?;
        let mut stmt = self.0.prepare(sql).map_err(text)?;
        let mut rows = stmt.query(params_from_iter(p)).map_err(text)?;
        let names: Vec<String> = rows.as_ref().map(|s| s.column_names()).unwrap_or_default();
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(text)? {
            let mut pairs = Vec::with_capacity(names.len());
            for (i, name) in names.iter().enumerate() {
                let cell: D = row.get(i).map_err(text)?;
                pairs.push((name.clone(), to_killer(cell)));
            }
            out.push(Value::Dict(SharedDict::from_pairs(pairs)));
        }
        Ok(Value::Array(SharedArray::new(out)))
    }

    /// Creates `table` from Killer columns and fills it; returns the number of rows.
    pub fn load(&self, table: &str, columns: &[Column]) -> Result<f64, String> {
        let defs: Vec<String> = columns
            .iter()
            .map(|c| {
                let ty = match c.data {
                    ColumnData::Bool(_) => "BOOLEAN",
                    ColumnData::Int(_) => "BIGINT",
                    ColumnData::Double(_) => "DOUBLE",
                    ColumnData::Str(_) => "VARCHAR",
                };
                format!("{} {ty}", quote_ident(&c.name))
            })
            .collect();
        self.0
            .execute_batch(&format!("CREATE TABLE {} ({})", quote_ident(table), defs.join(", ")))
            .map_err(text)?;
        let rows = columns.first().map_or(0, |c| c.data.len());
        let mut appender = self.0.appender(table).map_err(text)?;
        for r in 0..rows {
            let row: Vec<D> = columns
                .iter()
                .map(|c| match &c.data {
                    ColumnData::Bool(v) => v[r].map_or(D::Null, D::Boolean),
                    ColumnData::Int(v) => v[r].map_or(D::Null, D::BigInt),
                    ColumnData::Double(v) => v[r].map_or(D::Null, D::Double),
                    ColumnData::Str(v) => v[r].clone().map_or(D::Null, D::Text),
                })
                .collect();
            appender
                .append_row(duckdb::appender_params_from_iter(row))
                .map_err(text)?;
        }
        appender.flush().map_err(text)?;
        Ok(rows as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::{CapabilityScopeGuard, CapabilitySet};

    fn copy_to(file: &std::path::Path) -> String {
        format!(
            "COPY (SELECT 1 AS a) TO '{}' (FORMAT csv)",
            file.display().to_string().replace('\\', "/")
        )
    }

    #[test]
    fn sql_cannot_reach_files_or_unlock_itself_when_the_script_may_not() {
        let _caps = CapabilityScopeGuard::install(CapabilitySet::restricted());
        let db = open(None).unwrap();
        let file = std::env::temp_dir().join(format!("killer_duck_cap_{}.csv", std::process::id()));
        let _ = std::fs::remove_file(&file);
        assert!(db.exec(&copy_to(&file), &[]).is_err());
        assert!(!file.exists());
        assert!(db.script("SET enable_external_access = true").is_err());
        assert!(db.script("INSTALL httpfs").is_err());
    }

    #[test]
    fn with_the_default_capabilities_sql_can_write_files() {
        let _caps = CapabilityScopeGuard::install(CapabilitySet::trusted_local());
        let db = open(None).unwrap();
        let file = std::env::temp_dir().join(format!("killer_duck_ok_{}.csv", std::process::id()));
        db.exec(&copy_to(&file), &[]).unwrap();
        assert!(file.exists());
        let _ = std::fs::remove_file(&file);
        assert!(
            db.script("SET enable_external_access = true").is_err(),
            "the configuration stays locked"
        );
    }

    fn fresh_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("killer_duck_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Runs a Killer script (`@DIR@` is a scratch directory); `assert_eq` in the script checks the results.
    fn run(tag: &str, src: &str) -> Result<(), String> {
        let dir = fresh_dir(tag);
        let src = src.replace("@DIR@", &dir.display().to_string().replace('\\', "/"));
        let result = crate::run_killer_source(&src).map_err(|e| e.to_string());
        let _ = std::fs::remove_dir_all(&dir);
        result
    }

    #[test]
    fn queries_parameters_types_and_nulls() {
        run(
            "types",
            r#"h = conn_open("duckdb:")
assert_eq(conn_engines()[1], "duckdb")
conn_exec(h, "CREATE TABLE people (id INTEGER, name VARCHAR, score DOUBLE, born DATE, ts TIMESTAMP, tags INTEGER[])")
assert_eq(conn_exec(h, "INSERT INTO people VALUES (?, ?, ?, DATE '2024-02-29', TIMESTAMP '2024-03-01 12:30:00.5', [1, 2])", [1, "ann", 1.5]), 1)
conn_exec(h, "INSERT INTO people VALUES (2, NULL, NULL, NULL, NULL, [])")
rows = conn_query(h, "SELECT * FROM people ORDER BY id")
assert_eq(len(rows), 2)
assert_eq(rows[0]["name"], "ann")
assert_eq(rows[0]["score"], 1.5)
assert_eq(rows[0]["born"], "2024-02-29")
assert_eq(rows[0]["ts"], "2024-03-01 12:30:00.5")
assert_eq(rows[0]["tags"], [1, 2])
assert_eq(rows[1]["name"], null)
assert_eq(len(rows[1]["tags"]), 0)
r = conn_query(h, "SELECT count(*) AS n, sum(id) AS total FROM people WHERE id >= ?", [1])
assert_eq(r[0]["n"], 2)
assert_eq(r[0]["total"], 3)
conn_script(h, "CREATE TABLE a (x INT); INSERT INTO a VALUES (1), (2); INSERT INTO a VALUES (3)")
assert_eq(conn_query(h, "SELECT sum(x) AS s FROM a")[0]["s"], 6)
conn_close(h)
"#,
        )
        .unwrap();
    }

    #[test]
    fn killer_tables_load_into_duckdb() {
        run(
            "load",
            r#"h = conn_open("duckdb:")
cols = {"city": ["a", "b", "a", "c"], "n": [1, 2, 3, null], "ok": [true, false, true, true]}
assert_eq(conn_load(h, "t", cols), 4)
r = conn_query(h, "SELECT city, sum(n) AS total FROM t GROUP BY city ORDER BY city")
assert_eq(len(r), 3)
assert_eq(r[0]["total"], 4)
assert_eq(r[1]["total"], 2)
assert_eq(r[2]["total"], null)
assert_eq(conn_load(h, "r", [{"k": 1, "v": "x"}, {"k": 2}]), 2)
r = conn_query(h, "SELECT k, v FROM r ORDER BY k")
assert_eq(r[0]["v"], "x")
assert_eq(r[1]["v"], null)
"#,
        )
        .unwrap();
    }

    #[test]
    fn parquet_files_go_both_ways_between_killer_and_duckdb() {
        run(
            "parquet",
            r#"parquet_write("@DIR@/ours.parquet", {"id": [1, 2, 3], "name": ["a", null, "héllo"], "score": [1.5, 2.5, null]})
h = conn_open("duckdb:")
r = conn_query(h, "SELECT id, name, score FROM read_parquet('@DIR@/ours.parquet') ORDER BY id")
assert_eq(len(r), 3)
assert_eq(r[2]["name"], "héllo")
assert_eq(r[1]["name"], null)
assert_eq(r[1]["score"], 2.5)
assert_eq(r[2]["score"], null)
conn_exec(h, "COPY (SELECT range AS id, 'g' || (range % 2) AS grp, range * 1.25 AS amount, DATE '2024-01-01' + range::INTEGER AS day FROM range(5)) TO '@DIR@/theirs.parquet' (FORMAT parquet)")
c = parquet_read_columns("@DIR@/theirs.parquet")
assert_eq(c["id"], [0, 1, 2, 3, 4])
assert_eq(c["grp"], ["g0", "g1", "g0", "g1", "g0"])
assert_eq(c["amount"], [0, 1.25, 2.5, 3.75, 5])
assert_eq(c["day"][4], "2024-01-05")
"#,
        )
        .unwrap();
    }

    #[test]
    fn a_database_file_persists_between_opens() {
        run(
            "persist",
            r#"h = conn_open("duckdb:@DIR@/kept.db")
conn_exec(h, "CREATE TABLE t (x INTEGER)")
conn_exec(h, "INSERT INTO t VALUES (41), (1)")
conn_close(h)
h = conn_open("duckdb:@DIR@/kept.db")
assert_eq(conn_query(h, "SELECT sum(x) AS s FROM t")[0]["s"], 42)
"#,
        )
        .unwrap();
    }

    #[test]
    fn errors_name_the_problem() {
        for (src, want) in [
            ("h = conn_open(\"duckdb:\")\nconn_query(h, \"SELEC 1\")", "conn_query:"),
            (
                "h = conn_open(\"duckdb:\")\nconn_query(h, \"SELECT ?\", [[1]])",
                "cannot be a SQL parameter",
            ),
            (
                "h = conn_open(\"duckdb:\")\nconn_close(h)\nconn_query(h, \"SELECT 1\")",
                "closed",
            ),
            ("conn_open(\"oracle://x\")", "unknown engine"),
        ] {
            let e = run("errors", src).unwrap_err();
            assert!(e.contains(want), "{src}: {e}");
        }
    }
}
