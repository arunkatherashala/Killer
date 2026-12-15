//! Apache Parquet reader and writer (flat tables), no external crates.
//!
//! Written files are plain Parquet: one data page per column per row group, PLAIN values, RLE definition levels,
//! UNCOMPRESSED, every column OPTIONAL (so nulls round-trip), with the UTF8 logical type on strings. Any Parquet reader
//! (DuckDB, Spark, pandas, Polars) opens them.
//!
//! Read: flat schemas with BOOLEAN, INT32, INT64, INT96, FLOAT, DOUBLE, BYTE_ARRAY and fixed-width DECIMAL columns;
//! PLAIN, dictionary, RLE (booleans), DELTA_BINARY_PACKED, DELTA_LENGTH_BYTE_ARRAY, DELTA_BYTE_ARRAY and
//! BYTE_STREAM_SPLIT encodings; data pages v1 and v2; UNCOMPRESSED, SNAPPY, GZIP, ZSTD and LZ4 / LZ4_RAW pages. DECIMAL
//! values come back as doubles; DATE, TIMESTAMP and INT96 as ISO text (`2024-03-01`, `2024-03-01 12:30:00.5`).
//! Anything else (nested columns, BROTLI / LZO pages, zstd dictionaries, encryption) is refused with a message that
//! names it, never decoded wrongly.

const MAGIC: &[u8; 4] = b"PAR1";
/// Rows per row group when writing.
pub const ROW_GROUP_ROWS: usize = 1 << 20;
const MAX_DEPTH: usize = 32;

#[derive(Debug, Clone, PartialEq)]
pub enum ColumnData {
    Bool(Vec<Option<bool>>),
    Int(Vec<Option<i64>>),
    Double(Vec<Option<f64>>),
    Str(Vec<Option<String>>),
}

