//! Moonlight / GameStream wire-compatible GF(2^8) Reed-Solomon FEC (`RS8_USE_GAMESTREAM`).
//!
//! Matches `moonlight-common-c/nanors/rs.c` byte-for-byte:
//! - Irreducible polynomial: `0x11D` (`x^8 + x^4 + x^3 + x^2 + 1`, decimal `285`)
//! - Cauchy parity matrix: `P[j][i] = GF2_8_INV[(ps + i) ^ j]` for parity row `j in 0..ps`
//!   and data column `i in 0..ds`, with `ds + ps <= 255`.

use std::sync::OnceLock;

pub const RS8_MAX_TOTAL_SHARDS: usize = 255;

struct Gf256Tables {
    inv: [u8; 256],
    mul: [[u8; 256]; 256],
}

fn gf_tables() -> &'static Gf256Tables {
    static TABLES: OnceLock<Gf256Tables> = OnceLock::new();
    TABLES.get_or_init(|| {
        // Generator alpha = 2 over GF(2^8) with primitive polynomial 0x11D.
        let mut exp = [0u8; 512];
        let mut log = [0u8; 256];
        let mut x: u16 = 1;
        for i in 0..255usize {
            exp[i] = x as u8;
            exp[i + 255] = x as u8;
            log[x as usize] = i as u8;
            x <<= 1;
            if (x & 0x100) != 0 {
                x ^= 0x11D;
            }
        }

        let mut inv = [0u8; 256];
        for a in 1..256usize {
            inv[a] = exp[255 - log[a] as usize];
        }

        let mut mul = [[0u8; 256]; 256];
        for a in 1..256usize {
            let la = log[a] as usize;
            for b in 1..256usize {
                mul[a][b] = exp[la + log[b] as usize];
            }
        }

        Gf256Tables { inv, mul }
    })
}

/// Computes `parity_shards` Reed-Solomon parity buffers of `shard_len` bytes each from
/// `data_shards` (each zero-padded conceptually to `shard_len`), matching
/// `moonlight-common-c`'s `reed_solomon_encode()` with `RS8_USE_GAMESTREAM = 1`.
///
/// Returns `None` if `data_shards.is_empty()`, `parity_shards == 0`, `shard_len == 0`,
/// or `data_shards.len() + parity_shards > 255`.
pub fn encode_gamestream_rs_parity(
    data_shards: &[&[u8]],
    parity_shards: usize,
    shard_len: usize,
) -> Option<Vec<Vec<u8>>> {
    let ds = data_shards.len();
    let ps = parity_shards;
    if ds == 0 || ps == 0 || shard_len == 0 || ds + ps > RS8_MAX_TOTAL_SHARDS {
        return None;
    }

    let tables = gf_tables();
    let mut out = vec![vec![0u8; shard_len]; ps];

    for (j, parity_buf) in out.iter_mut().enumerate() {
        for (i, &src) in data_shards.iter().enumerate() {
            let coeff = tables.inv[(ps + i) ^ j];
            if coeff == 0 {
                continue;
            }
            let copy_len = src.len().min(shard_len);
            if coeff == 1 {
                for (dst_b, &src_b) in parity_buf[..copy_len].iter_mut().zip(&src[..copy_len]) {
                    *dst_b ^= src_b;
                }
            } else {
                let row_mul = &tables.mul[coeff as usize];
                for (dst_b, &src_b) in parity_buf[..copy_len].iter_mut().zip(&src[..copy_len]) {
                    *dst_b ^= row_mul[src_b as usize];
                }
            }
        }
    }

    Some(out)
}

/// Computes the exact Moonlight `RtpVideoQueue.c` parity shard count for a given data shard
/// count and FEC percentage (`(ds * pct + 99) / 100`).
#[inline]
pub fn moonlight_parity_count(data_shards: usize, fec_percentage: u8) -> usize {
    if data_shards == 0 || fec_percentage == 0 {
        return 0;
    }
    (data_shards * (fec_percentage as usize) + 99) / 100
}

/// Computes a safe `fec_percentage` for a block with `data_shards` such that
/// `data_shards + parity_shards <= RS8_MAX_TOTAL_SHARDS (255)` and parity count is exact.
pub fn clamp_fec_percentage_for_block(data_shards: usize, desired_pct: u8) -> (u8, usize) {
    if data_shards == 0 || desired_pct == 0 || data_shards >= RS8_MAX_TOTAL_SHARDS {
        return (0, 0);
    }
    let max_parity = RS8_MAX_TOTAL_SHARDS - data_shards;
    let mut pct = desired_pct.min(50);
    while pct > 0 {
        let parity = moonlight_parity_count(data_shards, pct);
        if parity > 0 && parity <= max_parity {
            return (pct, parity);
        }
        pct -= 1;
    }
    (0, 0)
}

