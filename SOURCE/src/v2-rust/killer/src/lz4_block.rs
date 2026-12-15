//! LZ4 block decoder plus the two wrappers Parquet files carry (Hadoop framing and the LZ4 frame format).
//!
//! `max_out` caps the decoded size in every entry point; malformed input is an `Err`, never a panic.

/// A raw LZ4 block (Parquet's LZ4_RAW codec). Appends to `out`; `limit` is the largest `out.len()` allowed and
/// matches may not reach before `window_start`.
fn block_into(src: &[u8], out: &mut Vec<u8>, limit: usize, window_start: usize) -> Result<(), String> {
    let mut i = 0;
    let long_len = |i: &mut usize, mut n: usize| -> Result<usize, String> {
        if n == 15 {
            loop {
                let b = *src.get(*i).ok_or("lz4 data is truncated")?;
                *i += 1;
                n = n.checked_add(usize::from(b)).ok_or("lz4 length overflows")?;
                if b != 255 {
                    break;
                }
            }
        }
        Ok(n)
    };
    while i < src.len() {
        let token = src[i];
        i += 1;
        let lit = long_len(&mut i, usize::from(token >> 4))?;
        let lits = i
            .checked_add(lit)
            .and_then(|e| src.get(i..e))
            .ok_or("lz4 literals run past the data")?;
        if out.len() + lit > limit {
            return Err("lz4 data is larger than expected".to_string());
        }
        out.extend_from_slice(lits);
        i += lit;
        if i == src.len() {
            return Ok(()); // the last sequence has literals only
        }
        let off = src.get(i..i + 2).ok_or("lz4 data is truncated")?;
        let off = usize::from(u16::from_le_bytes([off[0], off[1]]));
        i += 2;
        let len = long_len(&mut i, usize::from(token & 15))? + 4;
        if off == 0 || off > out.len() - window_start {
            return Err("lz4 copy points before the start".to_string());
        }
        if out.len() + len > limit {
            return Err("lz4 data is larger than expected".to_string());
        }
        if off >= len {
            let from = out.len() - off;
            out.extend_from_within(from..from + len);
        } else {
            for _ in 0..len {
                out.push(out[out.len() - off]);
            }
        }
    }
    Ok(())
}

/// A raw LZ4 block.
pub fn block(src: &[u8], max_out: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    block_into(src, &mut out, max_out, 0)?;
    Ok(out)
}

fn be32(b: &[u8]) -> Option<usize> {
    let a = b.get(..4)?;
    Some(u32::from_be_bytes([a[0], a[1], a[2], a[3]]) as usize)
}

/// Hadoop's framing: `[decompressed size][compressed size][block]` groups, sizes big-endian.
fn hadoop(src: &[u8], max_out: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < src.len() {
        let total = be32(&src[i..]).ok_or("lz4 frame is truncated")?;
        i += 4;
        let chunk_start = out.len();
        if total > max_out.saturating_sub(chunk_start) {
            return Err("lz4 data is larger than expected".to_string());
        }
        while out.len() - chunk_start < total {
            let clen = be32(src.get(i..).unwrap_or(&[])).ok_or("lz4 frame is truncated")?;
            i += 4;
            let blk = i
                .checked_add(clen)
                .and_then(|e| src.get(i..e))
                .ok_or("lz4 block runs past the data")?;
            block_into(blk, &mut out, chunk_start + total, chunk_start)?;
            i += clen;
        }
        if out.len() - chunk_start != total {
            return Err("lz4 chunk has the wrong size".to_string());
        }
    }
    Ok(out)
}

/// The LZ4 frame format (magic `04 22 4D 18`); checksums are not verified.
fn frame(src: &[u8], max_out: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < src.len() {
        let head = src.get(i..i + 7).ok_or("lz4 frame is truncated")?;
        if head[..4] != [0x04, 0x22, 0x4d, 0x18] {
            return Err("not an lz4 frame".to_string());
        }
        let (flg, _bd) = (head[4], head[5]);
        if flg >> 6 != 1 {
            return Err("unsupported lz4 frame version".to_string());
        }
        let block_checksum = flg & 0x10 != 0;
        let content_size = flg & 0x08 != 0;
        let content_checksum = flg & 0x04 != 0;
        if flg & 1 != 0 {
            return Err("lz4 frames with a dictionary are not supported".to_string());
        }
        let frame_start = out.len();
        i += 4 + 2 + if content_size { 8 } else { 0 } + 1;
        loop {
            let size = src.get(i..i + 4).ok_or("lz4 frame is truncated")?;
            let size = u32::from_le_bytes([size[0], size[1], size[2], size[3]]);
            i += 4;
            if size == 0 {
                break;
            }
            let stored = size & 0x8000_0000 != 0;
            let n = (size & 0x7fff_ffff) as usize;
            let blk = i
                .checked_add(n)
                .and_then(|e| src.get(i..e))
                .ok_or("lz4 block runs past the data")?;
            i += n;
            if stored {
                if out.len() + n > max_out {
                    return Err("lz4 data is larger than expected".to_string());
                }
                out.extend_from_slice(blk);
            } else {
                block_into(blk, &mut out, max_out, frame_start)?;
            }
            if block_checksum {
                i += 4;
            }
        }
        if content_checksum {
            i += 4;
        }
        if i > src.len() {
            return Err("lz4 frame is truncated".to_string());
        }
    }
    Ok(out)
}

