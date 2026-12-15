//! Parquet value encodings beyond PLAIN: DELTA_BINARY_PACKED, DELTA_LENGTH_BYTE_ARRAY, DELTA_BYTE_ARRAY and
//! BYTE_STREAM_SPLIT. Each decoder rewrites the page values into the PLAIN layout of the column type, so the reader
//! turns them into typed values (DECIMAL, DATE, TIMESTAMP, ...) the same way for every encoding.

use crate::parquet::{Reader, T_BYTE_ARRAY, T_DOUBLE, T_FLBA, T_FLOAT, T_INT32, T_INT64};

pub(crate) const E_DELTA_BINARY_PACKED: i64 = 5;
pub(crate) const E_DELTA_LENGTH_BYTE_ARRAY: i64 = 6;
pub(crate) const E_DELTA_BYTE_ARRAY: i64 = 7;
pub(crate) const E_BYTE_STREAM_SPLIT: i64 = 9;

/// The most bytes one decoded page may expand to.
const MAX_DECODED: usize = 1 << 30;

/// `n` values and the number of bytes they used.
fn delta_binary_packed(data: &[u8], n: usize) -> Result<(Vec<i64>, usize), String> {
    let mut r = Reader::new(data, 0);
    let block_size = r.varint()? as usize;
    let miniblocks = r.varint()? as usize;
    let total = r.varint()? as usize;
    let first = r.zigzag()?;
    if block_size == 0 || !block_size.is_multiple_of(128) || block_size > 1 << 20 {
        return Err("DELTA_BINARY_PACKED block size is invalid".to_string());
    }
    if miniblocks == 0 || !block_size.is_multiple_of(miniblocks) || !(block_size / miniblocks).is_multiple_of(32) {
        return Err("DELTA_BINARY_PACKED miniblock count is invalid".to_string());
    }
    if total != n {
        return Err(format!("DELTA_BINARY_PACKED page has {total} values, expected {n}"));
    }
    let per_mini = block_size / miniblocks;
    let mut out: Vec<i64> = Vec::with_capacity(n.min(1 << 16));
    if n == 0 {
        return Ok((out, r.pos));
    }
    out.push(first);
    let mut last = first;
    while out.len() < n {
        let min_delta = r.zigzag()?;
        let widths = r.take(miniblocks)?;
        for width in widths {
            if out.len() >= n {
                break;
            }
            let w = u32::from(*width);
            if w > 64 {
                return Err("DELTA_BINARY_PACKED bit width is invalid".to_string());
            }
            let bytes = r.take(per_mini * w as usize / 8)?;
            let mask = if w == 64 { u64::MAX } else { (1u64 << w) - 1 };
            let (mut acc, mut have, mut at) = (0u128, 0u32, 0usize);
            for _ in 0..per_mini {
                if out.len() >= n {
                    break;
                }
                while have < w {
                    acc |= u128::from(bytes[at]) << have;
                    at += 1;
                    have += 8;
                }
                let delta = (acc as u64) & mask;
                acc >>= w;
                have -= w;
                last = last.wrapping_add(min_delta).wrapping_add(delta as i64);
                out.push(last);
            }
        }
    }
    Ok((out, r.pos))
}

fn lengths(v: &[i64]) -> Result<Vec<usize>, String> {
    v.iter()
        .map(|x| usize::try_from(*x).map_err(|_| "a byte array length is negative".to_string()))
        .collect()
}

fn plain_byte_arrays(values: &[&[u8]], with_prefix: bool) -> Vec<u8> {
    let mut out = Vec::new();
    for v in values {
        if with_prefix {
            out.extend_from_slice(&(v.len() as u32).to_le_bytes());
        }
        out.extend_from_slice(v);
    }
    out
}

