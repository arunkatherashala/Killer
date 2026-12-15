"""Generates the Parquet codec fixtures and expected.json for tests/parquet_codecs.rs.

    python make_fixtures.py                 # small + mid fixtures next to this script
    python make_fixtures.py --big DIR       # also 200k-row files in DIR for manual speed runs (not committed)

Needs pyarrow (conda-forge: `conda create -p ENV -c conda-forge python=3.12 pyarrow`).
"""

import argparse
import datetime
import decimal
import json
import random
import struct
from pathlib import Path

import pyarrow as pa
import pyarrow.parquet as pq

WORDS = ["héllo", "wörld", "日本語", "naïve café", "😀 emoji", "plain", "", "Ünïcödé", "line\ttab", 'quote"d']
CATS = ["red", "green", "blue", "ünknown"]


def build_table(rows: int, seed: int) -> pa.Table:
    rnd = random.Random(seed)

    def maybe(v, p=0.1):
        return None if rnd.random() < p else v

    ids = list(range(1, rows + 1))
    n32 = [maybe(rnd.randint(-(2**31), 2**31 - 1)) for _ in ids]
    i64 = [maybe(rnd.randint(-(2**62), 2**62)) for _ in ids]
    price = [maybe(round(rnd.uniform(-1e6, 1e6), 3)) for _ in ids]
    f32 = [maybe(struct.unpack('f', struct.pack('f', rnd.uniform(-1000, 1000)))[0]) for _ in ids]
    name = [maybe(rnd.choice(WORDS) + str(rnd.randint(0, 10**6))) for _ in ids]
    cat = [maybe(rnd.choice(CATS), 0.05) for _ in ids]
    flag = [maybe(rnd.random() < 0.5) for _ in ids]
    day = [maybe(datetime.date(1970, 1, 1) + datetime.timedelta(days=rnd.randint(-20000, 40000))) for _ in ids]
    ts = [maybe(datetime.datetime(2000, 1, 1) + datetime.timedelta(microseconds=rnd.randint(0, 10**15))) for _ in ids]
    dec = [maybe(decimal.Decimal(rnd.randint(-99_999_999, 99_999_999)).scaleb(-2)) for _ in ids]
    schema = pa.schema(
        [
            pa.field("id", pa.int64(), nullable=False),
            pa.field("n32", pa.int32()),
            pa.field("i64", pa.int64()),
            pa.field("price", pa.float64()),
            pa.field("f32", pa.float32()),
            pa.field("name", pa.string()),
            pa.field("cat", pa.string()),
            pa.field("flag", pa.bool_()),
            pa.field("day", pa.date32()),
            pa.field("ts", pa.timestamp("us")),
            pa.field("dec", pa.decimal128(9, 2)),
        ]
    )
    return pa.table([ids, n32, i64, price, f32, name, cat, flag, day, ts, dec], schema=schema)


def build_mid(rows: int) -> pa.Table:
    """Closed-form columns (tests/parquet_codecs.rs rebuilds them): long, repetitive pages that span ZSTD blocks."""
    ids = list(range(1, rows + 1))
    return pa.table(
        {
            "id": pa.array(ids, pa.int64()),
            "i64": pa.array([None if i % 7 == 0 else 1_000_000 + 3 * i for i in ids], pa.int64()),
            "price": pa.array([(i % 100) / 4 for i in ids], pa.float64()),
            "name": pa.array([WORDS[i % 10] + str(i % 977) for i in ids], pa.string()),
        }
    )


def ts_text(v: datetime.datetime) -> str:
    s = v.strftime("%Y-%m-%d %H:%M:%S")
    if v.microsecond:
        s += "." + f"{v.microsecond:06d}".rstrip("0")
    return s