impl ColumnData {
    pub fn len(&self) -> usize {
        match self {
            ColumnData::Bool(v) => v.len(),
            ColumnData::Int(v) => v.len(),
            ColumnData::Double(v) => v.len(),
            ColumnData::Str(v) => v.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn physical_type(&self) -> i32 {
        match self {
            ColumnData::Bool(_) => T_BOOLEAN,
            ColumnData::Int(_) => T_INT64,
            ColumnData::Double(_) => T_DOUBLE,
            ColumnData::Str(_) => T_BYTE_ARRAY,
        }
    }

    fn empty_like(physical: i32, logical: Logical) -> Result<ColumnData, String> {
        Ok(match (physical, logical) {
            (T_INT32 | T_INT64 | T_BYTE_ARRAY | T_FLBA, Logical::Decimal(_)) => ColumnData::Double(Vec::new()),
            (T_INT32 | T_INT64, Logical::Date | Logical::Timestamp(_)) | (T_INT96, _) => ColumnData::Str(Vec::new()),
            (T_BOOLEAN, _) => ColumnData::Bool(Vec::new()),
            (T_INT32 | T_INT64, _) => ColumnData::Int(Vec::new()),
            (T_FLOAT | T_DOUBLE, _) => ColumnData::Double(Vec::new()),
            (T_BYTE_ARRAY, _) => ColumnData::Str(Vec::new()),
            _ => return Err("FIXED_LEN_BYTE_ARRAY columns other than DECIMAL are not supported".to_string()),
        })
    }

    fn slice(&self, a: usize, b: usize) -> ColumnData {
        match self {
            ColumnData::Bool(v) => ColumnData::Bool(v[a..b].to_vec()),
            ColumnData::Int(v) => ColumnData::Int(v[a..b].to_vec()),
            ColumnData::Double(v) => ColumnData::Double(v[a..b].to_vec()),
            ColumnData::Str(v) => ColumnData::Str(v[a..b].to_vec()),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Column {
    pub name: String,
    pub data: ColumnData,
}

// physical types
pub(crate) const T_BOOLEAN: i32 = 0;
pub(crate) const T_INT32: i32 = 1;
pub(crate) const T_INT64: i32 = 2;
pub(crate) const T_INT96: i32 = 3;
pub(crate) const T_FLOAT: i32 = 4;
pub(crate) const T_DOUBLE: i32 = 5;
pub(crate) const T_BYTE_ARRAY: i32 = 6;
pub(crate) const T_FLBA: i32 = 7;

/// How a stored value is presented: the stored number as is, a decimal, or a date / timestamp as text.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Logical {
    Plain,
    /// DECIMAL with this scale (value = stored integer / 10^scale)
    Decimal(i32),
    /// days since 1970-01-01
    Date,
    /// nanoseconds per stored unit
    Timestamp(i64),
}

fn logical_of(el: &Thrift) -> Logical {
    match el.int(6) {
        Some(5) => return Logical::Decimal(el.int(7).unwrap_or(0) as i32),
        Some(6) => return Logical::Date,
        Some(9) => return Logical::Timestamp(1_000_000),
        Some(10) => return Logical::Timestamp(1_000),
        _ => {}
    }
    if let Some(lt) = el.get(10) {
        if let Some(d) = lt.get(5) {
            return Logical::Decimal(d.int(1).unwrap_or(0) as i32);
        }
        if lt.get(6).is_some() {
            return Logical::Date;
        }
        if let Some(t) = lt.get(8) {
            let unit = t.get(2);
            let nanos = if unit.and_then(|u| u.get(1)).is_some() {
                1_000_000
            } else if unit.and_then(|u| u.get(2)).is_some() {
                1_000
            } else {
                1
            };
            return Logical::Timestamp(nanos);
        }
    }
    Logical::Plain
}

/// (year, month, day) of a day count since 1970-01-01 (proleptic Gregorian calendar).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

pub(crate) fn date_text(days: i64) -> String {
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

pub(crate) fn timestamp_text(nanos_since_epoch: i128) -> String {
    let days = nanos_since_epoch.div_euclid(86_400_000_000_000) as i64;
    let in_day = nanos_since_epoch.rem_euclid(86_400_000_000_000) as i64;
    let (secs, frac) = (in_day / 1_000_000_000, in_day % 1_000_000_000);
    let mut s = format!(
        "{} {:02}:{:02}:{:02}",
        date_text(days),
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    );
    if frac != 0 {
        s.push('.');
        s.push_str(format!("{frac:09}").trim_end_matches('0'));
    }
    s
}

/// The first `N` bytes of `b` as an array (zero-padded when `b` is shorter, which callers rule out first).
fn le<const N: usize>(b: &[u8]) -> [u8; N] {
    let mut out = [0u8; N];
    let n = b.len().min(N);
    out[..n].copy_from_slice(&b[..n]);
    out
}

/// A big-endian two's-complement integer of any width, as a double.
fn be_signed(b: &[u8]) -> f64 {
    let Some(first) = b.first() else { return 0.0 };
    let negative = first & 0x80 != 0;
    let magnitude = b
        .iter()
        .fold(0.0f64, |acc, x| acc * 256.0 + f64::from(if negative { !x } else { *x }));
    if negative {
        -(magnitude + 1.0)
    } else {
        magnitude
    }
}

// encodings
const E_PLAIN: i64 = 0;
const E_PLAIN_DICTIONARY: i64 = 2;
const E_RLE: i64 = 3;
const E_RLE_DICTIONARY: i64 = 8;
use crate::parquet_encodings::{
    to_plain, E_BYTE_STREAM_SPLIT, E_DELTA_BINARY_PACKED, E_DELTA_BYTE_ARRAY, E_DELTA_LENGTH_BYTE_ARRAY,
};

// ---- Thrift compact protocol ------------------------------------------------------------------

#[derive(Debug, Clone)]
enum Thrift {
    Bool(bool),
    Int(i64),
    Bin(Vec<u8>),
    List(Vec<Thrift>),
    Struct(Vec<(i16, Thrift)>),
}

impl Thrift {
    fn get(&self, id: i16) -> Option<&Thrift> {
        match self {
            Thrift::Struct(fields) => fields.iter().find(|(i, _)| *i == id).map(|(_, v)| v),
            _ => None,
        }
    }

    fn int(&self, id: i16) -> Option<i64> {
        match self.get(id)? {
            Thrift::Int(v) => Some(*v),
            _ => None,
        }
    }

    fn list(&self, id: i16) -> Option<&[Thrift]> {
        match self.get(id)? {
            Thrift::List(v) => Some(v),
            _ => None,
        }
    }

    fn text(&self, id: i16) -> Option<String> {
        match self.get(id)? {
            Thrift::Bin(b) => Some(String::from_utf8_lossy(b).into_owned()),
            _ => None,
        }
    }
}

pub(crate) struct Reader<'a> {
    b: &'a [u8],
    pub(crate) pos: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(b: &'a [u8], pos: usize) -> Self {
        Reader { b, pos }
    }

    fn byte(&mut self) -> Result<u8, String> {
        let v = *self.b.get(self.pos).ok_or("unexpected end of data")?;
        self.pos += 1;
        Ok(v)
    }

    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(n)
            .filter(|e| *e <= self.b.len())
            .ok_or("unexpected end of data")?;
        let s = &self.b[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    pub(crate) fn varint(&mut self) -> Result<u64, String> {
        let mut v = 0u64;
        for shift in (0..70).step_by(7) {
            let b = self.byte()?;
            v |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
        Err("varint is too long".to_string())
    }

    pub(crate) fn zigzag(&mut self) -> Result<i64, String> {
        let v = self.varint()?;
        Ok(((v >> 1) as i64) ^ -((v & 1) as i64))
    }

    fn value(&mut self, ty: u8, depth: usize) -> Result<Thrift, String> {
        if depth > MAX_DEPTH {
            return Err("metadata is nested too deeply".to_string());
        }
        Ok(match ty {
            1 | 2 => Thrift::Bool(self.byte()? == 1),
            3 => Thrift::Int(i64::from(self.byte()? as i8)),
            4..=6 => Thrift::Int(self.zigzag()?),
            7 => {
                self.take(8)?; // doubles only appear in statistics, which a reader does not need
                Thrift::Int(0)
            }
            8 => {
                let n = self.varint()? as usize;
                Thrift::Bin(self.take(n)?.to_vec())
            }
            9 | 10 => {
                let head = self.byte()?;
                let mut n = (head >> 4) as usize;
                if n == 15 {
                    n = self.varint()? as usize;
                }
                if n > self.b.len() - self.pos.min(self.b.len()) {
                    return Err("list is longer than the data".to_string());
                }
                let elem = head & 0x0f;
                let mut items = Vec::with_capacity(n);
                for _ in 0..n {
                    items.push(self.value(elem, depth + 1)?);
                }
                Thrift::List(items)
            }
            11 => {
                let n = self.varint()? as usize;
                if n > 0 {
                    let kv = self.byte()?;
                    for _ in 0..n {
                        self.value(kv >> 4, depth + 1)?;
                        self.value(kv & 0x0f, depth + 1)?;
                    }
                }
                Thrift::List(Vec::new())
            }
            12 => self.structure(depth + 1)?,
            _ => return Err(format!("unknown Thrift type {ty}")),
        })
    }

    fn structure(&mut self, depth: usize) -> Result<Thrift, String> {
        let mut fields = Vec::new();
        let mut last = 0i16;
        loop {
            let head = self.byte()?;
            if head == 0 {
                return Ok(Thrift::Struct(fields));
            }
            let ty = head & 0x0f;
            let delta = i16::from(head >> 4);
            let id = if delta == 0 {
                self.zigzag()? as i16
            } else {
                last + delta
            };
            last = id;
            let value = match ty {
                1 => Thrift::Bool(true),
                2 => Thrift::Bool(false),
                _ => self.value(ty, depth)?,
            };
            fields.push((id, value));
        }
    }
}

struct Writer {
    buf: Vec<u8>,
    last: Vec<i16>,
}

impl Writer {
    fn new() -> Self {
        Writer {
            buf: Vec::new(),
            last: vec![0],
        }
    }

    fn varint(&mut self, mut v: u64) {
        while v >= 0x80 {
            self.buf.push((v as u8 & 0x7f) | 0x80);
            v >>= 7;
        }
        self.buf.push(v as u8);
    }

    fn zigzag(&mut self, v: i64) {
        self.varint(((v << 1) ^ (v >> 63)) as u64);
    }

    fn field(&mut self, id: i16, ty: u8) {
        let last = self.last.last().copied().unwrap_or(0);
        let delta = id - last;
        if (1..=15).contains(&delta) {
            self.buf.push(((delta as u8) << 4) | ty);
        } else {
            self.buf.push(ty);
            self.zigzag(i64::from(id));
        }
        if let Some(slot) = self.last.last_mut() {
            *slot = id;
        }
    }

    fn int32(&mut self, id: i16, v: i32) {
        self.field(id, 5);
        self.zigzag(i64::from(v));
    }

    fn int64(&mut self, id: i16, v: i64) {
        self.field(id, 6);
        self.zigzag(v);
    }

    fn bin(&mut self, id: i16, b: &[u8]) {
        self.field(id, 8);
        self.varint(b.len() as u64);
        self.buf.extend_from_slice(b);
    }

    fn begin_struct_field(&mut self, id: i16) {
        self.field(id, 12);
        self.last.push(0);
    }

    fn begin_struct(&mut self) {
        self.last.push(0);
    }

    fn end_struct(&mut self) {
        self.buf.push(0);
        self.last.pop();
    }

    fn list_header(&mut self, id: i16, elem: u8, n: usize) {
        self.field(id, 9);
        if n < 15 {
            self.buf.push(((n as u8) << 4) | elem);
        } else {
            self.buf.push(0xf0 | elem);
            self.varint(n as u64);
        }
    }
}

// ---- RLE / bit-packing hybrid -----------------------------------------------------------------

fn rle_hybrid(data: &[u8], bit_width: u32, count: usize) -> Result<(Vec<u32>, usize), String> {
    if bit_width > 32 {
        return Err("bit width is too large".to_string());
    }
    let mut r = Reader::new(data, 0);
    let mut out: Vec<u32> = Vec::with_capacity(count.min(data.len().saturating_mul(8) + 8));
    while out.len() < count {
        let head = r.varint()?;
        if head & 1 == 0 {
            let run = (head >> 1) as usize;
            let nbytes = bit_width.div_ceil(8) as usize;
            let mut value = 0u32;
            for (i, b) in r.take(nbytes)?.iter().enumerate() {
                value |= u32::from(*b) << (8 * i);
            }
            let n = run.min(count - out.len());
            out.extend(std::iter::repeat_n(value, n));
        } else {
            let groups = (head >> 1) as usize;
            let nbytes = groups
                .checked_mul(bit_width as usize)
                .ok_or("bit-packed run is too long")?;
            let bytes = r.take(nbytes)?;
            let mask = if bit_width == 32 {
                u64::MAX >> 32
            } else {
                (1u64 << bit_width) - 1
            };
            let (mut acc, mut nbits, mut p) = (0u64, 0u32, 0usize);
            for _ in 0..groups * 8 {
                if out.len() >= count {
                    break;
                }
                while nbits < bit_width {
                    acc |= u64::from(bytes[p]) << nbits;
                    p += 1;
                    nbits += 8;
                }
                out.push((acc & mask) as u32);
                acc >>= bit_width;
                nbits -= bit_width;
            }
        }
    }
    Ok((out, r.pos))
}

fn rle_runs(levels: &[bool]) -> Vec<u8> {
    let mut w = Writer::new();
    let mut i = 0;
    while i < levels.len() {
        let v = levels[i];
        let mut j = i;
        while j < levels.len() && levels[j] == v {
            j += 1;
        }
        w.varint(((j - i) as u64) << 1);
        w.buf.push(u8::from(v));
        i = j;
    }
    w.buf
}

// ---- Snappy -----------------------------------------------------------------------------------

fn snappy_decompress(src: &[u8], expected: usize) -> Result<Vec<u8>, String> {
    let mut r = Reader::new(src, 0);
    let len = r.varint()? as usize;
    if len != expected {
        return Err(format!("snappy page says {len} bytes, the page header says {expected}"));
    }
    let mut out: Vec<u8> = Vec::with_capacity(len.min(src.len().saturating_mul(64)));
    while out.len() < len {
        let tag = r.byte()?;
        match tag & 3 {
            0 => {
                let mut n = (tag >> 2) as usize;
                if n >= 60 {
                    let extra = n - 59;
                    n = 0;
                    for (i, b) in r.take(extra)?.iter().enumerate() {
                        n |= (*b as usize) << (8 * i);
                    }
                }
                out.extend_from_slice(r.take(n + 1)?);
            }
            kind => {
                let (n, offset) = match kind {
                    1 => (
                        4 + ((tag >> 2) & 7) as usize,
                        (((tag >> 5) as usize) << 8) | r.byte()? as usize,
                    ),
                    2 => {
                        let o = r.take(2)?;
                        (1 + (tag >> 2) as usize, u16::from_le_bytes([o[0], o[1]]) as usize)
                    }
                    _ => {
                        let o = r.take(4)?;
                        (
                            1 + (tag >> 2) as usize,
                            u32::from_le_bytes([o[0], o[1], o[2], o[3]]) as usize,
                        )
                    }
                };
                if offset == 0 || offset > out.len() {
                    return Err("snappy copy points before the start".to_string());
                }
                for _ in 0..n {
                    out.push(out[out.len() - offset]);
                }
            }
        }
        if out.len() > len {
            return Err("snappy page is longer than it says".to_string());
        }
    }
    Ok(out)
}

// ---- writing ----------------------------------------------------------------------------------

fn plain_values(data: &ColumnData) -> Vec<u8> {
    let mut out = Vec::new();
    match data {
        ColumnData::Bool(v) => {
            let vals: Vec<bool> = v.iter().flatten().copied().collect();
            out.resize(vals.len().div_ceil(8), 0);
            for (i, b) in vals.iter().enumerate() {
                if *b {
                    out[i / 8] |= 1 << (i % 8);
                }
            }
        }
        ColumnData::Int(v) => v.iter().flatten().for_each(|x| out.extend_from_slice(&x.to_le_bytes())),
        ColumnData::Double(v) => v.iter().flatten().for_each(|x| out.extend_from_slice(&x.to_le_bytes())),
        ColumnData::Str(v) => v.iter().flatten().for_each(|s| {
            out.extend_from_slice(&(s.len() as u32).to_le_bytes());
            out.extend_from_slice(s.as_bytes());
        }),
    }
    out
}

fn validity(data: &ColumnData) -> Vec<bool> {
    match data {
        ColumnData::Bool(v) => v.iter().map(Option::is_some).collect(),
        ColumnData::Int(v) => v.iter().map(Option::is_some).collect(),
        ColumnData::Double(v) => v.iter().map(Option::is_some).collect(),
        ColumnData::Str(v) => v.iter().map(Option::is_some).collect(),
    }
}

/// Parquet bytes for `columns` with the default row-group size.
pub fn write(columns: &[Column]) -> Result<Vec<u8>, String> {
    write_with(columns, ROW_GROUP_ROWS)
}

pub fn write_with(columns: &[Column], rows_per_group: usize) -> Result<Vec<u8>, String> {
    if columns.is_empty() {
        return Err("a Parquet file needs at least one column".to_string());
    }
    let rows = columns[0].data.len();
    if let Some(c) = columns.iter().find(|c| c.data.len() != rows) {
        return Err(format!(
            "column `{}` has {} values, expected {rows}",
            c.name,
            c.data.len()
        ));
    }
    if columns.iter().any(|c| c.name.is_empty()) {
        return Err("a column name is empty".to_string());
    }
    if rows > i32::MAX as usize / 8 {
        return Err("too many rows for one file".to_string());
    }
    let step = rows_per_group.max(1);
    let mut out: Vec<u8> = MAGIC.to_vec();
    // (column index, data_page_offset, uncompressed, num_values) per row group
    let mut groups: Vec<(usize, i64, Vec<(i64, i64, usize)>)> = Vec::new();
    let mut start = 0;
    loop {
        let end = (start + step).min(rows);
        let mut chunks = Vec::new();
        for c in columns {
            let part = c.data.slice(start, end);
            let valid = validity(&part);
            let levels = rle_runs(&valid);
            let mut body = (levels.len() as u32).to_le_bytes().to_vec();
            body.extend_from_slice(&levels);
            body.extend_from_slice(&plain_values(&part));
            let mut h = Writer::new();
            h.int32(1, 0); // DATA_PAGE
            h.int32(2, body.len() as i32);
            h.int32(3, body.len() as i32);
            h.begin_struct_field(5);
            h.int32(1, (end - start) as i32);
            h.int32(2, E_PLAIN as i32);
            h.int32(3, E_RLE as i32);
            h.int32(4, E_RLE as i32);
            h.end_struct();
            h.buf.push(0);
            let offset = out.len() as i64;
            out.extend_from_slice(&h.buf);
            out.extend_from_slice(&body);
            chunks.push((offset, (h.buf.len() + body.len()) as i64, end - start));
        }
        groups.push((end - start, start as i64, chunks));
        start = end;
        if start >= rows {
            break;
        }
    }

    let mut m = Writer::new();
    m.int32(1, 1);
    m.list_header(2, 12, columns.len() + 1);
    m.begin_struct();
    m.bin(4, b"schema");
    m.int32(5, columns.len() as i32);
    m.end_struct();
    for c in columns {
        m.begin_struct();
        m.int32(1, c.data.physical_type());
        m.int32(3, 1); // OPTIONAL
        m.bin(4, c.name.as_bytes());
        if matches!(c.data, ColumnData::Str(_)) {
            m.int32(6, 0); // converted type UTF8
            m.begin_struct_field(10);
            m.begin_struct_field(1); // LogicalType.STRING
            m.end_struct();
            m.end_struct();
        }
        m.end_struct();
    }
    m.int64(3, rows as i64);
    m.list_header(4, 12, groups.len());
    for (nrows, _first, chunks) in &groups {
        m.begin_struct();
        m.list_header(1, 12, columns.len());
        for (c, (offset, size, _)) in columns.iter().zip(chunks) {
            m.begin_struct();
            m.int64(2, *offset);
            m.begin_struct_field(3);
            m.int32(1, c.data.physical_type());
            m.list_header(2, 5, 2);
            m.zigzag(E_PLAIN);
            m.zigzag(E_RLE);
            m.list_header(3, 8, 1);
            m.varint(c.name.len() as u64);
            m.buf.extend_from_slice(c.name.as_bytes());
            m.int32(4, 0); // UNCOMPRESSED
            m.int64(5, *nrows as i64);
            m.int64(6, *size);
            m.int64(7, *size);
            m.int64(9, *offset);
            m.end_struct();
            m.end_struct();
        }
        m.int64(2, chunks.iter().map(|c| c.1).sum());
        m.int64(3, *nrows as i64);
        m.end_struct();
    }
    m.bin(6, b"killer");
    m.buf.push(0);
    let footer = m.buf;
    out.extend_from_slice(&footer);
    out.extend_from_slice(&(footer.len() as u32).to_le_bytes());
    out.extend_from_slice(MAGIC);
    Ok(out)
}

// ---- reading ----------------------------------------------------------------------------------

enum Values {
    Bool(Vec<bool>),
    Int(Vec<i64>),
    Double(Vec<f64>),
    Str(Vec<String>),
}

impl Values {
    fn len(&self) -> usize {
        match self {
            Values::Bool(v) => v.len(),
            Values::Int(v) => v.len(),
            Values::Double(v) => v.len(),
            Values::Str(v) => v.len(),
        }
    }
}

fn decode_plain(physical: i32, logical: Logical, tlen: usize, data: &[u8], n: usize) -> Result<Values, String> {
    let need = |per: usize| {
        n.checked_mul(per)
            .filter(|t| *t <= data.len())
            .ok_or("page is shorter than its value count")
    };
    let values = match physical {
        T_BOOLEAN => {
            if data.len() < n.div_ceil(8) {
                return Err("page is shorter than its value count".to_string());
            }
            Values::Bool((0..n).map(|i| (data[i / 8] >> (i % 8)) & 1 == 1).collect())
        }
        T_INT32 => {
            need(4)?;
            Values::Int(
                data.as_chunks::<4>()
                    .0
                    .iter()
                    .take(n)
                    .map(|c| i64::from(i32::from_le_bytes(*c)))
                    .collect(),
            )
        }
        T_INT64 => {
            need(8)?;
            Values::Int(
                data.as_chunks::<8>()
                    .0
                    .iter()
                    .take(n)
                    .map(|c| i64::from_le_bytes(*c))
                    .collect(),
            )
        }
        T_FLOAT => {
            need(4)?;
            Values::Double(
                data.as_chunks::<4>()
                    .0
                    .iter()
                    .take(n)
                    .map(|c| f64::from(f32::from_le_bytes(*c)))
                    .collect(),
            )
        }
        T_DOUBLE => {
            need(8)?;
            Values::Double(
                data.as_chunks::<8>()
                    .0
                    .iter()
                    .take(n)
                    .map(|c| f64::from_le_bytes(*c))
                    .collect(),
            )
        }
        T_BYTE_ARRAY => {
            let mut r = Reader::new(data, 0);
            let mut raw: Vec<&[u8]> = Vec::with_capacity(n.min(data.len() / 4 + 1));
            for _ in 0..n {
                let len = u32::from_le_bytes(le(r.take(4)?)) as usize;
                raw.push(r.take(len)?);
            }
            match logical {
                Logical::Decimal(scale) => {
                    Values::Double(raw.iter().map(|b| be_signed(b) / 10f64.powi(scale)).collect())
                }
                _ => Values::Str(raw.iter().map(|b| String::from_utf8_lossy(b).into_owned()).collect()),
            }
        }
        T_FLBA => {
            let Logical::Decimal(scale) = logical else {
                return Err("FIXED_LEN_BYTE_ARRAY columns other than DECIMAL are not supported".to_string());
            };
            if tlen == 0 {
                return Err("FIXED_LEN_BYTE_ARRAY column has no length".to_string());
            }
            need(tlen)?;
            Values::Double(
                data.chunks_exact(tlen)
                    .take(n)
                    .map(|b| be_signed(b) / 10f64.powi(scale))
                    .collect(),
            )
        }
        T_INT96 => {
            need(12)?;
            Values::Str(
                data.as_chunks::<12>()
                    .0
                    .iter()
                    .take(n)
                    .map(|c| {
                        let nanos = i64::from_le_bytes(le(&c[..8]));
                        let julian = i64::from(u32::from_le_bytes(le(&c[8..])));
                        timestamp_text(i128::from(julian - 2_440_588) * 86_400_000_000_000 + i128::from(nanos))
                    })
                    .collect(),
            )
        }
        _ => return Err(format!("unknown column type {physical}")),
    };
    Ok(match (values, logical) {
        (Values::Int(v), Logical::Decimal(scale)) => {
            Values::Double(v.into_iter().map(|x| x as f64 / 10f64.powi(scale)).collect())
        }
        (Values::Int(v), Logical::Date) => Values::Str(v.into_iter().map(date_text).collect()),
        (Values::Int(v), Logical::Timestamp(unit)) => Values::Str(
            v.into_iter()
                .map(|x| timestamp_text(i128::from(x) * i128::from(unit)))
                .collect(),
        ),
        (other, _) => other,
    })
}

fn pick(dict: &Values, idx: &[u32]) -> Result<Values, String> {
    let bad = || "dictionary index is out of range".to_string();
    Ok(match dict {
        Values::Bool(d) => Values::Bool(
            idx.iter()
                .map(|i| d.get(*i as usize).copied().ok_or_else(bad))
                .collect::<Result<_, _>>()?,
        ),
        Values::Int(d) => Values::Int(
            idx.iter()
                .map(|i| d.get(*i as usize).copied().ok_or_else(bad))
                .collect::<Result<_, _>>()?,
        ),
        Values::Double(d) => Values::Double(
            idx.iter()
                .map(|i| d.get(*i as usize).copied().ok_or_else(bad))
                .collect::<Result<_, _>>()?,
        ),
        Values::Str(d) => Values::Str(
            idx.iter()
                .map(|i| d.get(*i as usize).cloned().ok_or_else(bad))
                .collect::<Result<_, _>>()?,
        ),
    })
}

fn push_values(into: &mut ColumnData, valid: &[bool], vals: Values) -> Result<(), String> {
    if valid.iter().filter(|v| **v).count() != vals.len() {
        return Err("page has a different number of values than its definition levels".to_string());
    }
    macro_rules! spread {
        ($dst:expr, $src:expr) => {{
            let mut it = $src.into_iter();
            for v in valid {
                $dst.push(if *v { it.next() } else { None });
            }
        }};
    }
    match (into, vals) {
        (ColumnData::Bool(d), Values::Bool(s)) => spread!(d, s),
        (ColumnData::Int(d), Values::Int(s)) => spread!(d, s),
        (ColumnData::Double(d), Values::Double(s)) => spread!(d, s),
        (ColumnData::Str(d), Values::Str(s)) => spread!(d, s),
        _ => return Err("page values do not match the column type".to_string()),
    }
    Ok(())
}

/// Cap on a page's declared sizes: a page header is untrusted, so this stops a tiny file from asking for gigabytes.
const MAX_PAGE_BYTES: usize = 1 << 30;
/// Cap on the values a page header may claim.
const MAX_PAGE_VALUES: usize = 1 << 26;

fn decompress(codec: i64, body: &[u8], expected: usize) -> Result<Vec<u8>, String> {
    if codec != 0 && expected == 0 && body.is_empty() {
        return Ok(Vec::new());
    }
    let out = match codec {
        0 => return Ok(body.to_vec()),
        1 => return snappy_decompress(body, expected),
        2 => crate::inflate::decompress_auto(body, expected)?,
        3 => return Err("LZO-compressed pages are not supported".to_string()),
        4 => {
            return Err(
                "BROTLI-compressed pages are not supported (write the file with snappy, zstd or no compression)"
                    .to_string(),
            )
        }
        5 => crate::lz4_block::legacy(body, expected)?,
        6 => crate::zstd_decode::decompress(body, expected)?,
        7 => crate::lz4_block::block(body, expected)?,
        other => return Err(format!("unknown compression codec {other}")),
    };
    if out.len() != expected {
        return Err(format!(
            "compressed page holds {} bytes, the page header says {expected}",
            out.len()
        ));
    }
    Ok(out)
}

struct Leaf {
    name: String,
    optional: bool,
    physical: i32,
    logical: Logical,
    /// FIXED_LEN_BYTE_ARRAY width
    tlen: usize,
}

fn read_column(bytes: &[u8], chunk: &Thrift, leaf: &Leaf, into: &mut ColumnData) -> Result<(), String> {
    let meta = chunk.get(3).ok_or("column chunk has no metadata")?;
    let physical = meta.int(1).ok_or("column has no type")? as i32;
    let codec = meta.int(4).unwrap_or(0);
    let total = meta.int(5).ok_or("column has no value count")? as usize;
    let dict_offset = meta.int(11).filter(|o| *o > 0);
    let start = dict_offset.or(meta.int(9)).ok_or("column has no page offset")? as usize;
    let mut r = Reader::new(bytes, start);
    let mut dictionary: Option<Values> = None;
    let mut seen = 0usize;
    let footer_start = bytes.len().saturating_sub(8);
    while seen < total {
        if r.pos >= footer_start {
            return Err("column pages end before all values were read".to_string());
        }
        let header = r.structure(0)?;
        let kind = header.int(1).ok_or("page has no type")?;
        let size_of = |id: i16, what: &str| -> Result<usize, String> {
            header
                .int(id)
                .and_then(|v| usize::try_from(v).ok())
                .filter(|v| *v <= MAX_PAGE_BYTES)
                .ok_or_else(|| format!("page has no valid {what}"))
        };
        let uncompressed = size_of(2, "size")?;
        let compressed = size_of(3, "compressed size")?;
        let raw = r.take(compressed)?;
        match kind {
            2 => {
                let dh = header.get(7).ok_or("dictionary page has no header")?;
                let n = dh.int(1).ok_or("dictionary page has no count")? as usize;
                if n > MAX_PAGE_VALUES {
                    return Err("dictionary page has too many values".to_string());
                }
                let body = decompress(codec, raw, uncompressed)?;
                dictionary = Some(decode_plain(physical, leaf.logical, leaf.tlen, &body, n)?);
            }
            0 | 3 => {
                let v2 = kind == 3;
                let dh = header.get(if v2 { 8 } else { 5 }).ok_or("data page has no header")?;
                let n = usize::try_from(dh.int(1).ok_or("data page has no count")?)
                    .ok()
                    .filter(|n| *n <= MAX_PAGE_VALUES)
                    .ok_or("data page has an invalid value count")?;
                let encoding = dh.int(if v2 { 4 } else { 2 }).ok_or("data page has no encoding")?;
                let (valid, values): (Vec<bool>, Vec<u8>) = if v2 {
                    let def_len = dh.int(5).unwrap_or(0) as usize;
                    let rep_len = dh.int(6).unwrap_or(0) as usize;
                    if rep_len != 0 {
                        return Err(format!("repeated column `{}` is not supported", leaf.name));
                    }
                    if def_len + rep_len > raw.len() {
                        return Err("data page is shorter than its levels".to_string());
                    }
                    let compressed_values = !matches!(dh.get(7), Some(Thrift::Bool(false)));
                    let rest = &raw[def_len..];
                    let values = if compressed_values {
                        decompress(
                            codec,
                            rest,
                            uncompressed
                                .checked_sub(def_len)
                                .ok_or("data page sizes do not add up")?,
                        )?
                    } else {
                        rest.to_vec()
                    };
                    let valid = if leaf.optional {
                        rle_hybrid(&raw[..def_len], 1, n)?
                            .0
                            .into_iter()
                            .map(|l| l == 1)
                            .collect()
                    } else {
                        vec![true; n]
                    };
                    (valid, values)
                } else {
                    let body = decompress(codec, raw, uncompressed)?;
                    if leaf.optional {
                        if body.len() < 4 {
                            return Err("data page is too short".to_string());
                        }
                        let len = u32::from_le_bytes(le(&body[..4])) as usize;
                        let levels = body
                            .get(4..4 + len)
                            .ok_or("definition levels are longer than the page")?;
                        let valid = rle_hybrid(levels, 1, n)?.0.into_iter().map(|l| l == 1).collect();
                        (valid, body[4 + len..].to_vec())
                    } else {
                        (vec![true; n], body)
                    }
                };
                let present = valid.iter().filter(|v| **v).count();
                let vals = match encoding {
                    E_PLAIN => decode_plain(physical, leaf.logical, leaf.tlen, &values, present)?,
                    E_PLAIN_DICTIONARY | E_RLE_DICTIONARY => {
                        let dict = dictionary
                            .as_ref()
                            .ok_or("dictionary-encoded page without a dictionary")?;
                        let width = u32::from(*values.first().ok_or("dictionary page data is empty")?);
                        let (idx, _) = rle_hybrid(&values[1..], width, present)?;
                        pick(dict, &idx)?
                    }
                    E_RLE if physical == T_BOOLEAN => {
                        let len = u32::from_le_bytes(le(values.get(..4).ok_or("boolean page is too short")?)) as usize;
                        let body = values.get(4..4 + len).ok_or("boolean run data is longer than the page")?;
                        Values::Bool(rle_hybrid(body, 1, present)?.0.into_iter().map(|b| b == 1).collect())
                    }
                    E_DELTA_BINARY_PACKED | E_DELTA_LENGTH_BYTE_ARRAY | E_DELTA_BYTE_ARRAY | E_BYTE_STREAM_SPLIT => {
                        let plain = to_plain(encoding, physical, leaf.tlen, &values, present)?;
                        decode_plain(physical, leaf.logical, leaf.tlen, &plain, present)?
                    }
                    other => {
                        return Err(format!(
                            "page encoding {other} is not supported (PLAIN, dictionary, RLE booleans, DELTA_* and BYTE_STREAM_SPLIT are)"
                        ))
                    }
                };
                push_values(into, &valid, vals)?;
                seen += n;
            }
            _ => {} // index pages carry nothing a reader needs
        }
    }
    Ok(())
}

/// The footer metadata of a Parquet file, after the magic and length checks.
fn footer(bytes: &[u8]) -> Result<Thrift, String> {
    if bytes.len() < 12 {
        return Err("not a Parquet file".to_string());
    }
    if &bytes[bytes.len() - 4..] == b"PARE" {
        return Err("encrypted Parquet files are not supported".to_string());
    }
    if &bytes[..4] != MAGIC || &bytes[bytes.len() - 4..] != MAGIC {
        return Err("not a Parquet file".to_string());
    }
    let flen = u32::from_le_bytes(le(&bytes[bytes.len() - 8..bytes.len() - 4])) as usize;
    let fstart = (bytes.len() - 8)
        .checked_sub(flen)
        .filter(|s| *s >= 4)
        .ok_or("footer length is wrong")?;
    Reader::new(bytes, fstart).structure(0)
}

/// The columns of a Parquet file.
pub fn read(bytes: &[u8]) -> Result<Vec<Column>, String> {
    let meta = footer(bytes)?;
    let schema = meta.list(2).ok_or("file has no schema")?;
    let root_children = schema.first().and_then(|s| s.int(5)).unwrap_or(0) as usize;
    let mut leaves = Vec::new();
    for el in schema.iter().skip(1) {
        let name = el.text(4).unwrap_or_default();
        if el.int(5).unwrap_or(0) > 0 || el.int(1).is_none() {
            return Err(format!("nested column `{name}` is not supported (flat tables only)"));
        }
        if el.int(3) == Some(2) {
            return Err(format!("repeated column `{name}` is not supported"));
        }
        leaves.push(Leaf {
            optional: el.int(3) == Some(1),
            physical: el.int(1).unwrap_or(0) as i32,
            logical: logical_of(el),
            tlen: el.int(2).unwrap_or(0) as usize,
            name,
        });
    }
    if leaves.len() != root_children {
        return Err("schema is not a flat list of columns".to_string());
    }
    let mut columns = Vec::new();
    for leaf in &leaves {
        columns.push(Column {
            name: leaf.name.clone(),
            data: ColumnData::empty_like(leaf.physical, leaf.logical)
                .map_err(|e| format!("column `{}`: {e}", leaf.name))?,
        });
    }
    for group in meta.list(4).unwrap_or(&[]) {
        let chunks = group.list(1).ok_or("row group has no columns")?;
        if chunks.len() != leaves.len() {
            return Err("row group has a different number of columns than the schema".to_string());
        }
        for ((chunk, leaf), col) in chunks.iter().zip(&leaves).zip(columns.iter_mut()) {
            read_column(bytes, chunk, leaf, &mut col.data).map_err(|e| format!("column `{}`: {e}", leaf.name))?;
        }
    }
    Ok(columns)
}

/// Column names and types of a file (`boolean`, `int32`, `int64`, `float`, `double`, `string`, `binary`), without
/// reading any data.
pub fn schema(bytes: &[u8]) -> Result<Vec<(String, &'static str)>, String> {
    let meta = footer(bytes)?;
    Ok(meta
        .list(2)
        .unwrap_or(&[])
        .iter()
        .skip(1)
        .map(|el| {
            let ty = match el.int(1) {
                Some(0) => "boolean",
                Some(1) => "int32",
                Some(2) => "int64",
                Some(3) => "int96",
                Some(4) => "float",
                Some(5) => "double",
                Some(6) if el.int(6) == Some(0) => "string",
                Some(6) => "binary",
                Some(_) => "fixed",
                None => "group",
            };
            (el.text(4).unwrap_or_default(), ty)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<Column> {
        vec![
            Column {
                name: "id".into(),
                data: ColumnData::Int(vec![Some(1), None, Some(-3), Some(i64::MAX)]),
            },
            Column {
                name: "score".into(),
                data: ColumnData::Double(vec![Some(1.5), Some(-0.25), None, Some(1e300)]),
            },
            Column {
                name: "name".into(),
                data: ColumnData::Str(vec![
                    Some("a".into()),
                    Some("".into()),
                    None,
                    Some("hÃ©llo, wÃ¶rld".into()),
                ]),
            },
            Column {
                name: "ok".into(),
                data: ColumnData::Bool(vec![Some(true), None, Some(false), Some(true)]),
            },
        ]
    }

    #[test]
    fn a_table_with_nulls_round_trips() {
        let bytes = write(&sample()).unwrap();
        assert_eq!(&bytes[..4], b"PAR1");
        assert_eq!(&bytes[bytes.len() - 4..], b"PAR1");
        assert_eq!(read(&bytes).unwrap(), sample());
    }

    #[test]
    fn several_row_groups_round_trip() {
        let n = 25;
        let cols = vec![
            Column {
                name: "n".into(),
                data: ColumnData::Int((0..n).map(|i| (i % 4 != 0).then_some(i as i64)).collect()),
            },
            Column {
                name: "s".into(),
                data: ColumnData::Str((0..n).map(|i| Some(format!("row{i}"))).collect()),
            },
        ];
        let bytes = write_with(&cols, 7).unwrap();
        assert_eq!(read(&bytes).unwrap(), cols);
    }

    #[test]
    fn an_empty_table_keeps_its_columns() {
        let cols = vec![Column {
            name: "x".into(),
            data: ColumnData::Int(Vec::new()),
        }];
        assert_eq!(read(&write(&cols).unwrap()).unwrap(), cols);
    }

    #[test]
    fn the_schema_lists_names_and_types() {
        let s = schema(&write(&sample()).unwrap()).unwrap();
        assert_eq!(
            s,
            vec![
                ("id".to_string(), "int64"),
                ("score".to_string(), "double"),
                ("name".to_string(), "string"),
                ("ok".to_string(), "boolean")
            ]
        );
    }

    #[test]
    fn bad_input_is_refused_not_misread() {
        assert!(write(&[]).is_err());
        let ragged = vec![
            Column {
                name: "a".into(),
                data: ColumnData::Int(vec![Some(1)]),
            },
            Column {
                name: "b".into(),
                data: ColumnData::Int(vec![]),
            },
        ];
        assert!(write(&ragged).unwrap_err().contains("`b`"));
        assert_eq!(read(b"hello world, not parquet").unwrap_err(), "not a Parquet file");
        let mut bytes = write(&sample()).unwrap();
        let cut = bytes.len() - 20;
        bytes.truncate(cut);
        assert!(read(&bytes).is_err());
        let mut bytes = write(&sample()).unwrap();
        let n = bytes.len();
        bytes[n - 8..n - 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(read(&bytes).is_err());
    }

    #[test]
    fn snappy_literals_and_overlapping_copies() {
        // "hello " literal, then a 12-byte copy at offset 6 (overlaps what it copies)
        let mut src = vec![18u8, 5 << 2];
        src.extend_from_slice(b"hello ");
        src.extend_from_slice(&[(11 << 2) | 2, 6, 0]);
        assert_eq!(snappy_decompress(&src, 18).unwrap(), b"hello hello hello ");
        assert!(snappy_decompress(&src, 17).is_err());
        assert!(snappy_decompress(&[4, (3 << 2) | 2, 9, 0], 4).is_err()); // copy before the start
    }

    #[test]
    fn rle_hybrid_reads_runs_and_bit_packed_groups() {
        // run of 5 x value 3 (width 2), then one bit-packed group 0,1,2,3,0,1,2,3
        let data = [5 << 1, 3, (1 << 1) | 1, 0b11_10_01_00, 0b11_10_01_00];
        let (v, used) = rle_hybrid(&data, 2, 13).unwrap();
        assert_eq!(v, vec![3, 3, 3, 3, 3, 0, 1, 2, 3, 0, 1, 2, 3]);
        assert_eq!(used, data.len());
    }

    /// A file shaped like what DuckDB and Spark write: a dictionary page, then an RLE_DICTIONARY data page.
    #[test]
    fn dictionary_pages_are_read() {
        let dict_values = [b"red".as_slice(), b"green".as_slice()];
        let mut dict_body = Vec::new();
        for v in dict_values {
            dict_body.extend_from_slice(&(v.len() as u32).to_le_bytes());
            dict_body.extend_from_slice(v);
        }
        let mut out = MAGIC.to_vec();
        let dict_off = out.len() as i64;
        let mut h = Writer::new();
        h.int32(1, 2);
        h.int32(2, dict_body.len() as i32);
        h.int32(3, dict_body.len() as i32);
        h.begin_struct_field(7);
        h.int32(1, 2);
        h.int32(2, 0);
        h.end_struct();
        h.buf.push(0);
        out.extend_from_slice(&h.buf);
        out.extend_from_slice(&dict_body);
        // 5 values, none null (REQUIRED): indices 0,1,1,0,0 at width 1, one bit-packed group
        let page = vec![1u8, (1 << 1) | 1, 0b0000_0110];
        let data_off = out.len() as i64;
        let mut h = Writer::new();
        h.int32(1, 0);
        h.int32(2, page.len() as i32);
        h.int32(3, page.len() as i32);
        h.begin_struct_field(5);
        h.int32(1, 5);
        h.int32(2, E_RLE_DICTIONARY as i32);
        h.int32(3, 3);
        h.int32(4, 3);
        h.end_struct();
        h.buf.push(0);
        out.extend_from_slice(&h.buf);
        out.extend_from_slice(&page);

        let mut m = Writer::new();
        m.int32(1, 1);
        m.list_header(2, 12, 2);
        m.begin_struct();
        m.bin(4, b"schema");
        m.int32(5, 1);
        m.end_struct();
        m.begin_struct();
        m.int32(1, T_BYTE_ARRAY);
        m.int32(3, 0);
        m.bin(4, b"color");
        m.end_struct();
        m.int64(3, 5);
        m.list_header(4, 12, 1);
        m.begin_struct();
        m.list_header(1, 12, 1);
        m.begin_struct();
        m.int64(2, data_off);
        m.begin_struct_field(3);
        m.int32(1, T_BYTE_ARRAY);
        m.int32(4, 0);
        m.int64(5, 5);
        m.int64(9, data_off);
        m.int64(11, dict_off);
        m.end_struct();
        m.end_struct();
        m.int64(2, 0);
        m.int64(3, 5);
        m.end_struct();
        m.buf.push(0);
        let footer = m.buf;
        out.extend_from_slice(&footer);
        out.extend_from_slice(&(footer.len() as u32).to_le_bytes());
        out.extend_from_slice(MAGIC);

        let cols = read(&out).unwrap();
        let expect: Vec<Option<String>> = ["red", "green", "green", "red", "red"]
            .iter()
            .map(|s| Some(s.to_string()))
            .collect();
        assert_eq!(
            cols,
            vec![Column {
                name: "color".into(),
                data: ColumnData::Str(expect)
            }]
        );
    }

    #[test]
    fn dates_timestamps_decimals_and_int96_decode() {
        assert_eq!(date_text(0), "1970-01-01");
        assert_eq!(date_text(-1), "1969-12-31");
        assert_eq!(date_text(19_783), "2024-03-01");
        assert_eq!(date_text(11_016), "2000-02-29");
        assert_eq!(
            timestamp_text(86_400_000_000_000 + 3_661_000_000_000 + 500_000_000),
            "1970-01-02 01:01:01.5"
        );
        assert_eq!(timestamp_text(-1_000_000_000), "1969-12-31 23:59:59");
        assert_eq!(be_signed(&[0xff, 0xfe]), -2.0);
        assert_eq!(be_signed(&[0x01, 0x00]), 256.0);
        assert_eq!(be_signed(&[]), 0.0);

        let flba = [0x00, 0x7b, 0xff, 0xfe];
        match decode_plain(T_FLBA, Logical::Decimal(2), 2, &flba, 2).unwrap() {
            Values::Double(v) => assert_eq!(v, vec![1.23, -0.02]),
            _ => panic!("decimal should be doubles"),
        }
        assert!(decode_plain(T_FLBA, Logical::Plain, 2, &flba, 2).is_err());

        let mut int96 = 3_600_000_000_000i64.to_le_bytes().to_vec();
        int96.extend_from_slice(&2_440_589u32.to_le_bytes());
        match decode_plain(T_INT96, Logical::Plain, 0, &int96, 1).unwrap() {
            Values::Str(v) => assert_eq!(v, vec!["1970-01-02 01:00:00".to_string()]),
            _ => panic!("INT96 should be text"),
        }
        match decode_plain(T_INT32, Logical::Date, 0, &19_783i32.to_le_bytes(), 1).unwrap() {
            Values::Str(v) => assert_eq!(v, vec!["2024-03-01".to_string()]),
            _ => panic!("dates should be text"),
        }
    }

    #[test]
    fn every_codec_decompresses_a_real_page() {
        // made with Python's gzip, the zstandard package and pyarrow's lz4_raw codec
        const GZIP: [u8; 29] = [
            0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x0a, 0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x57, 0xc8, 0x40,
            0x27, 0xb9, 0x00, 0x00, 0x88, 0x59, 0x0b, 0x18, 0x00, 0x00, 0x00,
        ];
        const ZSTD: [u8; 22] = [
            0x28, 0xb5, 0x2f, 0xfd, 0x20, 0x18, 0x6d, 0x00, 0x00, 0x38, 0x68, 0x65, 0x6c, 0x6c, 0x6f, 0x20, 0x0a, 0x01,
            0x00, 0x99, 0x4b, 0x11,
        ];
        const LZ4_RAW: [u8; 15] = [
            0x69, 0x68, 0x65, 0x6c, 0x6c, 0x6f, 0x20, 0x06, 0x00, 0x50, 0x65, 0x6c, 0x6c, 0x6f, 0x0a,
        ];
        let want = b"hello hello hello hello\n";
        assert_eq!(decompress(2, &GZIP, 24).unwrap(), want);
        assert_eq!(decompress(6, &ZSTD, 24).unwrap(), want);
        assert_eq!(decompress(7, &LZ4_RAW, 24).unwrap(), want);
        let mut hadoop = 24u32.to_be_bytes().to_vec();
        hadoop.extend_from_slice(&(LZ4_RAW.len() as u32).to_be_bytes());
        hadoop.extend_from_slice(&LZ4_RAW);
        assert_eq!(decompress(5, &hadoop, 24).unwrap(), want);
        assert_eq!(decompress(5, &LZ4_RAW, 24).unwrap(), want);
        // a page that decodes to a different size than its header says is refused
        for (codec, body) in [(2, &GZIP[..]), (6, &ZSTD[..]), (7, &LZ4_RAW[..])] {
            assert!(decompress(codec, body, 23).is_err());
            assert!(decompress(codec, body, 25).is_err());
        }
    }

    #[test]
    fn unsupported_files_say_what_is_missing() {
        let mut bytes = write(&sample()).unwrap();
        let n = bytes.len();
        bytes[n - 4..].copy_from_slice(b"PARE");
        assert!(read(&bytes).unwrap_err().contains("encrypted"));
        assert!(decompress(4, &[1], 1).unwrap_err().contains("BROTLI"));
        assert!(decompress(3, &[1], 1).unwrap_err().contains("LZO"));
        assert!(decompress(9, &[1], 1).unwrap_err().contains("unknown"));
        assert!(decompress(6, &[0x28, 0xb5, 0x2f, 0xfd, 0x24, 0], 1).is_err());
        assert_eq!(decompress(6, &[], 0).unwrap(), b"");
    }
}
