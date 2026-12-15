//! Parquet files written by pyarrow with every codec and encoding the reader supports (see
//! tests/fixtures/parquet/make_fixtures.py): the decoded columns must equal what was written.
use killer_native::json_lang;
use killer_native::parquet::{self, ColumnData};
use killer_native::value::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, PartialEq)]
enum Cell {
    Null,
    Num(f64),
    /// whole numbers beyond 2^53, which a double cannot tell apart
    Int(i64),
    Text(String),
    Flag(bool),
}

const TWO_53: i64 = 1 << 53;

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("parquet")
}

fn cell_of(v: &Value) -> Cell {
    match v {
        Value::Null => Cell::Null,
        Value::Number(n) if n.fract() == 0.0 && n.abs() >= TWO_53 as f64 => Cell::Int(*n as i64),
        Value::Number(n) => Cell::Num(*n),
        Value::BigInt(b) => Cell::Int(b.to_i64().expect("expected value fits an i64")),
        Value::Str(s) => Cell::Text(s.as_str().to_string()),
        Value::Bool(b) => Cell::Flag(*b),
        other => panic!("unexpected expected value {other:?}"),
    }
}

fn cells_of(c: &ColumnData) -> Vec<Cell> {
    match c {
        ColumnData::Bool(v) => v.iter().map(|x| x.map_or(Cell::Null, Cell::Flag)).collect(),
        ColumnData::Int(v) => v
            .iter()
            .map(|x| {
                x.map_or(Cell::Null, |i| {
                    if i.abs() >= TWO_53 {
                        Cell::Int(i)
                    } else {
                        Cell::Num(i as f64)
                    }
                })
            })
            .collect(),
        ColumnData::Double(v) => v.iter().map(|x| x.map_or(Cell::Null, Cell::Num)).collect(),
        ColumnData::Str(v) => v.iter().map(|x| x.clone().map_or(Cell::Null, Cell::Text)).collect(),
    }
}

fn array(v: &Value) -> Vec<Value> {
    match v {
        Value::Array(a) => a.to_vec(),
        other => panic!("expected an array, got {other:?}"),
    }
}

fn dict_get(v: &Value, key: &str) -> Value {
    match v {
        Value::Dict(d) => d.get(key).unwrap_or_else(|| panic!("missing key {key}")),
        other => panic!("expected a dict, got {other:?}"),
    }
}

fn text_of(v: &Value) -> String {
    match v {
        Value::Str(s) => s.as_str().to_string(),
        other => panic!("expected a string, got {other:?}"),
    }
}

/// The `mid_*` fixtures are closed-form (make_fixtures.py `build_mid`).
fn mid_table() -> Vec<(String, Vec<Cell>)> {
    let words = [
        "h\u{e9}llo",
        "w\u{f6}rld",
        "\u{65e5}\u{672c}\u{8a9e}",
        "na\u{ef}ve caf\u{e9}",
        "\u{1f600} emoji",
        "plain",
        "",
        "\u{dc}n\u{ef}c\u{f6}d\u{e9}",
        "line\ttab",
        "quote\"d",
    ];
    let ids: Vec<i64> = (1..=20_000).collect();
    vec![
        ("id".into(), ids.iter().map(|i| Cell::Num(*i as f64)).collect()),
        (
            "i64".into(),
            ids.iter()
                .map(|i| {
                    if i % 7 == 0 {
                        Cell::Null
                    } else {
                        Cell::Num((1_000_000 + 3 * i) as f64)
                    }
                })
                .collect(),
        ),
        (
            "price".into(),
            ids.iter().map(|i| Cell::Num((i % 100) as f64 / 4.0)).collect(),
        ),
        (
            "name".into(),
            ids.iter()
                .map(|i| Cell::Text(format!("{}{}", words[(i % 10) as usize], i % 977)))
                .collect(),
        ),
    ]
}

fn expected_table(manifest: &Value, name: &str) -> Vec<(String, Vec<Cell>)> {
    if name == "mid" {
        return mid_table();
    }
    let t = dict_get(&dict_get(manifest, "tables"), name);
    let data = dict_get(&t, "data");
    array(&dict_get(&t, "columns"))
        .iter()
        .map(|c| {
            let col = text_of(c);
            let cells = array(&dict_get(&data, &col)).iter().map(cell_of).collect();
            (col, cells)
        })
        .collect()
}

fn manifest() -> Value {
    let text = std::fs::read_to_string(fixture_dir().join("expected.json")).unwrap();
    json_lang::parse(&text).unwrap()
}

