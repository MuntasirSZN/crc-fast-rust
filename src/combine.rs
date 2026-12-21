//! This module provides a function to combine CRCs of two sequences of bytes.
//!
//! It is based on the work of Mark Adler and is designed to be used with
//! different CRC algorithms.
/*
  Derived from this excellent answer by Mark Adler on StackOverflow:
  https://stackoverflow.com/questions/29915764/generic-crc-8-16-32-64-combine-implementation/29928573#29928573
*/

/* crccomb.c -- generalized combination of CRCs
 * Copyright (C) 2015 Mark Adler
 * Version 1.1  29 Apr 2015  Mark Adler
 */

/*
 This software is provided 'as-is', without any express or implied
 warranty.  In no event will the author be held liable for any damages
 arising from the use of this software.

 Permission is granted to anyone to use this software for any purpose,
 including commercial applications, and to alter it and redistribute it
 freely, subject to the following restrictions:

 1. The origin of this software must not be misrepresented; you must not
    claim that you wrote the original software. If you use this software
    in a product, an acknowledgment in the product documentation would be
    appreciated but is not required.
 2. Altered source versions must be plainly marked as such, and must not be
    misrepresented as being the original software.
 3. This notice may not be removed or altered from any source distribution.

 Mark Adler
 madler@alumni.caltech.edu
*/

/*
  zlib provides a fast operation to combine the CRCs of two sequences of bytes
  into a single CRC, which is the CRC of the two sequences concatenated.  That
  operation requires only the two CRC's and the length of the second sequence.
  The routine in zlib only works on the particular CRC-32 used by zlib.  The
  code provided here generalizes that operation to apply to a wide range of
  CRCs.  The CRC is specified in a series of #defines, based on the
  parameterization found in Ross William's excellent CRC tutorial here:

     http://www.ross.net/crc/download/crc_v3.txt

  A comprehensive catalogue of known CRCs, their parameters, check values, and
  references can be found here:

     http://reveng.sourceforge.net/crc-catalogue/all.htm
*/

use crate::CrcParams;

/* Multiply the GF(2) vector vec by the GF(2) matrix mat, returning the
resulting vector.  The vector is stored as bits in a crc_t.  The matrix is
similarly stored with each column as a crc_t, where the number of columns is
at least enough to cover the position of the most significant 1 bit in the
vector (so a dimension parameter is not needed). */
fn gf2_matrix_times(mat: &[u64; 64], mut vec: u64) -> u64 {
    let mut sum = 0;
    while vec != 0 {
        let idx = vec.trailing_zeros();
        sum ^= mat[idx as usize];
        vec &= vec - 1;
    }

    sum
}

/* Multiply the matrix mat by itself, returning the result in square.  WIDTH is
the dimension of the matrices, i.e., the number of bits in each crc_t
(rows), and the number of crc_t's (columns). */
fn gf2_matrix_square(square: &mut [u64; 64], mat: &[u64; 64]) {
    for n in 0..64 {
        square[n] = gf2_matrix_times(mat, mat[n]);
    }
}

/// Zero-shift operators for the 64 powers of two: `ops[k]` advances a CRC
/// state by `2^k` zero bytes (256 zero bits at `k = 0`).
type ZeroOperators = [[u64; 64]; 64];

/// Cache key for zero-shift operators: everything the transform depends on.
/// `init`/`xorout`/`check` are excluded (callers adjust around the transform).
#[cfg(any(feature = "std", feature = "cache"))]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ZeroOpsKey {
    width: u8,
    poly: u64,
    refin: bool,
    refout: bool,
}

#[cfg(any(feature = "std", feature = "cache"))]
static ZERO_OPS_CACHE: spin::Once<spin::RwLock<hashbrown::HashMap<ZeroOpsKey, ZeroOperators>>> =
    spin::Once::new();

/// Build the 64 zero-byte operators for `params` (power-of-two shift ladder).
fn build_zero_operators(params: &CrcParams) -> Option<ZeroOperators> {
    let mut ops: ZeroOperators = [[0u64; 64]; 64];
    let mut col: u64;

    /* construct the operator for one zero bit */
    let mut odd = [0u64; 64];
    if params.refin && params.refout {
        // use the reflected POLY
        odd[0] = reflect_poly(params.poly, params.width as u32);
        col = 1;
        for n in 1..params.width {
            odd[n as usize] = col;
            col <<= 1;
        }
    } else if !params.refin && !params.refout {
        col = 2;
        for n in 0..params.width - 1 {
            odd[n as usize] = col;
            col <<= 1;
        }
        // Put poly at the last valid index (width-1)
        odd[(params.width - 1) as usize] = params.poly;
    } else {
        // Mismatched refin/refout not supported (CrcParams::new requires both true or both false)
        return None;
    }

    /* two zero bits in even, four in odd, then square up to 256 zero bits */
    let mut even = [0u64; 64];
    gf2_matrix_square(&mut even, &odd);
    gf2_matrix_square(&mut odd, &even);
    gf2_matrix_square(&mut even, &odd); // one zero byte (8 zero bits)
    ops[0] = even;
    for k in 1..64 {
        let prev = ops[k - 1];
        gf2_matrix_square(&mut ops[k], &prev);
    }
    Some(ops)
}

