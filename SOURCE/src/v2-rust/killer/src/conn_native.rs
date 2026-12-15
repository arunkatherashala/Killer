//! `conn_*` builtins: one API over the databases Killer can talk to.
//!
//! * `h = conn_open(url)`: `"duckdb:"` or `"duckdb::memory:"` (in memory), `"duckdb:/path/to/file.db"` (needs a build
//!   with `--features duckdb`), `"sqlite:"` / `"sqlite::memory:"` / `"sqlite:/path/to/file.db"` (needs
//!   `--features sqlite`), `"postgres://user:password@host:5432/db"` (or `postgresql://`; plaintext, no TLS; see
//!   `pg_client::conn`), `"mysql://user:password@host:3306/db"` (MySQL / MariaDB over the network, see
//!   `mysql_client`), `"sql:"` / `"sql:/path/to/file"` (Killer's own `sql_*` engine).
//! * `conn_query(h, sql, params?)` -> array of row dicts, `conn_exec(h, sql, params?)` -> rows changed (one
//!   statement), `conn_script(h, sql)` -> several statements, `conn_load(h, "table", data)` -> creates a table from a
//!   dict of columns or an array of row dicts, `conn_close(h)`, `conn_engines()` -> the engines this build has.
//!
//! `params` fill the `?` placeholders. A handle belongs to the thread that opened it. (`db_open` and friends are the
//! older key-value store; these names are separate.)

use crate::error::VmError;
use crate::value::{SharedArray, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::mem::ManuallyDrop;

const NAMES: &[&str] = &[
    "conn_open",
    "conn_exec",
    "conn_script",
    "conn_query",
    "conn_load",
    "conn_close",
    "conn_engines",
];

enum Conn {
    /// Killer's own engine, by its `sql_open` handle
    Own(Value),
    /// a MySQL / MariaDB server (`mysql://` or `mariadb://`), over the wire protocol in `mysql_client`
    Mysql(crate::mysql_client::MysqlConn),
    #[cfg(feature = "duckdb")]
    Duck(crate::duckdb_engine::Duck),
    #[cfg(feature = "sqlite")]
    Lite(crate::sqlite_engine::Lite),
    /// PostgreSQL, by its handle in `pg_client`'s connection table
    Pg(u64),
}

thread_local! {
    // `ManuallyDrop`: a connection still open when its thread ends is not dropped by the thread-local destructor.
    // That destructor runs under the Windows loader lock, and DuckDB's shutdown waits for its worker threads, which
    // need that lock to exit: the process never ended. `conn_close` drops a connection in normal code.
    static CONNS: RefCell<HashMap<u64, ManuallyDrop<Conn>>> = RefCell::new(HashMap::new());
    static NEXT: Cell<u64> = const { Cell::new(1) };
}

pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, VmError>> {
    if !NAMES.contains(&name) {
        return None;
    }
    Some(dispatch(name, args))
}

fn err(name: &str, msg: impl std::fmt::Display) -> VmError {
    VmError::runtime_error(format!("{name}: {msg}"))
}

/// The engines in this build, for messages and `conn_engines()`.
fn engines() -> Vec<&'static str> {
    let mut v = vec!["sql", "mysql"];
    if cfg!(feature = "duckdb") {
        v.push("duckdb");
    }
    if cfg!(feature = "sqlite") {
        v.push("sqlite");
    }
    v.push("postgres");
    v
}

fn text_arg<'a>(name: &str, args: &'a [Value], at: usize, what: &str) -> Result<&'a str, VmError> {
    match args.get(at) {
        Some(Value::Str(s)) => Ok(s.as_str()),
        _ => Err(err(name, format!("argument {} must be {what}", at + 1))),
    }
}

