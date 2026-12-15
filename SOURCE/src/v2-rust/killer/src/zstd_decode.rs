//! Zstandard (RFC 8878) frame decoder, no external crates.
//!
//! Frames with raw, RLE and compressed blocks; literals sections (raw, RLE, Huffman with one or four streams,
//! FSE-compressed or direct tree descriptions, treeless reuse); sequences with predefined, RLE, FSE-compressed and
//! repeated tables; the repeat-offset history; skippable frames; the XXH64 content checksum. Dictionaries are
//! refused with a clear error.
//!
//! `max_out` bounds the decoded size: a declared content size above it is refused up front and decoding stops with an
//! error the moment the output would pass it, so a small hostile frame cannot expand into memory. Truncated or
//! corrupt input is an `Err`, never a panic.

use std::borrow::Cow;

const MAGIC: u32 = 0xFD2F_B528;
const SKIPPABLE_MASK: u32 = 0xFFFF_FFF0;
const SKIPPABLE: u32 = 0x184D_2A50;
const BLOCK_MAX: usize = 128 * 1024;
const MAX_HUF_BITS: u32 = 11;
const MAX_LL: usize = 35;
const MAX_ML: usize = 52;
const MAX_OF: usize = 31;

const LL_BITS: [u8; 36] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 4, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
];
const LL_BASE: [u32; 36] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 18, 20, 22, 24, 28, 32, 40, 48, 64, 128, 256, 512, 1024,
    2048, 4096, 8192, 16384, 32768, 65536,
];
const ML_BITS: [u8; 53] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2,
    3, 3, 4, 4, 5, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
];
const ML_BASE: [u32; 53] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32,
    33, 34, 35, 37, 39, 41, 43, 47, 51, 59, 67, 83, 99, 131, 259, 515, 1027, 2051, 4099, 8195, 16387, 32771, 65539,
];
const LL_DEFAULT: [i16; 36] = [
    4, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 2, 1, 1, 1, 1, 1, -1, -1, -1, -1,
];
const ML_DEFAULT: [i16; 53] = [
    1, 4, 3, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1, -1, -1,
];
const OF_DEFAULT: [i16; 29] = [
    1, 1, 1, 1, 1, 1, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1,
];

fn corrupt(what: &str) -> String {
    format!("zstd data is corrupt: {what}")
}

fn truncated() -> String {
    "zstd data is truncated".to_string()
}

fn too_big() -> String {
    "zstd data is larger than expected".to_string()
}

// ---- XXH64 (the frame content checksum) -------------------------------------------------------

const P1: u64 = 0x9E37_79B1_85EB_CA87;
const P2: u64 = 0xC2B2_AE3D_27D4_EB4F;
const P3: u64 = 0x1656_67B1_9E37_79F9;
const P4: u64 = 0x85EB_CA77_C2B2_AE63;
const P5: u64 = 0x27D4_EB2F_1656_67C5;

fn le64(b: &[u8]) -> u64 {
    let mut a = [0u8; 8];
    a[..b.len().min(8)].copy_from_slice(&b[..b.len().min(8)]);
    u64::from_le_bytes(a)
}

fn xxh_round(acc: u64, input: u64) -> u64 {
    acc.wrapping_add(input.wrapping_mul(P2))
        .rotate_left(31)
        .wrapping_mul(P1)
}

fn xxh_merge(h: u64, v: u64) -> u64 {
    (h ^ xxh_round(0, v)).wrapping_mul(P1).wrapping_add(P4)
}

fn xxh64(data: &[u8]) -> u64 {
    let mut rest = data;
    let mut h = if data.len() >= 32 {
        let mut v = [P1.wrapping_add(P2), P2, 0, 0u64.wrapping_sub(P1)];
        while rest.len() >= 32 {
            for (i, acc) in v.iter_mut().enumerate() {
                *acc = xxh_round(*acc, le64(&rest[i * 8..]));
            }
            rest = &rest[32..];
        }
        let mut h = v[0]
            .rotate_left(1)
            .wrapping_add(v[1].rotate_left(7))
            .wrapping_add(v[2].rotate_left(12))
            .wrapping_add(v[3].rotate_left(18));
        for x in v {
            h = xxh_merge(h, x);
        }
        h
    } else {
        P5
    };
    h = h.wrapping_add(data.len() as u64);
    while rest.len() >= 8 {
        h = (h ^ xxh_round(0, le64(rest)))
            .rotate_left(27)
            .wrapping_mul(P1)
            .wrapping_add(P4);
        rest = &rest[8..];
    }
    if rest.len() >= 4 {
        let k = le64(&rest[..4]);
        h = (h ^ k.wrapping_mul(P1))
            .rotate_left(23)
            .wrapping_mul(P2)
            .wrapping_add(P3);
        rest = &rest[4..];
    }
    for b in rest {
        h = (h ^ u64::from(*b).wrapping_mul(P5)).rotate_left(11).wrapping_mul(P1);
    }
    h ^= h >> 33;
    h = h.wrapping_mul(P2);
    h ^= h >> 29;
    h = h.wrapping_mul(P3);
    h ^ (h >> 32)
}

