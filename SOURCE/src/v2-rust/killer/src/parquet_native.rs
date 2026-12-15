//! `parquet_*` builtins: read and write real Apache Parquet files (see `parquet.rs` for what is supported).
//!
//! * `parquet_write(path, table)` -> number of rows. `table` is a dict of columns (`{"id": [1, 2], "name": ["a", "b"]}`)
//!   or an array of row dicts (what `sql_query` returns). A column of whole numbers becomes INT64, other numbers
//!   DOUBLE, plus BOOLEAN and UTF8 strings; `null` is a null. Mixed types in one column are an error.
//! * `parquet_read(path)` -> array of row dicts.
//! * `parquet_read_columns(path)` -> dict of column arrays.
//! * `parquet_schema(path)` -> array of `{name, type}` without reading the data.
//!
//! INT64 values beyond 2^53 are read as exact big integers (`9007199254740993n`) and written from them.

use crate::error::VmError;
use crate::parquet::{self, Column, ColumnData};
use crate::value::{SharedArray, SharedDict, Value};

const NAMES: &[&str] = &[
    "parquet_write",
    "parquet_read",
    "parquet_read_columns",
    "parquet_schema",
];

pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, VmError>> {
    if !NAMES.contains(&name) {
        return None;
    }
    Some(dispatch(name, args))
}

fn err(name: &str, msg: impl std::fmt::Display) -> VmError {
    VmError::runtime_error(format!("{name}: {msg}"))
}

fn path_arg<'a>(name: &str, args: &'a [Value], want: usize, usage: &str) -> Result<&'a str, VmError> {
    if args.len() != want {
        return Err(err(name, format!("expects {want} argument(s): {usage}")));
    }
    match &args[0] {
        Value::Str(s) => Ok(s.as_str()),
        _ => Err(err(name, "the path must be a string")),
    }
}

fn dispatch(name: &str, args: &[Value]) -> Result<Value, VmError> {
    match name {
        "parquet_write" => {
            crate::security::require_file_write()?;
            let path = path_arg(name, args, 2, "parquet_write(path, table)")?;
            let columns = table_to_columns(&args[1]).map_err(|e| err(name, e))?;
            let rows = columns.first().map_or(0, |c| c.data.len());
            let bytes = parquet::write(&columns).map_err(|e| err(name, e))?;
            std::fs::write(path, bytes).map_err(|e| err(name, format!("cannot write '{path}': {e}")))?;
            Ok(Value::Number(rows as f64))
        }
        "parquet_read" | "parquet_read_columns" => {
            crate::security::require_file_read()?;
            let path = path_arg(name, args, 1, &format!("{name}(path)"))?;
            let bytes = std::fs::read(path).map_err(|e| err(name, format!("cannot read '{path}': {e}")))?;
            let columns = parquet::read(&bytes).map_err(|e| err(name, format!("'{path}': {e}")))?;
            Ok(if name == "parquet_read" {
                columns_to_rows(&columns)
            } else {
                columns_to_dict(&columns)
            })
        }
        _ => {
            crate::security::require_file_read()?;
            let path = path_arg(name, args, 1, "parquet_schema(path)")?;
            let bytes = std::fs::read(path).map_err(|e| err(name, format!("cannot read '{path}': {e}")))?;
            let schema = parquet::schema(&bytes).map_err(|e| err(name, format!("'{path}': {e}")))?;
            let items = schema
                .into_iter()
                .map(|(n, t)| {
                    Value::Dict(SharedDict::from_pairs(vec![
                        ("name", Value::Str(n.into())),
                        ("type", Value::Str(t.into())),
                    ]))
                })
                .collect();
            Ok(Value::Array(SharedArray::new(items)))
        }
    }
}

/// The column type that fits every non-null cell, or an error naming the first cell that does not.
fn infer(name: &str, cells: &[Value]) -> Result<ColumnData, String> {
    let first = cells.iter().find(|v| !matches!(v, Value::Null));
    let mismatch = |row: usize| format!("column `{name}` mixes types (row {})", row + 1);
    Ok(match first {
        None => ColumnData::Str(vec![None; cells.len()]),
        Some(Value::Number(_) | Value::BigInt(_) | Value::Integer(_)) => {
            let mut ints = Vec::with_capacity(cells.len());
            let mut doubles = Vec::with_capacity(cells.len());
            let mut all_whole = true;
            for (i, v) in cells.iter().enumerate() {
                match v {
                    Value::Null => {
                        ints.push(None);
                        doubles.push(None);
                    }
                    Value::Number(n) => {
                        doubles.push(Some(*n));
                        let whole = crate::bigint_ops::to_i64(v);
                        all_whole &= whole.is_some();
                        ints.push(whole);
                    }
                    Value::Integer(n) => {
                        ints.push(Some(*n));
                        doubles.push(Some(*n as f64));
                    }
                    Value::BigInt(b) => match b.to_i64() {
                        Some(n) => {
                            ints.push(Some(n));
                            doubles.push(Some(n as f64));
                        }
                        None => return Err(format!("column `{name}` has an integer beyond 64 bits (row {})", i + 1)),
                    },
                    _ => return Err(mismatch(i)),
                }
            }
            if all_whole {
                ColumnData::Int(ints)
            } else {
                ColumnData::Double(doubles)
            }
        }
        Some(Value::Bool(_)) => {
            let mut out = Vec::with_capacity(cells.len());
            for (i, v) in cells.iter().enumerate() {
                out.push(match v {
                    Value::Null => None,
                    Value::Bool(b) => Some(*b),
                    _ => return Err(mismatch(i)),
                });
            }
            ColumnData::Bool(out)
        }
        Some(Value::Str(_)) => {
            let mut out = Vec::with_capacity(cells.len());
            for (i, v) in cells.iter().enumerate() {
                out.push(match v {
                    Value::Null => None,
                    Value::Str(s) => Some(s.to_string()),
                    _ => return Err(mismatch(i)),
                });
            }
            ColumnData::Str(out)
        }
        Some(_) => {
            return Err(format!(
                "column `{name}` holds arrays, dicts or other values Parquet columns cannot store"
            ))
        }
    })
}