fn handle(name: &str, args: &[Value]) -> Result<u64, VmError> {
    match args.first() {
        Some(Value::Number(n)) if *n >= 1.0 && n.fract() == 0.0 => Ok(*n as u64),
        Some(Value::Integer(n)) if *n >= 1 => Ok(*n as u64),
        _ => Err(err(name, "the first argument must be a connection from conn_open()")),
    }
}

fn params(name: &str, args: &[Value], at: usize) -> Result<Vec<Value>, VmError> {
    match args.get(at) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(a)) => Ok(a.to_vec()),
        Some(_) => Err(err(name, "the parameters must be a list")),
    }
}

#[cfg(feature = "duckdb")]
fn open_duckdb(rest: &str) -> Result<Conn, VmError> {
    let path = match rest.trim() {
        "" | ":memory:" | "memory" => None,
        file => {
            crate::security::require_file_read()?;
            crate::security::require_file_write()?;
            Some(file)
        }
    };
    crate::duckdb_engine::open(path)
        .map(Conn::Duck)
        .map_err(|e| err("conn_open", e))
}

#[cfg(not(feature = "duckdb"))]
fn open_duckdb(_rest: &str) -> Result<Conn, VmError> {
    Err(err(
        "conn_open",
        "this Killer was built without DuckDB: rebuild with `cargo build --release --features duckdb`",
    ))
}

#[cfg(feature = "sqlite")]
fn open_sqlite(rest: &str) -> Result<Conn, VmError> {
    let path = match rest.trim() {
        "" | ":memory:" | "memory" => None,
        file => {
            crate::security::require_file_read()?;
            crate::security::require_file_write()?;
            Some(file)
        }
    };
    crate::sqlite_engine::open(path)
        .map(Conn::Lite)
        .map_err(|e| err("conn_open", e))
}

#[cfg(not(feature = "sqlite"))]
fn open_sqlite(_rest: &str) -> Result<Conn, VmError> {
    Err(err(
        "conn_open",
        "this Killer was built without SQLite: rebuild with `cargo build --release --features sqlite`",
    ))
}

fn dispatch(name: &str, args: &[Value]) -> Result<Value, VmError> {
    match name {
        "conn_engines" => Ok(Value::Array(SharedArray::new(
            engines().into_iter().map(|e| Value::Str(e.into())).collect(),
        ))),
        "conn_open" => {
            let url = text_arg(
                name,
                args,
                0,
                "a URL such as \"duckdb:\", \"sqlite:data.db\", \"postgres://user:password@host/db\" or \"sql:data.db\"",
            )?;
            let conn = if let Some(rest) = url.strip_prefix("duckdb:") {
                open_duckdb(rest)?
            } else if let Some(rest) = url.strip_prefix("sqlite:") {
                open_sqlite(rest)?
            } else if url.starts_with("postgres://") || url.starts_with("postgresql://") {
                Conn::Pg(crate::pg_client::conn::open(name, url)?)
            } else if let Some(rest) = url.strip_prefix("sql:") {
                let target = if rest.is_empty() { ":memory:" } else { rest };
                match crate::sql_engine::call("sql_open", &[Value::Str(target.into())]) {
                    Some(Ok(h)) => Conn::Own(h),
                    Some(Err(e)) => return Err(e),
                    None => return Err(err(name, "the sql engine is not available")),
                }
            } else if url.starts_with("mysql://") || url.starts_with("mariadb://") {
                crate::security::require_network()?;
                Conn::Mysql(crate::mysql_client::connect(url).map_err(|e| err(name, e))?)
            } else {
                return Err(err(
                    name,
                    format!("unknown engine in '{url}' (this build has: {})", engines().join(", ")),
                ));
            };
            let id = NEXT.with(|n| {
                let id = n.get();
                n.set(id + 1);
                id
            });
            CONNS.with(|c| c.borrow_mut().insert(id, ManuallyDrop::new(conn)));
            Ok(Value::Number(id as f64))
        }
        "conn_close" => {
            let id = handle(name, args)?;
            let removed = CONNS.with(|c| c.borrow_mut().remove(&id));
            match removed.map(ManuallyDrop::into_inner) {
                Some(Conn::Own(h)) => {
                    if let Some(Err(e)) = crate::sql_engine::call("sql_close", &[h]) {
                        return Err(e);
                    }
                }
                Some(Conn::Pg(pg)) => crate::pg_client::conn::close(pg),
                Some(Conn::Mysql(db)) => db.close(),
                _ => {}
            }
            Ok(Value::Null)
        }
        _ => {
            let id = handle(name, args)?;
            let sql = text_arg(
                name,
                args,
                1,
                if name == "conn_load" {
                    "the table name"
                } else {
                    "the SQL text"
                },
            )?;
            CONNS.with(|c| {
                let mut conns = c.borrow_mut();
                let conn = conns
                    .get_mut(&id)
                    .ok_or_else(|| err(name, "the connection is closed"))?;
                run(name, conn, sql, args)
            })
        }
    }
}