// ---- bit streams ------------------------------------------------------------------------------

/// Reads a stream written back to front: the last byte carries a marker bit, and values are read from the end.
/// Reading past the beginning yields zero bits and sets `over`.
struct Backward<'a> {
    data: &'a [u8],
    remaining: usize,
    over: bool,
}

impl<'a> Backward<'a> {
    fn new(data: &'a [u8]) -> Result<Self, String> {
        let last = *data.last().ok_or_else(truncated)?;
        if last == 0 {
            return Err(corrupt("bit stream has no end marker"));
        }
        Ok(Backward {
            data,
            remaining: (data.len() - 1) * 8 + (7 - last.leading_zeros() as usize),
            over: false,
        })
    }

    fn load(&self, idx: usize) -> u64 {
        match self.data.get(idx..) {
            Some(s) => le64(s),
            None => 0,
        }
    }

    /// The next `n` (at most 32) bits, not consumed.
    fn peek(&self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        let n = n as usize;
        let mask = (1u64 << n) - 1;
        if self.remaining >= n {
            let lo = self.remaining - n;
            ((self.load(lo >> 3) >> (lo & 7)) & mask) as u32
        } else if self.remaining == 0 {
            0
        } else {
            let have = self.remaining;
            (((self.load(0) & ((1u64 << have) - 1)) << (n - have)) & mask) as u32
        }
    }

    fn consume(&mut self, n: u32) {
        let n = n as usize;
        if n > self.remaining {
            self.over = true;
            self.remaining = 0;
        } else {
            self.remaining -= n;
        }
    }

    fn read(&mut self, n: u32) -> u32 {
        let v = self.peek(n);
        self.consume(n);
        v
    }
}

/// A forward little-endian bit reader for FSE table descriptions.
struct Forward<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Forward<'_> {
    fn read(&mut self, n: u32) -> Result<u32, String> {
        if self.pos + n as usize > self.data.len() * 8 {
            return Err(truncated());
        }
        let v = self.peek(n);
        self.pos += n as usize;
        Ok(v)
    }

    fn peek(&self, n: u32) -> u32 {
        let byte = self.pos >> 3;
        let word = self.data.get(byte..).map_or(0, le64);
        ((word >> (self.pos & 7)) & ((1u64 << n) - 1)) as u32
    }
}

// ---- FSE --------------------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct Cell {
    symbol: u8,
    nb: u8,
    base: u16,
}

struct Fse {
    log: u32,
    cells: Vec<Cell>,
}

fn build_fse(counts: &[i16], log: u32) -> Result<Fse, String> {
    let size = 1usize << log;
    let total: usize = counts.iter().map(|c| if *c < 0 { 1 } else { *c as usize }).sum();
    if total != size {
        return Err(corrupt("FSE probabilities do not add up"));
    }
    let mut cells = vec![Cell::default(); size];
    let mut high = size - 1;
    let mut next = vec![0u32; counts.len()];
    for (s, c) in counts.iter().enumerate() {
        if *c < 0 {
            cells[high].symbol = s as u8;
            high = high.wrapping_sub(1);
            next[s] = 1;
        } else {
            next[s] = *c as u32;
        }
    }
    let step = (size >> 1) + (size >> 3) + 3;
    let mask = size - 1;
    let mut pos = 0usize;
    for (s, c) in counts.iter().enumerate() {
        for _ in 0..(*c).max(0) {
            cells[pos].symbol = s as u8;
            pos = (pos + step) & mask;
            while pos > high && high != usize::MAX {
                pos = (pos + step) & mask;
            }
        }
    }
    if pos != 0 {
        return Err(corrupt("FSE table does not close"));
    }
    for cell in cells.iter_mut() {
        let s = cell.symbol as usize;
        let ns = next[s];
        next[s] += 1;
        let nb = log - (31 - ns.leading_zeros());
        cell.nb = nb as u8;
        cell.base = ((ns << nb) as usize - size) as u16;
    }
    Ok(Fse { log, cells })
}