def expected(table: pa.Table) -> dict:
    out = {}
    for name in table.column_names:
        conv = []
        for v in table.column(name).to_pylist():
            if v is None:
                conv.append(None)
            elif isinstance(v, datetime.datetime):
                conv.append(ts_text(v))
            elif isinstance(v, datetime.date):
                conv.append(v.isoformat())
            elif isinstance(v, decimal.Decimal):
                conv.append(float(v))
            else:
                conv.append(v)
        out[name] = conv
    return {"columns": table.column_names, "data": out}


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--big", metavar="DIR", help="also write the 200k-row files into DIR")
    args = ap.parse_args()
    here = Path(__file__).parent
    small = build_table(300, 7)
    mid = build_mid(20_000)
    tables = {"small": expected(small)}
    files = []

    def write(fname, table_name, table, codec, expect_error=None, **kw):
        path = here / fname
        try:
            pq.write_table(table, path, compression=codec, **kw)
        except Exception as e:  # pyarrow refuses some combinations
            print(f"skip {fname}: {e}")
            return
        md = pq.ParquetFile(path).metadata
        encodings = sorted(
            {e for rg in range(md.num_row_groups) for c in range(md.num_columns) for e in md.row_group(rg).column(c).encodings}
        )
        if expect_error is None:
            assert pq.read_table(path).equals(table), fname
        files.append(
            {
                "file": fname,
                "table": table_name,
                "codec": codec,
                "error": expect_error,
                "encodings": encodings,
                "bytes": path.stat().st_size,
            }
        )
        print(f"{fname:34} {path.stat().st_size:7} {encodings}")

    for codec in ["none", "snappy", "gzip", "zstd", "lz4"]:
        write(f"v1_{codec}.parquet", "small", small, codec)
        write(f"v2_{codec}.parquet", "small", small, codec, data_page_version="2.0")
    write("v1_brotli.parquet", "small", small, "brotli", expect_error="BROTLI")
    # several row groups and several pages per column chunk
    for codec in ["gzip", "zstd", "lz4", "snappy"]:
        write(f"paged_{codec}.parquet", "small", small, codec, row_group_size=100, data_page_size=512)
        write(f"paged_v2_{codec}.parquet", "small", small, codec, row_group_size=120, data_page_size=512, data_page_version="2.0")
    write("plain_zstd.parquet", "small", small, "zstd", use_dictionary=False)

    delta_cols = {c: "DELTA_BINARY_PACKED" for c in ["n32", "i64", "id", "day", "ts"]}
    for version, tag in [("1.0", "v1"), ("2.0", "v2")]:
        for codec in ["none", "zstd"]:
            common = dict(use_dictionary=False, data_page_version=version)
            write(f"delta_bp_{tag}_{codec}.parquet", "small", small, codec, column_encoding=delta_cols, **common)
            write(f"delta_len_{tag}_{codec}.parquet", "small", small, codec, column_encoding={"name": "DELTA_LENGTH_BYTE_ARRAY", "cat": "DELTA_LENGTH_BYTE_ARRAY"}, **common)
            write(f"delta_ba_{tag}_{codec}.parquet", "small", small, codec, column_encoding={"name": "DELTA_BYTE_ARRAY", "cat": "DELTA_BYTE_ARRAY"}, **common)
            write(f"bss_{tag}_{codec}.parquet", "small", small, codec, column_encoding={"price": "BYTE_STREAM_SPLIT", "f32": "BYTE_STREAM_SPLIT"}, **common)
    write("bss_ints_v2_zstd.parquet", "small", small, "zstd", use_dictionary=False, column_encoding={"n32": "BYTE_STREAM_SPLIT", "i64": "BYTE_STREAM_SPLIT"}, data_page_version="2.0")
    write("bss_dec_v2_none.parquet", "small", small, "none", use_dictionary=False, column_encoding={"dec": "BYTE_STREAM_SPLIT"}, data_page_version="2.0")
    write("delta_dec_v2_none.parquet", "small", small, "none", use_dictionary=False, column_encoding={"dec": "DELTA_BYTE_ARRAY"}, data_page_version="2.0")
    write(
        "delta_paged_v2_zstd.parquet", "small", small, "zstd", use_dictionary=False,
        column_encoding={**delta_cols, "name": "DELTA_BYTE_ARRAY", "price": "BYTE_STREAM_SPLIT"},
        row_group_size=100, data_page_size=512, data_page_version="2.0",
    )

    # a mid-size, compressible table: pages above 128 KiB make ZSTD frames span several blocks
    for codec in ["zstd", "gzip", "lz4"]:
        write(f"mid_{codec}.parquet", "mid", mid, codec)
    (here / "expected.json").write_text(
        json.dumps({"tables": tables, "files": files}, ensure_ascii=False, separators=(",", ":")),
        encoding="utf-8",
    )

    if args.big:
        out = Path(args.big)
        out.mkdir(parents=True, exist_ok=True)
        big = build_table(200_000, 3)
        for codec in ["zstd", "snappy", "gzip", "none"]:
            pq.write_table(big, out / f"big_{codec}.parquet", compression=codec)
        sums = {
            "rows": big.num_rows,
            "sum_id": sum(big.column("id").to_pylist()),
            "nonnull_n32": big.num_rows - big.column("n32").null_count,
            "name_chars": sum(len(v) for v in big.column("name").to_pylist() if v is not None),
        }
        (out / "big_expected.json").write_text(json.dumps(sums), encoding="utf-8")
        print("big", sums)


if __name__ == "__main__":
    main()