/// Columns from per-column cell lists (the shape Nova decodes into).
pub fn columns_from_values(names: &[String], cols: &[Vec<Value>]) -> Result<Vec<Column>, String> {
    names
        .iter()
        .zip(cols)
        .map(|(n, cells)| {
            Ok(Column {
                name: n.clone(),
                data: infer(n, cells)?,
            })
        })
        .collect()
}

pub(crate) fn table_to_columns(table: &Value) -> Result<Vec<Column>, String> {
    match table {
        Value::Dict(d) => {
            let mut names = Vec::new();
            let mut cols = Vec::new();
            for key in d.keys() {
                match d.get(&key) {
                    Some(Value::Array(a)) => {
                        names.push(key.to_string());
                        cols.push(a.to_vec());
                    }
                    _ => return Err(format!("column `{key}` must be an array")),
                }
            }
            columns_from_values(&names, &cols)
        }
        Value::Array(a) => {
            let rows = a.to_vec();
            let mut names: Vec<String> = Vec::new();
            for (i, row) in rows.iter().enumerate() {
                let Value::Dict(d) = row else {
                    return Err(format!("row {} is not a dict", i + 1));
                };
                for key in d.keys() {
                    if !names.iter().any(|n| n.as_str() == &*key) {
                        names.push(key.to_string());
                    }
                }
            }
            let cols: Vec<Vec<Value>> = names
                .iter()
                .map(|n| {
                    rows.iter()
                        .map(|r| match r {
                            Value::Dict(d) => d.get(n).unwrap_or(Value::Null),
                            _ => Value::Null,
                        })
                        .collect()
                })
                .collect();
            columns_from_values(&names, &cols)
        }
        _ => Err("the table must be a dict of columns or an array of row dicts".to_string()),
    }
}

/// A column as Killer values (`null` for a missing cell).
pub fn column_values(data: &ColumnData) -> Vec<Value> {
    match data {
        ColumnData::Bool(v) => v.iter().map(|x| x.map_or(Value::Null, Value::Bool)).collect(),
        ColumnData::Int(v) => v
            .iter()
            .map(|x| x.map_or(Value::Null, crate::bigint_ops::from_i64))
            .collect(),
        ColumnData::Double(v) => v.iter().map(|x| x.map_or(Value::Null, Value::Number)).collect(),
        ColumnData::Str(v) => v
            .iter()
            .map(|x| x.as_ref().map_or(Value::Null, |s| Value::Str(s.clone().into())))
            .collect(),
    }
}

fn columns_to_dict(columns: &[Column]) -> Value {
    let pairs = columns
        .iter()
        .map(|c| (c.name.clone(), Value::Array(SharedArray::new(column_values(&c.data)))))
        .collect();
    Value::Dict(SharedDict::from_pairs(pairs))
}

fn columns_to_rows(columns: &[Column]) -> Value {
    let values: Vec<Vec<Value>> = columns.iter().map(|c| column_values(&c.data)).collect();
    let rows = columns.first().map_or(0, |c| c.data.len());
    let out = (0..rows)
        .map(|r| {
            let pairs = columns
                .iter()
                .zip(&values)
                .map(|(c, v)| (c.name.clone(), v[r].clone()))
                .collect();
            Value::Dict(SharedDict::from_pairs(pairs))
        })
        .collect();
    Value::Array(SharedArray::new(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> Value {
        Value::Str(v.into())
    }

    #[test]
    fn whole_numbers_are_int64_and_fractions_double() {
        let ints = infer("a", &[Value::Number(1.0), Value::Null, Value::Number(-7.0)]).unwrap();
        assert_eq!(ints, ColumnData::Int(vec![Some(1), None, Some(-7)]));
        let dbl = infer("a", &[Value::Number(1.0), Value::Number(2.5)]).unwrap();
        assert_eq!(dbl, ColumnData::Double(vec![Some(1.0), Some(2.5)]));
    }

    #[test]
    fn mixed_and_nested_cells_are_refused_with_their_row() {
        let e = infer("score", &[Value::Number(1.0), s("x")]).unwrap_err();
        assert_eq!(e, "column `score` mixes types (row 2)");
        let nested = Value::Array(SharedArray::new(vec![]));
        assert!(infer("tags", &[nested]).unwrap_err().contains("cannot store"));
    }

    #[test]
    fn an_all_null_column_is_a_string_column() {
        assert_eq!(
            infer("a", &[Value::Null, Value::Null]).unwrap(),
            ColumnData::Str(vec![None, None])
        );
    }

    #[test]
    fn row_dicts_fill_missing_keys_with_null() {
        let r1 = Value::Dict(SharedDict::from_pairs(vec![("a", Value::Number(1.0))]));
        let r2 = Value::Dict(SharedDict::from_pairs(vec![("b", s("x"))]));
        let cols = table_to_columns(&Value::Array(SharedArray::new(vec![r1, r2]))).unwrap();
        assert_eq!(cols[0].data, ColumnData::Int(vec![Some(1), None]));
        assert_eq!(cols[1].data, ColumnData::Str(vec![None, Some("x".to_string())]));
    }
}