/// Reference GF(2^8) RS erasure decoder matching `nanors/rs.c` (used in unit tests to verify
/// arbitrary multi-packet erasure recovery without needing FFI).
#[cfg(test)]
pub fn decode_gamestream_rs_erasures(
    shards: &mut [Vec<u8>],
    present: &[bool],
    ds: usize,
    ps: usize,
) -> Result<(), String> {
    if ds == 0 || ps == 0 || ds + ps > RS8_MAX_TOTAL_SHARDS {
        return Err("invalid shard parameters".into());
    }
    if shards.len() != ds + ps || present.len() != ds + ps {
        return Err("mismatched shard/present lengths".into());
    }
    let shard_len = shards[0].len();
    let tables = gf_tables();

    let missing_data: Vec<usize> = (0..ds).filter(|&i| !present[i]).collect();
    if missing_data.is_empty() {
        return Ok(());
    }
    let avail_parity: Vec<usize> = (0..ps).filter(|&j| present[ds + j]).collect();
    if avail_parity.len() < missing_data.len() {
        return Err("insufficient parity shards".into());
    }

    let w = missing_data.len();
    let used_parity = &avail_parity[..w];

    // Subtract known data shards from each selected parity shard: rhs[r] = parity[j] ^ sum_{k known} P[j][k]*data[k]
    let mut rhs: Vec<Vec<u8>> = used_parity
        .iter()
        .map(|&j| {
            let mut acc = shards[ds + j].clone();
            for i in 0..ds {
                if present[i] {
                    let c = tables.inv[(ps + i) ^ j];
                    if c != 0 {
                        let rm = &tables.mul[c as usize];
                        for (dst_b, &src_b) in acc.iter_mut().zip(&shards[i]) {
                            *dst_b ^= rm[src_b as usize];
                        }
                    }
                }
            }
            acc
        })
        .collect();

    // Build w x w Cauchy submatrix M[r][c] = P[used_parity[r]][missing_data[c]]
    let mut mat = vec![vec![0u8; w]; w];
    for (r, &j) in used_parity.iter().enumerate() {
        for (c, &i) in missing_data.iter().enumerate() {
            mat[r][c] = tables.inv[(ps + i) ^ j];
        }
    }

    // Gauss-Jordan elimination over GF(2^8)
    for col in 0..w {
        let pivot = (col..w)
            .find(|&r| mat[r][col] != 0)
            .ok_or_else(|| "singular RS matrix".to_string())?;
        if pivot != col {
            mat.swap(col, pivot);
            rhs.swap(col, pivot);
        }
        let inv_p = tables.inv[mat[col][col] as usize];
        if inv_p != 1 {
            let rm = &tables.mul[inv_p as usize];
            for entry in &mut mat[col][col..w] {
                *entry = rm[*entry as usize];
            }
            for b in &mut rhs[col] {
                *b = rm[*b as usize];
            }
        }
        for r in 0..w {
            if r == col {
                continue;
            }
            let factor = mat[r][col];
            if factor == 0 {
                continue;
            }
            let rm = &tables.mul[factor as usize];
            for c in col..w {
                mat[r][c] ^= rm[mat[col][c] as usize];
            }
            let pivot_row = rhs[col].clone();
            for (dst_b, &src_b) in rhs[r].iter_mut().zip(&pivot_row) {
                *dst_b ^= rm[src_b as usize];
            }
        }
    }

    for (idx, &missing_i) in missing_data.iter().enumerate() {
        shards[missing_i].resize(shard_len, 0);
        shards[missing_i].copy_from_slice(&rhs[idx]);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rs_gamestream_recovers_single_and_multi_packet_drops() {
        let ds = 20usize;
        let (pct, ps) = clamp_fec_percentage_for_block(ds, 20);
        assert_eq!(pct, 20);
        assert_eq!(ps, 4); // (20 * 20 + 99) / 100 = 4

        let shard_len = 1040usize;
        let orig_data: Vec<Vec<u8>> = (0..ds)
            .map(|i| {
                (0..shard_len)
                    .map(|k| ((i * 37 + k * 13 + 7) & 0xFF) as u8)
                    .collect()
            })
            .collect();
        let refs: Vec<&[u8]> = orig_data.iter().map(|v| v.as_slice()).collect();
        let parity = encode_gamestream_rs_parity(&refs, ps, shard_len).unwrap();
        assert_eq!(parity.len(), ps);

        // Drop 4 data shards (maximum recoverable with ps = 4) and verify exact byte recovery
        let mut all_shards = orig_data.clone();
        all_shards.extend(parity);
        let mut present = vec![true; ds + ps];
        for drop_idx in [0usize, 5, 11, 19] {
            present[drop_idx] = false;
            all_shards[drop_idx].fill(0);
        }

        decode_gamestream_rs_erasures(&mut all_shards, &present, ds, ps)
            .expect("RS decode should recover 4 dropped data shards");
        for i in 0..ds {
            assert_eq!(all_shards[i], orig_data[i], "shard {i} mismatch after recovery");
        }
    }

    #[test]
    fn rs_clamps_fec_percentage_so_total_shards_never_exceed_255() {
        let (pct, ps) = clamp_fec_percentage_for_block(240, 20);
        assert!(240 + ps <= RS8_MAX_TOTAL_SHARDS);
        assert!(pct > 0 && ps > 0);
        assert_eq!(ps, moonlight_parity_count(240, pct));

        let (pct_max, ps_max) = clamp_fec_percentage_for_block(255, 20);
        assert_eq!((pct_max, ps_max), (0, 0));
    }
}