/// Reads a table description; returns the table and how many bytes the description used.
fn read_fse_table(src: &[u8], max_log: u32, max_symbol: usize) -> Result<(Fse, usize), String> {
    let mut r = Forward { data: src, pos: 0 };
    let log = r.read(4)? + 5;
    if log > max_log {
        return Err(corrupt("FSE accuracy is too high"));
    }
    let mut remaining = (1i32 << log) + 1;
    let mut threshold = 1i32 << log;
    let mut nb_bits = log + 1;
    let mut counts: Vec<i16> = Vec::new();
    let mut previous0 = false;
    while remaining > 1 && counts.len() <= max_symbol {
        if previous0 {
            loop {
                let run = r.read(2)? as usize;
                counts.extend(std::iter::repeat_n(0i16, run));
                if run != 3 {
                    break;
                }
                if counts.len() > max_symbol {
                    break;
                }
            }
            if counts.len() > max_symbol {
                return Err(corrupt("FSE table names too many symbols"));
            }
        }
        let max = (2 * threshold - 1) - remaining;
        let low = r.peek(nb_bits - 1) as i32;
        let mut count = if low < max {
            r.read(nb_bits - 1)?;
            low
        } else {
            let v = r.peek(nb_bits) as i32 & (2 * threshold - 1);
            r.read(nb_bits)?;
            if v >= threshold {
                v - max
            } else {
                v
            }
        };
        count -= 1;
        remaining -= count.abs();
        if remaining < 1 {
            return Err(corrupt("FSE probabilities are too large"));
        }
        counts.push(count as i16);
        previous0 = count == 0;
        while remaining < threshold {
            nb_bits -= 1;
            threshold >>= 1;
        }
    }
    if remaining != 1 || counts.len() > max_symbol + 1 {
        return Err(corrupt("FSE table is incomplete"));
    }
    Ok((build_fse(&counts, log)?, r.pos.div_ceil(8)))
}

fn rle_table(symbol: u8) -> Fse {
    Fse {
        log: 0,
        cells: vec![Cell { symbol, nb: 0, base: 0 }],
    }
}

// ---- Huffman literals -------------------------------------------------------------------------

struct Huffman {
    max_bits: u32,
    /// (symbol, code length) for every `max_bits`-bit pattern
    entries: Vec<(u8, u8)>,
}

fn decode_weights(src: &[u8]) -> Result<Vec<u8>, String> {
    let (fse, used) = read_fse_table(src, 6, 255)?;
    let mut st = Backward::new(src.get(used..).ok_or_else(truncated)?)?;
    let mut s1 = st.read(fse.log) as usize;
    let mut s2 = st.read(fse.log) as usize;
    let mut weights = Vec::new();
    let cell = |s: usize| {
        fse.cells
            .get(s)
            .copied()
            .ok_or_else(|| corrupt("FSE state is out of range"))
    };
    loop {
        let c1 = cell(s1)?;
        weights.push(c1.symbol);
        s1 = usize::from(c1.base) + st.read(u32::from(c1.nb)) as usize;
        if st.over {
            weights.push(cell(s2)?.symbol);
            break;
        }
        let c2 = cell(s2)?;
        weights.push(c2.symbol);
        s2 = usize::from(c2.base) + st.read(u32::from(c2.nb)) as usize;
        if st.over {
            weights.push(cell(s1)?.symbol);
            break;
        }
        if weights.len() > 255 {
            return Err(corrupt("Huffman tree has too many weights"));
        }
    }
    if weights.len() > 255 {
        return Err(corrupt("Huffman tree has too many weights"));
    }
    Ok(weights)
}

impl Huffman {
    /// Reads a tree description; returns the table and the bytes the description used.
    fn read(src: &[u8]) -> Result<(Huffman, usize), String> {
        let head = *src.first().ok_or_else(truncated)?;
        let (weights, used) = if head >= 128 {
            let n = usize::from(head) - 127;
            let bytes = src.get(1..1 + n.div_ceil(2)).ok_or_else(truncated)?;
            let w = (0..n)
                .map(|i| {
                    if i % 2 == 0 {
                        bytes[i / 2] >> 4
                    } else {
                        bytes[i / 2] & 15
                    }
                })
                .collect();
            (w, 1 + n.div_ceil(2))
        } else {
            let n = usize::from(head);
            if n == 0 {
                return Err(corrupt("Huffman tree description is empty"));
            }
            (decode_weights(src.get(1..1 + n).ok_or_else(truncated)?)?, 1 + n)
        };
        Ok((Huffman::build(weights)?, used))
    }

    fn build(mut weights: Vec<u8>) -> Result<Huffman, String> {
        if weights.iter().any(|w| u32::from(*w) > MAX_HUF_BITS) {
            return Err(corrupt("Huffman weight is too large"));
        }
        let sum: u32 = weights.iter().filter(|w| **w > 0).map(|w| 1u32 << (*w - 1)).sum();
        if sum == 0 {
            return Err(corrupt("Huffman tree has no symbols"));
        }
        let max_bits = 32 - sum.leading_zeros();
        if max_bits > MAX_HUF_BITS {
            return Err(corrupt("Huffman code is too long"));
        }
        let left = (1u32 << max_bits) - sum;
        if !left.is_power_of_two() {
            return Err(corrupt("Huffman weights do not fill the code space"));
        }
        weights.push((left.trailing_zeros() + 1) as u8);
        let mut entries = vec![(0u8, 0u8); 1usize << max_bits];
        let mut pos = 0usize;
        for w in 1..=max_bits as u8 {
            let width = (max_bits + 1 - u32::from(w)) as u8;
            let span = 1usize << (w - 1);
            for (sym, sw) in weights.iter().enumerate() {
                if *sw == w {
                    entries[pos..pos + span].fill((sym as u8, width));
                    pos += span;
                }
            }
        }
        Ok(Huffman { max_bits, entries })
    }