fn delta_length(data: &[u8], n: usize) -> Result<Vec<u8>, String> {
    let (lens, used) = delta_binary_packed(data, n)?;
    let lens = lengths(&lens)?;
    let mut body = &data[used..];
    let mut values: Vec<&[u8]> = Vec::with_capacity(n.min(1 << 16));
    for len in lens {
        if len > body.len() {
            return Err("DELTA_LENGTH_BYTE_ARRAY page is shorter than its lengths".to_string());
        }
        let (head, rest) = body.split_at(len);
        values.push(head);
        body = rest;
    }
    Ok(plain_byte_arrays(&values, true))
}

fn delta_byte_array(data: &[u8], n: usize, with_prefix: bool) -> Result<Vec<u8>, String> {
    let (prefixes, used) = delta_binary_packed(data, n)?;
    let prefixes = lengths(&prefixes)?;
    let (suffix_lens, used2) = delta_binary_packed(&data[used..], n)?;
    let suffix_lens = lengths(&suffix_lens)?;
    let mut body = &data[used + used2..];
    let mut out = Vec::new();
    let mut current: Vec<u8> = Vec::new();
    for (prefix, slen) in prefixes.into_iter().zip(suffix_lens) {
        if prefix > current.len() || slen > body.len() {
            return Err("DELTA_BYTE_ARRAY page is inconsistent".to_string());
        }
        current.truncate(prefix);
        let (suffix, rest) = body.split_at(slen);
        current.extend_from_slice(suffix);
        body = rest;
        if out.len() + current.len() + 4 > MAX_DECODED {
            return Err("DELTA_BYTE_ARRAY page expands to too many bytes".to_string());
        }
        if with_prefix {
            out.extend_from_slice(&(current.len() as u32).to_le_bytes());
        }
        out.extend_from_slice(&current);
    }
    Ok(out)
}

fn byte_stream_split(data: &[u8], n: usize, width: usize) -> Result<Vec<u8>, String> {
    let need = n
        .checked_mul(width)
        .filter(|t| *t <= data.len())
        .ok_or("page is shorter than its value count")?;
    let mut out = vec![0u8; need];
    for b in 0..width {
        let stream = &data[b * n..(b + 1) * n];
        for (i, byte) in stream.iter().enumerate() {
            out[i * width + b] = *byte;
        }
    }
    Ok(out)
}