fn run(name: &str, conn: &mut Conn, sql: &str, args: &[Value]) -> Result<Value, VmError> {
    match conn {
        Conn::Own(h) => {
            let target = match name {
                "conn_exec" => "sql_exec",
                "conn_query" => "sql_query",
                _ => return Err(err(name, "the sql engine runs conn_exec and conn_query only")),
            };
            let mut forward = vec![h.clone(), Value::Str(sql.into())];
            if let Some(p) = args.get(2) {
                forward.push(p.clone());
            }
            crate::sql_engine::call(target, &forward)
                .unwrap_or_else(|| Err(err(name, "the sql engine is not available")))
        }
        Conn::Mysql(db) => match name {
            "conn_exec" => db
                .exec(sql, &params(name, args, 2)?)
                .map(Value::Number)
                .map_err(|e| err(name, e)),
            "conn_script" => db.script(sql).map(|()| Value::Null).map_err(|e| err(name, e)),
            "conn_query" => db.query(sql, &params(name, args, 2)?).map_err(|e| err(name, e)),
            _ => {
                let table = args
                    .get(2)
                    .ok_or_else(|| err(name, "conn_load(h, table, data) needs the data"))?;
                let columns = crate::parquet_native::table_to_columns(table).map_err(|e| err(name, e))?;
                db.load(sql, &columns).map(Value::Number).map_err(|e| err(name, e))
            }
        },
        #[cfg(feature = "duckdb")]
        Conn::Duck(db) => match name {
            "conn_exec" => db
                .exec(sql, &params(name, args, 2)?)
                .map(Value::Number)
                .map_err(|e| err(name, e)),
            "conn_script" => db.script(sql).map(|()| Value::Null).map_err(|e| err(name, e)),
            "conn_query" => db.query(sql, &params(name, args, 2)?).map_err(|e| err(name, e)),
            _ => {
                let table = args
                    .get(2)
                    .ok_or_else(|| err(name, "conn_load(h, table, data) needs the data"))?;
                let columns = crate::parquet_native::table_to_columns(table).map_err(|e| err(name, e))?;
                db.load(sql, &columns).map(Value::Number).map_err(|e| err(name, e))
            }
        },
        #[cfg(feature = "sqlite")]
        Conn::Lite(db) => match name {
            "conn_exec" => db
                .exec(sql, &params(name, args, 2)?)
                .map(Value::Number)
                .map_err(|e| err(name, e)),
            "conn_script" => db.script(sql).map(|()| Value::Null).map_err(|e| err(name, e)),
            "conn_query" => db.query(sql, &params(name, args, 2)?).map_err(|e| err(name, e)),
            _ => {
                let columns = load_columns(name, args)?;
                db.load(sql, &columns).map(Value::Number).map_err(|e| err(name, e))
            }
        },
        Conn::Pg(id) => match name {
            "conn_exec" => crate::pg_client::conn::exec(name, *id, sql, &params(name, args, 2)?),
            "conn_script" => crate::pg_client::conn::script(name, *id, sql),
            "conn_query" => crate::pg_client::conn::query(name, *id, sql, &params(name, args, 2)?),
            _ => crate::pg_client::conn::load(name, *id, sql, &load_columns(name, args)?),
        },
    }
}