    fn stream(&self, data: &[u8], count: usize, out: &mut Vec<u8>) -> Result<(), String> {
        let mut st = Backward::new(data)?;
        for _ in 0..count {
            let (sym, nb) = *self
                .entries
                .get(st.peek(self.max_bits) as usize)
                .ok_or_else(|| corrupt("Huffman code is invalid"))?;
            st.consume(u32::from(nb));
            if st.over {
                return Err(truncated());
            }
            out.push(sym);
        }
        if st.remaining != 0 {
            return Err(corrupt("Huffman stream has unused bits"));
        }
        Ok(())
    }
}

// ---- blocks -----------------------------------------------------------------------------------

#[derive(Default)]
struct Frame {
    huffman: Option<Huffman>,
    ll: Option<Fse>,
    of: Option<Fse>,
    ml: Option<Fse>,
    rep: [usize; 3],
}

/// The literals section: the literal bytes and the number of block bytes the section occupied.
fn literals<'a>(frame: &mut Frame, src: &'a [u8]) -> Result<(Cow<'a, [u8]>, usize), String> {
    let b0 = *src.first().ok_or_else(truncated)?;
    let kind = b0 & 3;
    let fmt = (b0 >> 2) & 3;
    let header = |n: usize| -> Result<u64, String> {
        let bytes = src.get(..n).ok_or_else(truncated)?;
        Ok(le64(bytes))
    };
    if kind < 2 {
        let (regen, hdr) = match fmt {
            0 | 2 => (usize::from(b0 >> 3), 1),
            1 => ((header(2)? >> 4) as usize & 0xfff, 2),
            _ => ((header(3)? >> 4) as usize & 0xf_ffff, 3),
        };
        if regen > BLOCK_MAX {
            return Err(corrupt("literals are larger than a block"));
        }
        if kind == 0 {
            let raw = src.get(hdr..hdr + regen).ok_or_else(truncated)?;
            return Ok((Cow::Borrowed(raw), hdr + regen));
        }
        let byte = *src.get(hdr).ok_or_else(truncated)?;
        return Ok((Cow::Owned(vec![byte; regen]), hdr + 1));
    }
    let (hdr, bits) = [(3usize, 10u32), (3, 10), (4, 14), (5, 18)][fmt as usize];
    let v = header(hdr)? >> 4;
    let mask = (1u64 << bits) - 1;
    let regen = (v & mask) as usize;
    let csize = ((v >> bits) & mask) as usize;
    if regen > BLOCK_MAX {
        return Err(corrupt("literals are larger than a block"));
    }
    let body = src.get(hdr..hdr + csize).ok_or_else(truncated)?;
    let mut rest = body;
    if kind == 2 {
        let (table, used) = Huffman::read(body)?;
        frame.huffman = Some(table);
        rest = &body[used..];
    }
    let table = frame
        .huffman
        .as_ref()
        .ok_or_else(|| corrupt("treeless literals without a previous Huffman tree"))?;
    let mut out = Vec::with_capacity(regen);
    if fmt == 0 {
        table.stream(rest, regen, &mut out)?;
    } else {
        let jump = rest.get(..6).ok_or_else(truncated)?;
        let sizes = [
            usize::from(u16::from_le_bytes([jump[0], jump[1]])),
            usize::from(u16::from_le_bytes([jump[2], jump[3]])),
            usize::from(u16::from_le_bytes([jump[4], jump[5]])),
        ];
        let streams = &rest[6..];
        let first3: usize = sizes.iter().sum();
        let last = streams.len().checked_sub(first3).ok_or_else(truncated)?;
        let seg = regen.div_ceil(4);
        let counts = [
            seg,
            seg,
            seg,
            regen
                .checked_sub(3 * seg)
                .ok_or_else(|| corrupt("literals are too short"))?,
        ];
        let mut at = 0;
        for (i, count) in counts.iter().enumerate() {
            let len = if i < 3 { sizes[i] } else { last };
            table.stream(&streams[at..at + len], *count, &mut out)?;
            at += len;
        }
    }
    Ok((Cow::Owned(out), hdr + csize))
}

