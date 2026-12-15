//! DEFLATE (RFC 1951) decoder with the gzip (RFC 1952) and zlib (RFC 1950) wrappers, no external crates.
//!
//! Every entry point takes `max_out`: decoding stops with an error as soon as the output would exceed it, so a
//! small hostile stream cannot expand into memory. Truncated or corrupt input is an `Err`, never a panic.

const MAX_BITS: usize = 15;
const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145,
    8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13,
];
const CLEN_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

const fn crc_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

static CRC_TABLE: [u32; 256] = crc_table();

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |c, b| {
        CRC_TABLE[((c ^ u32::from(*b)) & 0xff) as usize] ^ (c >> 8)
    })
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in data.chunks(5552) {
        for x in chunk {
            a += u32::from(*x);
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

/// Bits come out least significant first; past the end of the input they read as zero and `over` is set.
struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    buf: u64,
    cnt: u32,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self {
        Bits {
            data,
            pos: 0,
            buf: 0,
            cnt: 0,
        }
    }

    fn refill(&mut self) {
        while self.cnt <= 56 {
            let Some(b) = self.data.get(self.pos) else { break };
            self.buf |= u64::from(*b) << self.cnt;
            self.cnt += 8;
            self.pos += 1;
        }
    }

    /// The next `n` (at most 32) bits without consuming them; missing bits read as zero.
    fn peek(&mut self, n: u32) -> u32 {
        if self.cnt < n {
            self.refill();
        }
        (self.buf & ((1u64 << n) - 1)) as u32
    }

    fn consume(&mut self, n: u32) -> Result<(), String> {
        if n > self.cnt {
            return Err("deflate data is truncated".to_string());
        }
        self.buf >>= n;
        self.cnt -= n;
        Ok(())
    }

    fn bits(&mut self, n: u32) -> Result<u32, String> {
        let v = self.peek(n);
        self.consume(n)?;
        Ok(v)
    }

    fn align_to_byte(&mut self) {
        let drop = self.cnt % 8;
        self.buf >>= drop;
        self.cnt -= drop;
    }

    /// Whole bytes not yet used, counting those still held in the bit buffer.
    fn bytes_used(&self) -> usize {
        self.pos - (self.cnt / 8) as usize
    }
}

/// A lookup table indexed by the next `max_len` input bits: entry = symbol << 4 | code length (0 = no such code).
struct Huffman {
    table: Vec<u16>,
    max_len: u32,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Result<Huffman, String> {
        let mut count = [0u32; MAX_BITS + 1];
        for l in lengths {
            *count.get_mut(*l as usize).ok_or("code length is too large")? += 1;
        }
        count[0] = 0;
        let max_len = (1..=MAX_BITS).rev().find(|l| count[*l] > 0).unwrap_or(1) as u32;
        let mut left = 1i64;
        for c in &count[1..] {
            left = (left << 1) - i64::from(*c);
            if left < 0 {
                return Err("deflate Huffman code is over-subscribed".to_string());
            }
        }
        let mut next = [0u32; MAX_BITS + 2];
        let mut code = 0u32;
        for l in 1..=MAX_BITS {
            code = (code + count[l - 1]) << 1;
            next[l] = code;
        }
        let mut table = vec![0u16; 1usize << max_len];
        for (sym, l) in lengths.iter().enumerate() {
            let l = u32::from(*l);
            if l == 0 {
                continue;
            }
            let c = next[l as usize];
            next[l as usize] += 1;
            let reversed = (c.reverse_bits() >> (32 - l)) as usize;
            let entry = ((sym as u16) << 4) | l as u16;
            let mut i = reversed;
            while i < table.len() {
                table[i] = entry;
                i += 1usize << l;
            }
        }
        Ok(Huffman { table, max_len })
    }

    fn decode(&self, bits: &mut Bits) -> Result<usize, String> {
        let entry = self.table[bits.peek(self.max_len) as usize & (self.table.len() - 1)];
        let len = u32::from(entry & 15);
        if len == 0 {
            return Err("deflate data has an invalid Huffman code".to_string());
        }
        bits.consume(len)?;
        Ok((entry >> 4) as usize)
    }
}

fn fixed_tables() -> Result<(Huffman, Huffman), String> {
    let mut l = [8u8; 288];
    l[144..256].fill(9);
    l[256..280].fill(7);
    Ok((Huffman::new(&l)?, Huffman::new(&[5u8; 30])?))
}

fn dynamic_tables(bits: &mut Bits) -> Result<(Huffman, Huffman), String> {
    let hlit = bits.bits(5)? as usize + 257;
    let hdist = bits.bits(5)? as usize + 1;
    let hclen = bits.bits(4)? as usize + 4;
    if hlit > 286 || hdist > 30 {
        return Err("deflate block declares too many codes".to_string());
    }
    let mut clens = [0u8; 19];
    for i in 0..hclen {
        clens[CLEN_ORDER[i]] = bits.bits(3)? as u8;
    }
    let clen_code = Huffman::new(&clens)?;
    let mut lengths = vec![0u8; hlit + hdist];
    let mut i = 0;
    while i < lengths.len() {
        let sym = clen_code.decode(bits)?;
        let (value, repeat) = match sym {
            0..=15 => (sym as u8, 1),
            16 => {
                let prev = *lengths
                    .get(i.wrapping_sub(1))
                    .ok_or("deflate repeat code has nothing to repeat")?;
                (prev, 3 + bits.bits(2)? as usize)
            }
            17 => (0, 3 + bits.bits(3)? as usize),
            _ => (0, 11 + bits.bits(7)? as usize),
        };
        if i + repeat > lengths.len() {
            return Err("deflate code lengths overrun the block".to_string());
        }
        lengths[i..i + repeat].fill(value);
        i += repeat;
    }
    if lengths[256] == 0 {
        return Err("deflate block has no end-of-block code".to_string());
    }
    Ok((Huffman::new(&lengths[..hlit])?, Huffman::new(&lengths[hlit..])?))
}

fn inflate_block(
    bits: &mut Bits,
    lit: &Huffman,
    dist: &Huffman,
    out: &mut Vec<u8>,
    start: usize,
    max_out: usize,
) -> Result<(), String> {
    loop {
        let sym = lit.decode(bits)?;
        if sym < 256 {
            if out.len() >= max_out {
                return Err("deflate data is larger than expected".to_string());
            }
            out.push(sym as u8);
        } else if sym == 256 {
            return Ok(());
        } else {
            let li = sym - 257;
            let (Some(base), Some(extra)) = (LEN_BASE.get(li), LEN_EXTRA.get(li)) else {
                return Err("deflate data has an invalid length code".to_string());
            };
            let len = usize::from(*base) + bits.bits(u32::from(*extra))? as usize;
            let ds = dist.decode(bits)?;
            let (Some(dbase), Some(dextra)) = (DIST_BASE.get(ds), DIST_EXTRA.get(ds)) else {
                return Err("deflate data has an invalid distance code".to_string());
            };
            let d = usize::from(*dbase) + bits.bits(u32::from(*dextra))? as usize;
            if d > out.len() - start {
                return Err("deflate copy points before the start".to_string());
            }
            if out.len() + len > max_out {
                return Err("deflate data is larger than expected".to_string());
            }
            if d >= len {
                let from = out.len() - d;
                out.extend_from_within(from..from + len);
            } else {
                for _ in 0..len {
                    out.push(out[out.len() - d]);
                }
            }
        }
    }
}

/// Raw DEFLATE: the decoded bytes and how many input bytes the stream used.
pub fn inflate(data: &[u8], max_out: usize) -> Result<(Vec<u8>, usize), String> {
    let mut out = Vec::new();
    let used = inflate_into(data, max_out, &mut out)?;
    Ok((out, used))
}

/// Appends to `out`; `max_out` limits the bytes this stream adds.
fn inflate_into(data: &[u8], max_out: usize, out: &mut Vec<u8>) -> Result<usize, String> {
    let start = out.len();
    let limit = start.saturating_add(max_out);
    let mut bits = Bits::new(data);
    loop {
        let last = bits.bits(1)? == 1;
        match bits.bits(2)? {
            0 => {
                bits.align_to_byte();
                let len = bits.bits(16)? as usize;
                let nlen = bits.bits(16)? as usize;
                if len != !nlen & 0xffff {
                    return Err("deflate stored block has a bad length".to_string());
                }
                if out.len() + len > limit {
                    return Err("deflate data is larger than expected".to_string());
                }
                for _ in 0..len {
                    out.push(bits.bits(8)? as u8);
                }
            }
            1 => {
                let (lit, dist) = fixed_tables()?;
                inflate_block(&mut bits, &lit, &dist, out, start, limit)?;
            }
            2 => {
                let (lit, dist) = dynamic_tables(&mut bits)?;
                inflate_block(&mut bits, &lit, &dist, out, start, limit)?;
            }
            _ => return Err("deflate block has a reserved type".to_string()),
        }
        if last {
            bits.align_to_byte();
            return Ok(bits.bytes_used());
        }
    }
}

/// A zlib stream (RFC 1950): 2-byte header, DEFLATE data, Adler-32.
pub fn zlib_decompress(data: &[u8], max_out: usize) -> Result<Vec<u8>, String> {
    if data.len() < 6 || data[0] & 0x0f != 8 || (u32::from(data[0]) * 256 + u32::from(data[1])) % 31 != 0 {
        return Err("not a zlib stream".to_string());
    }
    if data[1] & 0x20 != 0 {
        return Err("zlib streams with a preset dictionary are not supported".to_string());
    }
    let (out, used) = inflate(&data[2..], max_out)?;
    let tail = data.get(2 + used..2 + used + 4).ok_or("zlib checksum is missing")?;
    if u32::from_be_bytes([tail[0], tail[1], tail[2], tail[3]]) != adler32(&out) {
        return Err("zlib checksum does not match".to_string());
    }
    Ok(out)
}

/// One or more concatenated gzip members (RFC 1952), CRC-32 and length checked.
pub fn gunzip(data: &[u8], max_out: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < data.len() {
        let rest = &data[pos..];
        if rest.len() < 18 || rest[0] != 0x1f || rest[1] != 0x8b || rest[2] != 8 {
            return Err("not a gzip stream".to_string());
        }
        let flags = rest[3];
        let mut p = 10;
        let skip_to = |p: usize, n: usize| -> Result<usize, String> {
            p.checked_add(n)
                .filter(|e| *e <= rest.len())
                .ok_or_else(|| "gzip header is truncated".to_string())
        };
        if flags & 4 != 0 {
            let xlen = usize::from(*rest.get(p).ok_or("gzip header is truncated")?)
                | usize::from(*rest.get(p + 1).ok_or("gzip header is truncated")?) << 8;
            p = skip_to(p + 2, xlen)?;
        }
        for flag in [8u8, 16] {
            if flags & flag != 0 {
                let end = rest
                    .get(p..)
                    .and_then(|s| s.iter().position(|b| *b == 0))
                    .ok_or("gzip header is truncated")?;
                p += end + 1;
            }
        }
        if flags & 2 != 0 {
            p = skip_to(p, 2)?;
        }
        let member_start = out.len();
        let used = inflate_into(
            rest.get(p..).ok_or("gzip header is truncated")?,
            max_out.saturating_sub(out.len()),
            &mut out,
        )?;
        let trailer = rest.get(p + used..p + used + 8).ok_or("gzip trailer is missing")?;
        let member = &out[member_start..];
        let crc = u32::from_le_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
        let isize = u32::from_le_bytes([trailer[4], trailer[5], trailer[6], trailer[7]]);
        if crc != crc32(member) || isize != member.len() as u32 {
            return Err("gzip checksum does not match".to_string());
        }
        pos += p + used + 8;
    }
    if pos == 0 {
        return Err("gzip stream is empty".to_string());
    }
    Ok(out)
}

/// What Parquet's GZIP codec holds: gzip normally, but zlib-wrapped and bare DEFLATE data are accepted too.
pub fn decompress_auto(data: &[u8], max_out: usize) -> Result<Vec<u8>, String> {
    if data.starts_with(&[0x1f, 0x8b]) {
        gunzip(data, max_out)
    } else if data.len() >= 2 && data[0] & 0x0f == 8 && (u32::from(data[0]) * 256 + u32::from(data[1])) % 31 == 0 {
        zlib_decompress(data, max_out)
    } else {
        inflate(data, max_out).map(|(out, _)| out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text every vector below decodes to (the vectors come from Python's zlib / gzip).
    fn text() -> Vec<u8> {
        (0..60)
            .flat_map(|i| format!("word{}-{} ", i * i % 17, i % 5).into_bytes())
            .collect()
    }

    // zlib.compress(text, 9): one dynamic-Huffman block
    const ZLIB_TEXT: [u8; 140] = [
        0x78, 0xda, 0x65, 0xd1, 0x41, 0x0e, 0xc3, 0x30, 0x08, 0x04, 0xc0, 0xaf, 0xf4, 0x03, 0x48, 0x18, 0x30, 0x32,
        0xff, 0xe9, 0xbd, 0x52, 0x2f, 0xf9, 0x7e, 0x23, 0x77, 0x37, 0x4a, 0xe9, 0x09, 0xcb, 0x19, 0xb1, 0x86, 0x1c,
        0xaf, 0xf7, 0x53, 0x45, 0x1f, 0xc7, 0x59, 0x87, 0x8c, 0x5d, 0x43, 0x6c, 0xd7, 0x12, 0xff, 0xde, 0xa7, 0xc4,
        0x3e, 0x2c, 0x40, 0x03, 0x1c, 0x13, 0x72, 0x38, 0xa9, 0x83, 0x9e, 0x9f, 0x7e, 0xed, 0x22, 0x4d, 0xd0, 0x82,
        0x8c, 0x96, 0xae, 0x84, 0x70, 0x01, 0x57, 0x74, 0xd9, 0x3a, 0x1a, 0xb3, 0x27, 0xb3, 0x9d, 0xd4, 0xfb, 0x43,
        0x69, 0x17, 0x69, 0x82, 0x56, 0x9b, 0x9d, 0xe9, 0x4a, 0x08, 0x17, 0x70, 0xd5, 0xc7, 0x61, 0x47, 0x63, 0xf6,
        0x64, 0xb6, 0xff, 0x2d, 0x69, 0x36, 0xbb, 0x48, 0xb3, 0x6d, 0x3e, 0x5a, 0xba, 0x12, 0xc2, 0x45, 0xdb, 0xe5,
        0x35, 0x0e, 0x3b, 0x1a, 0xb3, 0xe7, 0xfd, 0x07, 0x7d, 0x00, 0xd6, 0xb0, 0x96, 0x24,
    ];
    // zlib.compressobj(9, DEFLATED, -15, 9, Z_FIXED) over the first 80 bytes: one fixed-Huffman block
    const FIXED_80: [u8; 45] = [
        0x2b, 0xcf, 0x2f, 0x4a, 0x31, 0xd0, 0x35, 0x50, 0x28, 0x07, 0xd2, 0x86, 0xba, 0x86, 0x60, 0xda, 0x44, 0xd7,
        0x08, 0x4c, 0x5b, 0xea, 0x1a, 0x43, 0xc4, 0xcd, 0x74, 0x4d, 0xc0, 0x0c, 0x0b, 0xa8, 0x42, 0x23, 0xa8, 0x42,
        0x43, 0x53, 0xa8, 0x4a, 0x43, 0x63, 0x98, 0x52, 0x00,
    ];

    fn gzip_text() -> Vec<u8> {
        // gzip.compress(text, 9, mtime=0): the same DEFLATE data as ZLIB_TEXT in a gzip wrapper
        let mut g = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 2, 0x0a];
        g.extend_from_slice(&ZLIB_TEXT[2..ZLIB_TEXT.len() - 4]);
        g.extend_from_slice(&crc32(&text()).to_le_bytes());
        g.extend_from_slice(&(text().len() as u32).to_le_bytes());
        g
    }

    #[test]
    fn crc_and_adler_known_values() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }

    #[test]
    fn stored_fixed_and_dynamic_blocks() {
        // stored: BFINAL=1 BTYPE=00, LEN=3, NLEN=!3, "abc"
        let stored = [0x01, 3, 0, 0xfc, 0xff, b'a', b'b', b'c'];
        let (out, used) = inflate(&stored, 10).unwrap();
        assert_eq!((out.as_slice(), used), (b"abc".as_slice(), 8));
        // fixed Huffman for "a" then end of block
        assert_eq!(inflate(&[0x4b, 0x04, 0x00], 10).unwrap().0, b"a");
        assert_eq!(inflate(&[0x03, 0x00], 10).unwrap().0, b"");
        let (out, used) = inflate(&FIXED_80, 1000).unwrap();
        assert_eq!((out, used), (text()[..80].to_vec(), FIXED_80.len()));
        let (out, used) = inflate(&ZLIB_TEXT[2..], 1000).unwrap();
        assert_eq!((out, used), (text(), ZLIB_TEXT.len() - 6));
    }

    #[test]
    fn zlib_and_the_size_cap() {
        assert_eq!(zlib_decompress(&ZLIB_TEXT, 501).unwrap(), text());
        assert!(zlib_decompress(&ZLIB_TEXT, 500).unwrap_err().contains("larger"));
        assert!(inflate(&FIXED_80, 79).unwrap_err().contains("larger"));
        let mut bad = ZLIB_TEXT;
        bad[139] ^= 1;
        assert!(zlib_decompress(&bad, 501).unwrap_err().contains("checksum"));
        // a stored block that claims more than the cap
        assert!(zlib_decompress(&[0x78, 0x01, 0x01, 5, 0, 0xfa, 0xff, 1, 2, 3, 4, 5, 0, 0, 0, 0], 4).is_err());
    }

    #[test]
    fn gzip_members_and_headers() {
        let g = gzip_text();
        assert_eq!(gunzip(&g, 501).unwrap(), text());
        assert_eq!(decompress_auto(&g, 501).unwrap(), text());
        assert_eq!(decompress_auto(&ZLIB_TEXT, 501).unwrap(), text());
        assert_eq!(decompress_auto(&ZLIB_TEXT[2..], 501).unwrap(), text());
        let two = [g.clone(), g.clone()].concat();
        assert_eq!(gunzip(&two, 1002).unwrap().len(), 1002);
        assert!(gunzip(&two, 1001).is_err());
        let mut named = g.clone();
        named[3] = 8; // FNAME: a zero-terminated name follows the fixed header
        let _ = named.splice(10..10, *b"x.txt\0");
        assert_eq!(gunzip(&named, 501).unwrap(), text());
        let mut bad_crc = g.clone();
        let n = bad_crc.len();
        bad_crc[n - 8] ^= 1;
        assert!(gunzip(&bad_crc, 501).unwrap_err().contains("checksum"));
        assert!(gunzip(&[], 4).is_err());
        assert!(gunzip(b"not gzip at all, really", 4).is_err());
    }

    #[test]
    fn every_truncation_is_an_error() {
        for stream in [gzip_text(), ZLIB_TEXT.to_vec(), FIXED_80.to_vec()] {
            for cut in 0..stream.len() - 1 {
                assert!(decompress_auto(&stream[..cut], 1000).is_err(), "cut at {cut}");
            }
        }
    }

    #[test]
    fn bad_streams_are_errors() {
        assert!(inflate(&[], 10).is_err());
        assert!(inflate(&[0x07], 10).is_err()); // reserved block type
        assert!(inflate(&[0x01, 3, 0, 0, 0], 10).is_err()); // stored length check fails
        assert!(inflate(&[0x4b], 10).is_err()); // fixed block cut short
                                                // a fixed block whose first symbol is a copy from before the start
        assert!(inflate(&[0x03, 0x02], 10).is_err());
    }

    #[test]
    fn mutated_streams_never_panic_or_hang() {
        let mut seed = 0x1234_5678u32;
        let mut next = move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as usize
        };
        for base in [ZLIB_TEXT.to_vec(), gzip_text(), FIXED_80.to_vec()] {
            for _ in 0..3000 {
                let mut m = base.clone();
                for _ in 0..1 + next() % 3 {
                    let i = next() % m.len();
                    m[i] = next() as u8;
                }
                if next() % 4 == 0 {
                    m.truncate(next() % m.len());
                }
                let _ = decompress_auto(&m, 1 << 16);
                let _ = inflate(&m, 1 << 16);
            }
        }
    }
}