/// The columns of the `conn_load(h, table, data)` data argument.
fn load_columns(name: &str, args: &[Value]) -> Result<Vec<crate::parquet::Column>, VmError> {
    let table = args
        .get(2)
        .ok_or_else(|| err(name, "conn_load(h, table, data) needs the data"))?;
    crate::parquet_native::table_to_columns(table).map_err(|e| err(name, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> Value {
        Value::Str(v.into())
    }

    #[test]
    fn the_own_engine_works_through_conn_functions() {
        let h = dispatch("conn_open", &[s("sql:")]).unwrap();
        dispatch("conn_exec", &[h.clone(), s("CREATE TABLE t (a, b)")]).unwrap();
        let params = Value::Array(SharedArray::new(vec![Value::Number(1.0), s("x")]));
        dispatch("conn_exec", &[h.clone(), s("INSERT INTO t VALUES (?, ?)"), params]).unwrap();
        match dispatch("conn_query", &[h.clone(), s("SELECT a, b FROM t")]).unwrap() {
            Value::Array(a) => assert_eq!(a.to_vec().len(), 1),
            _ => panic!("rows should be an array"),
        }
        assert!(dispatch("conn_script", &[h.clone(), s("SELECT 1")]).is_err());
        dispatch("conn_close", std::slice::from_ref(&h)).unwrap();
        let e = dispatch("conn_query", &[h, s("SELECT 1")]).unwrap_err().to_string();
        assert!(e.contains("closed"), "{e}");
    }

    #[test]
    fn unknown_engines_and_bad_handles_are_refused() {
        let e = dispatch("conn_open", &[s("oracle://x")]).unwrap_err().to_string();
        assert!(e.contains("unknown engine") && e.contains("sql"), "{e}");
        assert!(dispatch("conn_query", &[s("not a handle"), s("SELECT 1")]).is_err());
    }

    #[cfg(not(feature = "duckdb"))]
    #[test]
    fn duckdb_says_how_to_get_it_when_it_is_not_built_in() {
        let e = dispatch("conn_open", &[s("duckdb:")]).unwrap_err().to_string();
        assert!(e.contains("--features duckdb"), "{e}");
        assert_eq!(engines().first(), Some(&"sql"));
        assert!(engines().contains(&"postgres") && engines().contains(&"mysql") && !engines().contains(&"duckdb"));
    }

    #[cfg(not(feature = "sqlite"))]
    #[test]
    fn sqlite_says_how_to_get_it_when_it_is_not_built_in() {
        let e = dispatch("conn_open", &[s("sqlite::memory:")]).unwrap_err().to_string();
        assert!(e.contains("--features sqlite"), "{e}");
    }

    #[test]
    fn postgres_urls_are_routed_to_the_postgres_client() {
        let e = dispatch("conn_open", &[s("postgres://127.0.0.1:5432/x")])
            .unwrap_err()
            .to_string();
        assert!(e.contains("user name is required"), "{e}");
        assert!(e.contains("conn_open:") && !e.contains("pg_connect"), "{e}");
    }

    #[test]
    fn mysql_urls_reach_the_mysql_client() {
        let e = dispatch("conn_open", &[s("mysql://u@127.0.0.1:1/db")])
            .unwrap_err()
            .to_string();
        assert!(e.contains("conn_open") && !e.contains("unknown engine"), "{e}");
        let e = dispatch("conn_open", &[s("mariadb://127.0.0.1/db")])
            .unwrap_err()
            .to_string();
        assert!(e.contains("a user name is required"), "{e}");
    }
}