/// Parquet's deprecated LZ4 codec (id 5): Hadoop framing, the LZ4 frame format or a bare block, in that order.
pub fn legacy(src: &[u8], expected: usize) -> Result<Vec<u8>, String> {
    if src.starts_with(&[0x04, 0x22, 0x4d, 0x18]) {
        return frame(src, expected);
    }
    if let Ok(out) = hadoop(src, expected) {
        if out.len() == expected {
            return Ok(out);
        }
    }
    block(src, expected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_and_overlapping_matches() {
        // token 0x50: 5 literals "hello"; then a final literals-only sequence is not needed (ends after literals)
        assert_eq!(block(&[0x50, b'h', b'e', b'l', b'l', b'o'], 5).unwrap(), b"hello");
        // "ab" then a 6-byte match at offset 2 (overlapping): token (2<<4)|(6-4)
        let s = [0x22, b'a', b'b', 2, 0, 0x10, b'!'];
        assert_eq!(block(&s, 9).unwrap(), b"abababab!");
        assert!(block(&s, 8).is_err());
        assert_eq!(block(&[], 4).unwrap(), b"");
    }

    #[test]
    fn long_lengths_use_extension_bytes() {
        // 15 + 255 + 3 = 273 literals
        let mut s = vec![0xf0, 255, 3];
        s.extend(std::iter::repeat_n(7u8, 273));
        assert_eq!(block(&s, 273).unwrap(), vec![7u8; 273]);
    }

    #[test]
    fn bad_blocks_are_errors() {
        assert!(block(&[0x50, b'h'], 9).is_err()); // literals cut short
        assert!(block(&[0x11, b'a', 5, 0], 9).is_err()); // offset before the start
        assert!(block(&[0x11, b'a', 0, 0], 9).is_err()); // zero offset
        assert!(block(&[0x11, b'a', 1], 9).is_err()); // offset cut short
        assert!(block(&[0xf0], 9).is_err()); // length cut short
    }

    #[test]
    fn hadoop_framing_and_fallback_to_a_bare_block() {
        let blk = [0x50, b'h', b'e', b'l', b'l', b'o'];
        let mut framed = 5u32.to_be_bytes().to_vec();
        framed.extend_from_slice(&(blk.len() as u32).to_be_bytes());
        framed.extend_from_slice(&blk);
        assert_eq!(legacy(&framed, 5).unwrap(), b"hello");
        assert_eq!(legacy(&blk, 5).unwrap(), b"hello");
        assert!(legacy(&framed, 4).is_err());
    }

    #[test]
    fn frame_with_stored_and_compressed_blocks() {
        let mut f = vec![0x04, 0x22, 0x4d, 0x18, 0x60, 0x40, 0x82];
        f.extend_from_slice(&(0x8000_0000u32 | 2).to_le_bytes());
        f.extend_from_slice(b"ab");
        f.extend_from_slice(&5u32.to_le_bytes());
        f.extend_from_slice(&[0x12, b'c', 2, 0, 0x00]);
        f.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(legacy(&f, 9).unwrap(), b"abcbcbcbc");
    }

    #[test]
    fn a_real_pyarrow_block_decodes() {
        // pyarrow's lz4_raw codec over the first 100 bytes of "word0-0 word1-1 word4-2 ..."
        const BLOCK: [u8; 71] = [
            0x80, 0x77, 0x6f, 0x72, 0x64, 0x30, 0x2d, 0x30, 0x20, 0x08, 0x00, 0x31, 0x31, 0x2d, 0x31, 0x08, 0x00, 0x31,
            0x34, 0x2d, 0x32, 0x08, 0x00, 0x31, 0x39, 0x2d, 0x33, 0x08, 0x00, 0x41, 0x31, 0x36, 0x2d, 0x34, 0x09, 0x00,
            0x13, 0x38, 0x29, 0x00, 0x13, 0x32, 0x29, 0x00, 0x23, 0x31, 0x35, 0x2a, 0x00, 0x24, 0x31, 0x33, 0x2b, 0x00,
            0x13, 0x33, 0x2b, 0x00, 0xc0, 0x31, 0x35, 0x2d, 0x30, 0x20, 0x77, 0x6f, 0x72, 0x64, 0x32, 0x2d, 0x31,
        ];
        let want: Vec<u8> = (0..60)
            .flat_map(|i| format!("word{}-{} ", i * i % 17, i % 5).into_bytes())
            .take(100)
            .collect();
        assert_eq!(block(&BLOCK, 100).unwrap(), want);
        assert!(block(&BLOCK, 99).is_err());
        for cut in 1..BLOCK.len() - 1 {
            assert!(
                block(&BLOCK[..cut], 100).map_or(true, |o| o.len() < 100),
                "cut at {cut}"
            );
        }
    }

    #[test]
    fn mutated_input_never_panics() {
        let base = [0x22u8, b'a', b'b', 2, 0, 0x10, b'!'];
        let mut seed = 99u32;
        for _ in 0..3000 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let mut m = base.to_vec();
            let i = (seed >> 8) as usize % m.len();
            m[i] = (seed >> 16) as u8;
            let _ = block(&m, 1 << 12);
            let _ = legacy(&m, 1 << 12);
        }
    }
}