fn table_for(
    slot: &mut Option<Fse>,
    mode: u8,
    src: &[u8],
    pos: &mut usize,
    max_log: u32,
    max_symbol: usize,
    default: &[i16],
    default_log: u32,
) -> Result<(), String> {
    match mode {
        0 => *slot = Some(build_fse(default, default_log)?),
        1 => {
            let s = *src.get(*pos).ok_or_else(truncated)?;
            *pos += 1;
            if usize::from(s) > max_symbol {
                return Err(corrupt("RLE symbol is out of range"));
            }
            *slot = Some(rle_table(s));
        }
        2 => {
            let (t, used) = read_fse_table(src.get(*pos..).ok_or_else(truncated)?, max_log, max_symbol)?;
            *pos += used;
            *slot = Some(t);
        }
        _ => {
            if slot.is_none() {
                return Err(corrupt("sequence table is reused before it was defined"));
            }
        }
    }
    Ok(())
}

/// Decodes one compressed block, appending to `out`; matches may reach back to `frame_start`.
fn compressed_block(
    frame: &mut Frame,
    src: &[u8],
    out: &mut Vec<u8>,
    frame_start: usize,
    max_out: usize,
) -> Result<(), String> {
    let block_start = out.len();
    let (lits, used) = literals(frame, src)?;
    let mut pos = used;
    let b0 = *src.get(pos).ok_or_else(truncated)?;
    pos += 1;
    let nseq = match b0 {
        0 => 0usize,
        1..=127 => usize::from(b0),
        128..=254 => {
            let b1 = *src.get(pos).ok_or_else(truncated)?;
            pos += 1;
            ((usize::from(b0) - 128) << 8) + usize::from(b1)
        }
        _ => {
            let b = src.get(pos..pos + 2).ok_or_else(truncated)?;
            pos += 2;
            usize::from(b[0]) + (usize::from(b[1]) << 8) + 0x7f00
        }
    };
    if nseq == 0 {
        if out.len() + lits.len() > max_out {
            return Err(too_big());
        }
        out.extend_from_slice(&lits);
        return Ok(());
    }
    let modes = *src.get(pos).ok_or_else(truncated)?;
    pos += 1;
    if modes & 3 != 0 {
        return Err(corrupt("reserved bits in the sequence modes are set"));
    }
    table_for(&mut frame.ll, modes >> 6, src, &mut pos, 9, MAX_LL, &LL_DEFAULT, 6)?;
    table_for(
        &mut frame.of,
        (modes >> 4) & 3,
        src,
        &mut pos,
        8,
        MAX_OF,
        &OF_DEFAULT,
        5,
    )?;
    table_for(
        &mut frame.ml,
        (modes >> 2) & 3,
        src,
        &mut pos,
        9,
        MAX_ML,
        &ML_DEFAULT,
        6,
    )?;
    let (Some(ll), Some(of), Some(ml)) = (&frame.ll, &frame.of, &frame.ml) else {
        return Err(corrupt("sequence tables are missing"));
    };
    let mut st = Backward::new(src.get(pos..).ok_or_else(truncated)?)?;
    let mut s_ll = st.read(ll.log) as usize;
    let mut s_of = st.read(of.log) as usize;
    let mut s_ml = st.read(ml.log) as usize;
    let bad_state = || corrupt("FSE state is out of range");
    let mut lit_pos = 0usize;
    for i in 0..nseq {
        let cl = *ll.cells.get(s_ll).ok_or_else(bad_state)?;
        let co = *of.cells.get(s_of).ok_or_else(bad_state)?;
        let cm = *ml.cells.get(s_ml).ok_or_else(bad_state)?;
        let of_code = u32::from(co.symbol);
        let of_value = (1u64 << of_code) + u64::from(st.read(of_code));
        let ml_code = usize::from(cm.symbol);
        let match_len = (ML_BASE[ml_code] + st.read(u32::from(ML_BITS[ml_code]))) as usize;
        let ll_code = usize::from(cl.symbol);
        let lit_len = (LL_BASE[ll_code] + st.read(u32::from(LL_BITS[ll_code]))) as usize;

        let offset = if of_value > 3 {
            let o = (of_value - 3) as usize;
            frame.rep = [o, frame.rep[0], frame.rep[1]];
            o
        } else {
            let idx = of_value as usize - 1 + usize::from(lit_len == 0);
            let o = if idx == 3 {
                frame.rep[0].wrapping_sub(1)
            } else {
                frame.rep[idx]
            };
            if o == 0 {
                return Err(corrupt("repeat offset is zero"));
            }
            if idx >= 1 {
                if idx >= 2 {
                    frame.rep[2] = frame.rep[1];
                }
                frame.rep[1] = frame.rep[0];
                frame.rep[0] = o;
            }
            o
        };

        let lit_end = lit_pos
            .checked_add(lit_len)
            .filter(|e| *e <= lits.len())
            .ok_or_else(|| corrupt("sequence uses more literals than the block has"))?;
        if out.len() + lit_len + match_len > max_out || out.len() + lit_len + match_len - block_start > BLOCK_MAX {
            return Err(too_big());
        }
        out.extend_from_slice(&lits[lit_pos..lit_end]);
        lit_pos = lit_end;
        if offset > out.len() - frame_start {
            return Err(corrupt("match points before the start of the frame"));
        }
        if offset >= match_len {
            let from = out.len() - offset;
            out.extend_from_within(from..from + match_len);
        } else {
            for _ in 0..match_len {
                out.push(out[out.len() - offset]);
            }
        }
        if i + 1 < nseq {
            s_ll = usize::from(cl.base) + st.read(u32::from(cl.nb)) as usize;
            s_ml = usize::from(cm.base) + st.read(u32::from(cm.nb)) as usize;
            s_of = usize::from(co.base) + st.read(u32::from(co.nb)) as usize;
        }
    }
    if st.over || st.remaining != 0 {
        return Err(corrupt("sequence bit stream was not used exactly"));
    }
    let tail = &lits[lit_pos..];
    if out.len() + tail.len() > max_out || out.len() + tail.len() - block_start > BLOCK_MAX {
        return Err(too_big());
    }
    out.extend_from_slice(tail);
    Ok(())
}