/// Zero-byte operators for `params`, cached under `std`/`cache` builds and
/// recomputed otherwise. `None` only for mismatched refin/refout.
fn zero_operators(params: &CrcParams) -> Option<ZeroOperators> {
    #[cfg(any(feature = "std", feature = "cache"))]
    {
        let key = ZeroOpsKey {
            width: params.width,
            poly: params.poly,
            refin: params.refin,
            refout: params.refout,
        };
        let cache = ZERO_OPS_CACHE.call_once(|| spin::RwLock::new(hashbrown::HashMap::new()));
        if let Some(ops) = cache.read().get(&key) {
            return Some(*ops);
        }
        let ops = build_zero_operators(params)?;
        cache.write().insert(key, ops);
        Some(ops)
    }

    #[cfg(not(any(feature = "std", feature = "cache")))]
    {
        build_zero_operators(params)
    }
}

/* Combine the CRCs of two successive sequences, where crc1 is the CRC of the
first sequence of bytes, crc2 is the CRC of the immediately following
sequence of bytes, and len2 is the length of the second sequence.  The CRC
of the combined sequence is returned. */
pub fn checksums(mut crc1: u64, crc2: u64, len2: u64, params: &CrcParams) -> u64 {
    /* exclusive-or the result with len2 zeros applied to the CRC of an empty
    sequence */
    crc1 ^= params.init_algorithm ^ params.xorout;

    let ops = match zero_operators(params) {
        Some(ops) => ops,
        None => return 0,
    };

    /* apply len2 zeros to crc1: one cached operator per set bit of len2 */
    let mut remaining = len2;
    let mut bit = 0;
    while remaining != 0 {
        if remaining & 1 == 1 {
            crc1 = gf2_matrix_times(&ops[bit], crc1);
        }
        remaining >>= 1;
        bit += 1;
    }

    /* return combined crc */
    crc1 ^= crc2;

    crc1
}

fn reflect_poly(poly: u64, width: u32) -> u64 {
    // CRC widths are <= 64 by construction; saturate instead of panicking
    // (combine runs on untrusted params in no_std builds, #37).
    let width = width.min(64);

    // First reverse all bits
    let reversed = bit_reverse(poly);

    // Shift right to get the significant bits in the correct position
    // For a 32-bit poly, we need to shift right by (64 - 32) = 32 bits
    let shifted = reversed >> (64 - width);

    // Create mask for the target width
    let mask = if width == 64 {
        u64::MAX
    } else {
        (1u64 << width) - 1
    };

    // Apply mask to ensure we only keep the bits we want
    shifted & mask
}

fn bit_reverse(mut forward: u64) -> u64 {
    let mut reversed = 0;

    for _ in 0..64 {
        reversed <<= 1;
        reversed |= forward & 1;
        forward >>= 1;
    }

    reversed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{params_for_algorithm, CrcAlgorithm};
    #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
    use wasm_bindgen_test::wasm_bindgen_test as test;

    #[test]
    fn mismatched_refin_refout_combine_returns_zero() {
        let mut mismatched = *params_for_algorithm(CrcAlgorithm::Crc32IsoHdlc);
        // CrcParams::new() only builds matched pairs; force the unsupported mix.
        mismatched.refin = true;
        mismatched.refout = false;
        assert_eq!(checksums(0xcbf43926, 0x12345678, 5, &mismatched), 0);
    }

    #[test]
    fn combine_split_matches_single_pass() {
        let params = *params_for_algorithm(CrcAlgorithm::Crc32IsoHdlc);
        let first = crate::checksum(CrcAlgorithm::Crc32IsoHdlc, b"1234");
        let second = crate::checksum(CrcAlgorithm::Crc32IsoHdlc, b"56789");
        assert_eq!(
            checksums(first, second, 5, &params),
            crate::checksum(CrcAlgorithm::Crc32IsoHdlc, b"123456789")
        );
    }
}