#[test]
fn every_fixture_decodes_to_what_was_written() {
    let manifest = manifest();
    let files = array(&dict_get(&manifest, "files"));
    assert!(files.len() >= 40, "only {} fixtures", files.len());
    let mut checked = 0;
    for f in &files {
        let file = text_of(&dict_get(f, "file"));
        let bytes = std::fs::read(fixture_dir().join(&file)).unwrap();
        let result = parquet::read(&bytes);
        if let Value::Str(fragment) = dict_get(f, "error") {
            let e = result.unwrap_err();
            assert!(e.contains(fragment.as_str()), "{file}: {e}");
            continue;
        }
        let cols = result.unwrap_or_else(|e| panic!("{file}: {e}"));
        let want = expected_table(&manifest, &text_of(&dict_get(f, "table")));
        assert_eq!(cols.len(), want.len(), "{file}: column count");
        for (col, (name, cells)) in cols.iter().zip(&want) {
            assert_eq!(&col.name, name, "{file}");
            let got = cells_of(&col.data);
            assert_eq!(got.len(), cells.len(), "{file}: `{name}` length");
            if let Some(i) = (0..got.len()).find(|i| got[*i] != cells[*i]) {
                panic!("{file}: `{name}` row {i}: got {:?}, want {:?}", got[i], cells[i]);
            }
        }
        checked += 1;
    }
    assert!(checked >= 40, "only {checked} fixtures were compared");
}

#[test]
fn the_fixtures_cover_every_codec_and_encoding() {
    let manifest = manifest();
    let mut codecs = std::collections::BTreeSet::new();
    let mut encodings = std::collections::BTreeSet::new();
    for f in array(&dict_get(&manifest, "files")) {
        codecs.insert(text_of(&dict_get(&f, "codec")));
        for e in array(&dict_get(&f, "encodings")) {
            encodings.insert(text_of(&e));
        }
    }
    for c in ["none", "snappy", "gzip", "zstd", "lz4", "brotli"] {
        assert!(codecs.contains(c), "no {c} fixture");
    }
    for e in [
        "PLAIN",
        "RLE_DICTIONARY",
        "DELTA_BINARY_PACKED",
        "DELTA_LENGTH_BYTE_ARRAY",
        "DELTA_BYTE_ARRAY",
        "BYTE_STREAM_SPLIT",
    ] {
        assert!(encodings.contains(e), "no {e} fixture");
    }
}

/// Damaged files must come back as an error or as some table, quickly and without a panic.
#[test]
fn damaged_fixtures_never_panic() {
    let mut seed = 0x9E37_79B9u32;
    let mut next = move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as usize
    };
    for file in [
        "v1_gzip.parquet",
        "v2_zstd.parquet",
        "paged_v2_zstd.parquet",
        "v1_lz4.parquet",
        "delta_ba_v2_zstd.parquet",
        "delta_bp_v1_none.parquet",
        "bss_v2_none.parquet",
        "v2_snappy.parquet",
    ] {
        let bytes = std::fs::read(fixture_dir().join(file)).unwrap();
        for round in 0..150 {
            let mut m = bytes.clone();
            for _ in 0..1 + next() % 4 {
                let i = next() % m.len();
                m[i] = next() as u8;
            }
            if round % 5 == 0 {
                m.truncate(next() % m.len());
            }
            let _ = parquet::read(&m);
        }
    }
}

#[test]
fn scripts_read_compressed_files() {
    let dir = fixture_dir();
    let src = format!(
        "cols = parquet_read_columns(\"{}\")\nprintln(len(cols[\"id\"]), cols[\"name\"][0], cols[\"flag\"][1])\n",
        dir.join("v2_zstd.parquet").to_string_lossy().replace('\\', "/")
    );
    let tmp = std::env::temp_dir().join(format!("killer_pq_codecs_{}.killer", std::process::id()));
    std::fs::write(&tmp, src).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_killer"))
        .arg("run")
        .arg(&tmp)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&tmp);
    let stdout = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let manifest = manifest();
    let t = dict_get(&dict_get(&manifest, "tables"), "small");
    let data = dict_get(&t, "data");
    let name0 = match &array(&dict_get(&data, "name"))[0] {
        Value::Str(s) => s.as_str().to_string(),
        _ => "null".to_string(),
    };
    assert!(stdout.starts_with(&format!("300 {name0} ")), "{stdout}");
}