// ---- frames -----------------------------------------------------------------------------------

fn u32_at(src: &[u8], pos: usize) -> Result<u32, String> {
    let b = src.get(pos..pos + 4).ok_or_else(truncated)?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Decodes the frame whose header starts at `pos` (just after the magic); returns the position after the frame.
fn decode_frame(src: &[u8], mut pos: usize, out: &mut Vec<u8>, max_out: usize) -> Result<usize, String> {
    let fhd = *src.get(pos).ok_or_else(truncated)?;
    pos += 1;
    if fhd & 0x08 != 0 {
        return Err(corrupt("reserved frame header bit is set"));
    }
    let single_segment = fhd & 0x20 != 0;
    let checksum = fhd & 0x04 != 0;
    if !single_segment {
        pos += 1; // window descriptor: matches are checked against the output itself
    }
    let did_len = [0usize, 1, 2, 4][(fhd & 3) as usize];
    let dict_id = src
        .get(pos..pos + did_len)
        .ok_or_else(truncated)?
        .iter()
        .rev()
        .fold(0u32, |a, b| (a << 8) | u32::from(*b));
    pos += did_len;
    if dict_id != 0 {
        return Err("zstd frames that need a dictionary are not supported".to_string());
    }
    let fcs_len = match fhd >> 6 {
        0 => usize::from(single_segment),
        1 => 2,
        2 => 4,
        _ => 8,
    };
    let fcs_bytes = src.get(pos..pos + fcs_len).ok_or_else(truncated)?;
    let mut declared = le64(fcs_bytes);
    if fhd >> 6 == 1 {
        declared += 256;
    }
    let has_size = fcs_len > 0;
    pos += fcs_len;
    let frame_start = out.len();
    if has_size && declared > max_out.saturating_sub(frame_start) as u64 {
        return Err(too_big());
    }
    let mut frame = Frame {
        rep: [1, 4, 8],
        ..Frame::default()
    };
    loop {
        let b = src.get(pos..pos + 3).ok_or_else(truncated)?;
        let head = u32::from(b[0]) | (u32::from(b[1]) << 8) | (u32::from(b[2]) << 16);
        pos += 3;
        let last = head & 1 == 1;
        let size = (head >> 3) as usize;
        match (head >> 1) & 3 {
            0 => {
                if size > BLOCK_MAX {
                    return Err(corrupt("block is larger than 128 KiB"));
                }
                let raw = src.get(pos..pos + size).ok_or_else(truncated)?;
                if out.len() + size > max_out {
                    return Err(too_big());
                }
                out.extend_from_slice(raw);
                pos += size;
            }
            1 => {
                if size > BLOCK_MAX {
                    return Err(corrupt("block is larger than 128 KiB"));
                }
                let byte = *src.get(pos).ok_or_else(truncated)?;
                if out.len() + size > max_out {
                    return Err(too_big());
                }
                out.resize(out.len() + size, byte);
                pos += 1;
            }
            2 => {
                if size > BLOCK_MAX {
                    return Err(corrupt("block is larger than 128 KiB"));
                }
                let body = src.get(pos..pos + size).ok_or_else(truncated)?;
                compressed_block(&mut frame, body, out, frame_start, max_out)?;
                pos += size;
            }
            _ => return Err(corrupt("block has a reserved type")),
        }
        if last {
            break;
        }
    }
    if has_size && declared != (out.len() - frame_start) as u64 {
        return Err(corrupt("frame is not the size it declares"));
    }
    if checksum {
        let expect = u32_at(src, pos)?;
        pos += 4;
        if xxh64(&out[frame_start..]) as u32 != expect {
            return Err(corrupt("content checksum does not match"));
        }
    }
    Ok(pos)
}

/// All the frames in `src`, concatenated. `max_out` is the largest total size accepted.
pub fn decompress(src: &[u8], max_out: usize) -> Result<Vec<u8>, String> {
    if src.is_empty() {
        return Err("zstd data is empty".to_string());
    }
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < src.len() {
        let magic = u32_at(src, pos)?;
        if magic & SKIPPABLE_MASK == SKIPPABLE {
            let size = u32_at(src, pos + 4)? as usize;
            pos = (pos + 8)
                .checked_add(size)
                .filter(|e| *e <= src.len())
                .ok_or_else(truncated)?;
        } else if magic == MAGIC {
            pos = decode_frame(src, pos + 4, &mut out, max_out)?;
        } else {
            return Err("not a zstd frame".to_string());
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw_frame(data: &[u8]) -> Vec<u8> {
        let mut f = vec![0x28, 0xb5, 0x2f, 0xfd, 0x20, data.len() as u8];
        let h = ((data.len() as u32) << 3) | 1;
        f.extend_from_slice(&h.to_le_bytes()[..3]);
        f.extend_from_slice(data);
        f
    }

    #[test]
    fn checksum_function_matches_the_reference() {
        assert_eq!(xxh64(b""), 0xEF46_DB37_51D8_E999);
        assert_eq!(xxh64(b"abc"), 0x44BC_2CF5_AD77_0999);
    }

    #[test]
    fn default_tables_are_complete() {
        for (t, log) in [(&LL_DEFAULT[..], 6), (&ML_DEFAULT[..], 6), (&OF_DEFAULT[..], 5)] {
            assert!(build_fse(t, log).is_ok());
        }
    }

    #[test]
    fn raw_rle_and_skippable_frames() {
        assert_eq!(decompress(&raw_frame(b"hello"), 5).unwrap(), b"hello");
        assert!(decompress(&raw_frame(b"hello"), 4).unwrap_err().contains("larger"));
        // RLE block: ten 'x'
        let rle = [0x28, 0xb5, 0x2f, 0xfd, 0x20, 10, 0x53, 0, 0, b'x'];
        assert_eq!(decompress(&rle, 10).unwrap(), b"xxxxxxxxxx");
        // a skippable frame (4 payload bytes), a raw frame, then another raw frame
        let mut s = vec![0x50, 0x2a, 0x4d, 0x18, 4, 0, 0, 0, 1, 2, 3, 4];
        s.extend(raw_frame(b"ab"));
        s.extend(raw_frame(b"cd"));
        assert_eq!(decompress(&s, 4).unwrap(), b"abcd");
        assert_eq!(decompress(&s[..12], 4).unwrap(), b""); // only the skippable frame
    }

    /// The text `ZSTD_TEXT` decodes to (the vectors come from the `zstandard` Python package).
    fn text() -> Vec<u8> {
        (0..60)
            .flat_map(|i| format!("word{}-{} ", i * i % 17, i % 5).into_bytes())
            .collect()
    }

    // zstandard level 19 with a content checksum: FSE-coded sequences
    const ZSTD_TEXT: [u8; 138] = [
        0x28, 0xb5, 0x2f, 0xfd, 0x64, 0xf5, 0x00, 0xe5, 0x03, 0x00, 0x82, 0x04, 0x0c, 0x0c, 0xd0, 0x3d, 0xdd, 0xa8,
        0x20, 0x97, 0x24, 0x45, 0xf2, 0x83, 0xc0, 0xe0, 0xf6, 0xb9, 0xac, 0xcb, 0xf3, 0xd0, 0xe8, 0xf6, 0xb9, 0xac,
        0xcb, 0xf3, 0xd0, 0xe8, 0x64, 0x73, 0x59, 0x97, 0xca, 0x43, 0x3b, 0xd1, 0xed, 0x83, 0x15, 0x77, 0x8a, 0x9c,
        0xa8, 0xc7, 0x41, 0x42, 0x94, 0xb7, 0x03, 0x31, 0xa8, 0x10, 0xc8, 0x9d, 0x39, 0xd0, 0x2a, 0x90, 0x20, 0xe9,
        0x01, 0x10, 0x10, 0x24, 0x78, 0x17, 0x95, 0x2e, 0x06, 0xa4, 0x71, 0xaf, 0x3e, 0xbf, 0x8a, 0x15, 0xfc, 0x8b,
        0x76, 0xf3, 0xc6, 0x27, 0x4a, 0xda, 0x3a, 0x56, 0xa3, 0x59, 0xc1, 0x8a, 0xff, 0x9d, 0xdc, 0xf9, 0x46, 0x59,
        0xc6, 0xe2, 0x7f, 0x57, 0x8b, 0x4b, 0x9c, 0x03, 0x7c, 0x2d, 0x57, 0x8f, 0xad, 0x4b, 0xb7, 0x0a, 0x1b, 0x7b,
        0xe4, 0x44, 0x97, 0x17, 0x77, 0x07, 0x39, 0x05, 0x5c, 0xe1, 0x36, 0x90,
    ];
    // zstandard level 3 over b"a" * 1000: a compressed block with an RLE literals section and one sequence
    const ZSTD_RLE: [u8; 19] = [
        0x28, 0xb5, 0x2f, 0xfd, 0x60, 0xe8, 0x02, 0x4d, 0x00, 0x00, 0x10, 0x61, 0x61, 0x01, 0x00, 0xe3, 0x2b, 0x80,
        0x05,
    ];
    // zstandard level 3 over b"abc" * 100000: three blocks (two of them 128 KiB)
    const ZSTD_MULTI_BLOCK: [u8; 47] = [
        0x28, 0xb5, 0x2f, 0xfd, 0xa0, 0xe0, 0x93, 0x04, 0x00, 0x5c, 0x00, 0x00, 0x18, 0x61, 0x62, 0x63, 0x01, 0x00,
        0xfa, 0xff, 0xe6, 0x6e, 0x08, 0x4c, 0x00, 0x00, 0x08, 0x63, 0x01, 0x00, 0xfc, 0xff, 0x39, 0x10, 0x02, 0x4d,
        0x00, 0x00, 0x08, 0x62, 0x01, 0x00, 0xdc, 0x13, 0x1d, 0x08, 0x01,
    ];

    #[test]
    fn real_frames_with_sequences_rle_and_several_blocks() {
        assert_eq!(decompress(&ZSTD_TEXT, 501).unwrap(), text());
        assert!(decompress(&ZSTD_TEXT, 500).unwrap_err().contains("larger"));
        assert_eq!(decompress(&ZSTD_RLE, 1000).unwrap(), vec![b'a'; 1000]);
        let big = decompress(&ZSTD_MULTI_BLOCK, 300_000).unwrap();
        assert_eq!(big, b"abc".repeat(100_000));
        // the declared content size alone is enough to refuse a frame that is too large
        assert!(decompress(&ZSTD_MULTI_BLOCK, 299_999).unwrap_err().contains("larger"));
        let two = [ZSTD_RLE.to_vec(), ZSTD_RLE.to_vec()].concat();
        assert_eq!(decompress(&two, 2000).unwrap().len(), 2000);
    }

    #[test]
    fn a_wrong_checksum_or_content_is_detected() {
        let mut f = ZSTD_TEXT;
        let n = f.len();
        f[n - 1] ^= 0x40;
        assert!(decompress(&f, 501).unwrap_err().contains("checksum"));
        let mut f = ZSTD_TEXT;
        f[40] ^= 0x10;
        assert!(decompress(&f, 501).is_err());
    }

    #[test]
    fn every_truncation_of_a_real_frame_is_an_error() {
        for frame in [&ZSTD_TEXT[..], &ZSTD_RLE[..], &ZSTD_MULTI_BLOCK[..]] {
            for cut in 0..frame.len() {
                assert!(decompress(&frame[..cut], 300_000).is_err(), "cut at {cut}");
            }
        }
    }

    #[test]
    fn mutated_frames_never_panic_or_hang() {
        let mut seed = 0xC0FF_EE11u32;
        let mut next = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as usize
        };
        for base in [&ZSTD_TEXT[..], &ZSTD_RLE[..], &ZSTD_MULTI_BLOCK[..]] {
            for _ in 0..4000 {
                let mut m = base.to_vec();
                for _ in 0..1 + next() % 3 {
                    let i = next() % m.len();
                    m[i] = next() as u8;
                }
                if next() % 5 == 0 {
                    m.truncate(next() % m.len());
                }
                let _ = decompress(&m, 1 << 20);
            }
        }
    }

    #[test]
    fn empty_truncated_and_foreign_input_are_errors() {
        assert!(decompress(&[], 10).is_err());
        let f = raw_frame(b"hello");
        for cut in 0..f.len() {
            assert!(decompress(&f[..cut], 10).is_err(), "cut at {cut}");
        }
        assert!(decompress(b"PK\x03\x04 definitely not zstd", 10).is_err());
        let mut declared_big = raw_frame(b"hello");
        declared_big[5] = 200;
        assert!(decompress(&declared_big, 10).is_err());
        let mut dict = raw_frame(b"hello");
        dict[4] = 0x21; // dictionary id flag with a 1-byte id
        dict.insert(5, 7);
        assert!(decompress(&dict, 10).unwrap_err().contains("dictionary"));
    }
}