/// The PLAIN-layout bytes for `n` values of a page encoded with `encoding`.
pub(crate) fn to_plain(encoding: i64, physical: i32, tlen: usize, data: &[u8], n: usize) -> Result<Vec<u8>, String> {
    let unsuited = || format!("page encoding {encoding} cannot hold this column type");
    match (encoding, physical) {
        (E_DELTA_BINARY_PACKED, T_INT32) => {
            let (vals, _) = delta_binary_packed(data, n)?;
            Ok(vals.iter().flat_map(|v| (*v as i32).to_le_bytes()).collect())
        }
        (E_DELTA_BINARY_PACKED, T_INT64) => {
            let (vals, _) = delta_binary_packed(data, n)?;
            Ok(vals.iter().flat_map(|v| v.to_le_bytes()).collect())
        }
        (E_DELTA_LENGTH_BYTE_ARRAY, T_BYTE_ARRAY) => delta_length(data, n),
        (E_DELTA_BYTE_ARRAY, T_BYTE_ARRAY) => delta_byte_array(data, n, true),
        (E_DELTA_BYTE_ARRAY, T_FLBA) => delta_byte_array(data, n, false),
        (E_BYTE_STREAM_SPLIT, T_FLOAT | T_INT32) => byte_stream_split(data, n, 4),
        (E_BYTE_STREAM_SPLIT, T_DOUBLE | T_INT64) => byte_stream_split(data, n, 8),
        (E_BYTE_STREAM_SPLIT, T_FLBA) if tlen > 0 => byte_stream_split(data, n, tlen),
        _ => Err(unsuited()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delta_binary_packed_spec_examples() {
        // 1..=5: every delta is 1, so min delta 1 and bit width 0
        let ascending = [0x80, 0x01, 4, 5, 2, 2, 0, 0, 0, 0];
        assert_eq!(
            delta_binary_packed(&ascending, 5).unwrap(),
            (vec![1, 2, 3, 4, 5], ascending.len())
        );
        // 7,5,3,1,2,3,4,5: min delta -2, adjusted deltas 0,0,0,3,3,3,3 at 2 bits
        let mixed = [0x80, 0x01, 4, 8, 14, 3, 2, 0, 0, 0, 0xc0, 0x3f, 0, 0, 0, 0, 0, 0];
        assert_eq!(
            delta_binary_packed(&mixed, 8).unwrap(),
            (vec![7, 5, 3, 1, 2, 3, 4, 5], mixed.len())
        );
        assert!(delta_binary_packed(&mixed, 9).is_err());
        assert!(delta_binary_packed(&mixed[..12], 8).is_err());
        assert!(delta_binary_packed(&[0x80, 0x01, 4, 0, 0], 0).unwrap().0.is_empty());
        assert!(delta_binary_packed(&[0, 1, 1, 1, 0], 1).is_err()); // zero block size
    }

    #[test]
    fn delta_strings_rebuild_from_prefixes() {
        // "axe", "axis", "bee": prefix lengths 0,2,0 (min delta -2, adjusted 4,0 at 3 bits) and suffix lengths
        // 3,2,3 (min delta -1, adjusted 0,2 at 2 bits); suffixes "axe" "is" "bee"
        let mut data = vec![0x80, 0x01, 4, 3, 0, 3, 3, 0, 0, 0, 0x04];
        data.extend_from_slice(&[0; 11]);
        data.extend_from_slice(&[0x80, 0x01, 4, 3, 6, 1, 2, 0, 0, 0, 0x08]);
        data.extend_from_slice(&[0; 7]);
        data.extend_from_slice(b"axeisbee");
        let mut plain = Vec::new();
        for s in ["axe", "axis", "bee"] {
            plain.extend_from_slice(&(s.len() as u32).to_le_bytes());
            plain.extend_from_slice(s.as_bytes());
        }
        assert_eq!(to_plain(E_DELTA_BYTE_ARRAY, T_BYTE_ARRAY, 0, &data, 3).unwrap(), plain);
        assert_eq!(
            to_plain(E_DELTA_BYTE_ARRAY, T_FLBA, 0, &data, 3).unwrap(),
            b"axeaxisbee".to_vec()
        );
        data.truncate(data.len() - 1);
        assert!(to_plain(E_DELTA_BYTE_ARRAY, T_BYTE_ARRAY, 0, &data, 3).is_err());
    }

    #[test]
    fn delta_length_strings() {
        // lengths 3,2,3 as above, then the bytes "axeisbee"
        let mut data = vec![0x80, 0x01, 4, 3, 6, 1, 2, 0, 0, 0, 0x08];
        data.extend_from_slice(&[0; 7]);
        data.extend_from_slice(b"axeisbee");
        let plain = to_plain(E_DELTA_LENGTH_BYTE_ARRAY, T_BYTE_ARRAY, 0, &data, 3).unwrap();
        assert_eq!(plain.len(), 3 * 4 + 8);
        assert_eq!(&plain[4..7], b"axe");
        assert_eq!(&plain[11..13], b"is");
    }

    #[test]
    fn byte_stream_split_interleaves_the_streams() {
        // two f32-sized values 0x04030201 and 0x08070605 stored as byte streams
        let split = [1, 5, 2, 6, 3, 7, 4, 8];
        assert_eq!(byte_stream_split(&split, 2, 4).unwrap(), vec![1, 2, 3, 4, 5, 6, 7, 8]);
        assert!(byte_stream_split(&split, 3, 4).is_err());
    }

    #[test]
    fn unsuited_encodings_are_refused() {
        assert!(to_plain(E_DELTA_BINARY_PACKED, T_DOUBLE, 0, &[], 0).is_err());
        assert!(to_plain(E_DELTA_LENGTH_BYTE_ARRAY, T_FLBA, 4, &[], 0).is_err());
    }
}
