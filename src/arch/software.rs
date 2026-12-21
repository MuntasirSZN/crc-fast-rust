// Copyright 2025 Don MacAskill. Licensed under MIT or Apache-2.0 and Zlib.

//! This module contains a software fallback for unsupported architectures.

#[cfg(any(
    feature = "tables-crc5",
    feature = "tables-crc8",
    feature = "tables-crc16",
    feature = "tables-crc31",
    feature = "tables-crc32",
    feature = "tables-crc64"
))]
use crate::tables;
use crate::CrcAlgorithm;
use crate::CrcParams;

// ============================================================================
// Scalar carryless-multiply core
// ============================================================================

/// Scalar 64x64 -> 128-bit carryless multiply (XOR-convolution, no carries).
///
/// Shared core for SIMD backends whose instruction set has no carryless
/// multiply instruction (e.g. `wasm32` `simd128`): every
/// `ArchOps::carryless_mul_*` lane combination reduces to this function plus
/// lane unpack/pack. Pure integer arithmetic: `no_std` safe, no target
/// features required.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(crate) fn carryless_mul_u64(a: u64, mut b: u64) -> u128 {
    let mut multiplicand = a as u128;
    let mut result: u128 = 0;
    while b != 0 {
        if b & 1 != 0 {
            result ^= multiplicand;
        }
        multiplicand <<= 1;
        b >>= 1;
    }
    result
}

// ============================================================================
// Native Table Generation Functions
// ============================================================================

/// Defines a `const fn` computing one table entry for a slicing-by-16 lookup table.
///
/// `$shift` left-aligns forward values into register space; `$top` is the
/// MSB index checked during the forward shift loop. One definition replaces
/// the `crc16/32/64_single` triple, which differed only in these two constants
/// and the integer type.
macro_rules! define_crc_single {
    ($(#[$meta:meta])* $name:ident, $int:ty, $shift:expr, $top:expr) => {
        $(#[$meta])*
        const fn $name(poly: $int, reflect: bool, mut value: $int) -> $int {
            if reflect {
                let mut i = 0;
                while i < 8 {
                    value = (value >> 1) ^ ((value & 1) * poly);
                    i += 1;
                }
            } else {
                value <<= $shift;
                let mut i = 0;
                while i < 8 {
                    value = (value << 1) ^ (((value >> $top) & 1) * poly);
                    i += 1;
                }
            }
            value
        }
    };
}

/// Defines a `pub const fn` generating a 16-lane slicing-by-16 lookup table.
///
/// `$bits` is the register width (16/32/64); `$hi_shift` selects the top byte
/// of the previous lane when extending lanes for forward CRCs. Replaces the
/// `generate_table_u16/32/64` triple.
macro_rules! define_generate_table {
    ($(#[$meta:meta])* $name:ident, $int:ty, $bits:expr, $single:ident, $hi_shift:expr) => {
        $(#[$meta])*
        pub const fn $name(width: u8, poly: $int, reflect: bool) -> [[$int; 256]; 16] {
            let poly = if reflect {
                let poly = poly.reverse_bits();
                poly >> ($bits - width)
            } else {
                poly << ($bits - width)
            };

            let mut table = [[0 as $int; 256]; 16];

            // Generate first table (lane 0) directly
            let mut i = 0;
            while i < 256 {
                table[0][i] = $single(poly, reflect, i as $int);
                i += 1;
            }

            // Generate subsequent lanes based on lane 0
            let mut i = 0;
            while i < 256 {
                let mut e = 1;
                while e < 16 {
                    let one_lower = table[e - 1][i];
                    if reflect {
                        table[e][i] = (one_lower >> 8) ^ table[0][(one_lower & 0xFF) as usize];
                    } else {
                        table[e][i] =
                            (one_lower << 8) ^ table[0][((one_lower >> $hi_shift) & 0xFF) as usize];
                    }
                    e += 1;
                }
                i += 1;
            }

            table
        }
    };
}

define_crc_single!(
    /// Computes a single CRC-16 value for table generation.
    crc16_single,
    u16,
    8,
    15
);

define_crc_single!(
    /// Computes a single CRC-32 value for table generation.
    crc32_single,
    u32,
    24,
    31
);

define_crc_single!(
    /// Computes a single CRC-64 value for table generation.
    crc64_single,
    u64,
    56,
    63
);

define_generate_table!(
    /// Generates a 16-lane lookup table for CRC-16 calculations.
    ///
    /// This function creates a table compatible with the `crc` crate's `Table<16>` format,
    /// enabling processing of 16 bytes at a time for improved performance.
    generate_table_u16,
    u16,
    16u8,
    crc16_single,
    8
);

define_generate_table!(
    /// Generates a 16-lane lookup table for CRC-32 calculations.
    ///
    /// This function creates a table compatible with the `crc` crate's `Table<16>` format,
    /// enabling processing of 16 bytes at a time for improved performance.
    generate_table_u32,
    u32,
    32u8,
    crc32_single,
    24
);

define_generate_table!(
    /// Generates a 16-lane lookup table for CRC-64 calculations.
    ///
    /// This function creates a table compatible with the `crc` crate's `Table<16>` format,
    /// enabling processing of 16 bytes at a time for improved performance.
    generate_table_u64,
    u64,
    64u8,
    crc64_single,
    56
);

// ============================================================================
// Caching for custom CRC algorithms
// ============================================================================

#[cfg(all(feature = "alloc", any(feature = "std", feature = "cache")))]
use hashbrown::HashMap;
#[cfg(all(feature = "alloc", any(feature = "std", feature = "cache")))]
use spin::{Mutex, Once};

// Cache key types for custom algorithms
#[cfg(feature = "alloc")]
#[cfg(any(feature = "std", feature = "cache"))]
type Crc5Key = (u32, u32, bool, bool, u32, u32);
#[cfg(feature = "alloc")]
#[cfg(any(feature = "std", feature = "cache"))]
type Crc8Key = (u32, u32, bool, bool, u32, u32);
#[cfg(feature = "alloc")]
#[cfg(any(feature = "std", feature = "cache"))]
type Crc16Key = (u16, u16, bool, bool, u16, u16);
#[cfg(feature = "alloc")]
#[cfg(any(feature = "std", feature = "cache"))]
type Crc31Key = (u32, u32, bool, bool, u32, u32);
#[cfg(feature = "alloc")]
#[cfg(any(feature = "std", feature = "cache"))]
type Crc32Key = (u32, u32, bool, bool, u32, u32);
#[cfg(feature = "alloc")]
#[cfg(any(feature = "std", feature = "cache"))]
type Crc64Key = (u64, u64, bool, bool, u64, u64);

// Cache value types for custom algorithms - stores the generated table
#[cfg(feature = "alloc")]
#[cfg(any(feature = "std", feature = "cache"))]
type Crc5CacheValue = &'static [[u32; 256]; 16];
#[cfg(feature = "alloc")]
#[cfg(any(feature = "std", feature = "cache"))]
type Crc8CacheValue = &'static [[u32; 256]; 16];
#[cfg(feature = "alloc")]
#[cfg(any(feature = "std", feature = "cache"))]
type Crc16CacheValue = &'static [[u16; 256]; 16];
#[cfg(feature = "alloc")]
#[cfg(any(feature = "std", feature = "cache"))]
type Crc31CacheValue = &'static [[u32; 256]; 16];
#[cfg(feature = "alloc")]
#[cfg(any(feature = "std", feature = "cache"))]
type Crc32CacheValue = &'static [[u32; 256]; 16];
#[cfg(feature = "alloc")]
#[cfg(any(feature = "std", feature = "cache"))]
type Crc64CacheValue = &'static [[u64; 256]; 16];

// Global caches for custom algorithms (spin::Once + hashbrown, no_std friendly)
#[cfg(all(feature = "alloc", any(feature = "std", feature = "cache")))]
static CUSTOM_CRC5_CACHE: Once<Mutex<HashMap<Crc5Key, Crc5CacheValue>>> = Once::new();
#[cfg(all(feature = "alloc", any(feature = "std", feature = "cache")))]
static CUSTOM_CRC8_CACHE: Once<Mutex<HashMap<Crc8Key, Crc8CacheValue>>> = Once::new();
#[cfg(all(feature = "alloc", any(feature = "std", feature = "cache")))]
static CUSTOM_CRC16_CACHE: Once<Mutex<HashMap<Crc16Key, Crc16CacheValue>>> = Once::new();
#[cfg(all(feature = "alloc", any(feature = "std", feature = "cache")))]
static CUSTOM_CRC31_CACHE: Once<Mutex<HashMap<Crc31Key, Crc31CacheValue>>> = Once::new();
#[cfg(all(feature = "alloc", any(feature = "std", feature = "cache")))]
static CUSTOM_CRC32_CACHE: Once<Mutex<HashMap<Crc32Key, Crc32CacheValue>>> = Once::new();
#[cfg(all(feature = "alloc", any(feature = "std", feature = "cache")))]
static CUSTOM_CRC64_CACHE: Once<Mutex<HashMap<Crc64Key, Crc64CacheValue>>> = Once::new();

// ============================================================================
// Main dispatch function
// ============================================================================

pub(crate) fn update(state: u64, data: &[u8], params: &CrcParams) -> u64 {
    match params.width {
        5 => update_crc5(state as u8, data, params) as u64,
        8 => update_crc8(state as u8, data, params) as u64,
        16 => update_crc16(state as u16, data, params) as u64,
        31 => update_crc31(state as u32, data, params) as u64,
        32 => update_crc32(state as u32, data, params) as u64,
        64 => update_crc64(state, data, params),
        // `CrcParams` fields are public, so an invalid width is reachable
        // from safe code; return the state unchanged instead of UB.
        _ => state,
    }
}

// ============================================================================
// CRC-5 dispatch
// ============================================================================

/// Finish a sub-32-bit CRC computed in 32-bit space.
///
/// `width` is 5, 8 or 31. Reflected values live unshifted, forward values are
/// left-aligned; the mask/shift pair is derived from `width` so the six
/// `update_crc{5,8,31}[_custom]` tails share one implementation.
#[inline(always)]
fn finish_scaled_u32(
    state: u32,
    table: &[[u32; 256]; 16],
    refin: bool,
    data: &[u8],
    width: u8,
) -> u32 {
    let mask = ((1u64 << width) - 1) as u32;
    if refin {
        native_update_u32(state, table, refin, data) & mask
    } else {
        let shift = 32 - width;
        (native_update_u32((state & mask) << shift, table, refin, data) >> shift) & mask
    }
}

#[allow(unreachable_code)] // all arms return when the width tables are disabled
fn update_crc5(state: u8, data: &[u8], params: &CrcParams) -> u8 {
    let (table, refin) = match params.algorithm {
        #[cfg(feature = "tables-crc5")]
        CrcAlgorithm::Crc5Usb => (&tables::crc5::CRC5_USB_TABLE, true),
        #[cfg(feature = "tables-crc5")]
        CrcAlgorithm::Crc5EpcC1G2 => (&tables::crc5::CRC5_EPC_C1G2_TABLE, false),
        #[cfg(feature = "tables-crc5")]
        CrcAlgorithm::Crc5G704 => (&tables::crc5::CRC5_G_704_TABLE, true),
        CrcAlgorithm::CrcCustom => {
            return update_crc5_custom(state, data, params);
        }
        #[cfg(not(feature = "tables-crc5"))]
        _ => return update_crc5_custom(state, data, params),
        #[cfg(feature = "tables-crc5")]
        _ => unsafe { core::hint::unreachable_unchecked() },
    };

    finish_scaled_u32(state as u32, table, refin, data, 5) as u8
}

#[cfg(feature = "alloc")]
fn update_crc5_custom(state: u8, data: &[u8], params: &CrcParams) -> u8 {
    extern crate alloc;
    use alloc::boxed::Box;

    let refin = params.refin;

    #[cfg(any(feature = "std", feature = "cache"))]
    let table: &'static [[u32; 256]; 16] = {
        let key: Crc5Key = (
            params.poly as u32,
            params.init as u32,
            params.refin,
            params.refout,
            params.xorout as u32,
            params.check as u32,
        );

        let cache = CUSTOM_CRC5_CACHE.call_once(|| Mutex::new(HashMap::new()));
        let mut cache_guard = cache.lock();

        cache_guard.entry(key).or_insert_with(|| {
            let table = generate_table_u32(params.width, params.poly as u32, refin);
            Box::leak(Box::new(table))
        })
    };

    #[cfg(not(any(feature = "std", feature = "cache")))]
    let table: &'static [[u32; 256]; 16] = {
        let table = generate_table_u32(params.width, params.poly as u32, refin);
        Box::leak(Box::new(table))
    };

    finish_scaled_u32(state as u32, table, refin, data, 5) as u8
}

#[cfg(not(feature = "alloc"))]
fn update_crc5_custom(_state: u8, _data: &[u8], _params: &CrcParams) -> u8 {
    _state
}

// ============================================================================
// CRC-8 dispatch
// ============================================================================

#[allow(unreachable_code)] // all arms return when the width tables are disabled
fn update_crc8(state: u8, data: &[u8], params: &CrcParams) -> u8 {
    let (table, refin) = match params.algorithm {
        #[cfg(feature = "tables-crc8")]
        CrcAlgorithm::Crc8Smbus => (&tables::crc8::CRC8_SMBUS_TABLE, false),
        #[cfg(feature = "tables-crc8")]
        CrcAlgorithm::Crc8I4321 => (&tables::crc8::CRC8_I_432_1_TABLE, false),
        #[cfg(feature = "tables-crc8")]
        CrcAlgorithm::Crc8Rohc => (&tables::crc8::CRC8_ROHC_TABLE, true),
        #[cfg(feature = "tables-crc8")]
        CrcAlgorithm::Crc8GsmA => (&tables::crc8::CRC8_GSM_A_TABLE, false),
        #[cfg(feature = "tables-crc8")]
        CrcAlgorithm::Crc8MifareMad => (&tables::crc8::CRC8_MIFARE_MAD_TABLE, false),
        #[cfg(feature = "tables-crc8")]
        CrcAlgorithm::Crc8ICode => (&tables::crc8::CRC8_I_CODE_TABLE, false),
        #[cfg(feature = "tables-crc8")]
        CrcAlgorithm::Crc8Hitag => (&tables::crc8::CRC8_HITAG_TABLE, false),
        #[cfg(feature = "tables-crc8")]
        CrcAlgorithm::Crc8SaeJ1850 => (&tables::crc8::CRC8_SAE_J1850_TABLE, false),
        #[cfg(feature = "tables-crc8")]
        CrcAlgorithm::Crc8Tech3250 => (&tables::crc8::CRC8_TECH_3250_TABLE, true),
        #[cfg(feature = "tables-crc8")]
        CrcAlgorithm::Crc8Opensafety => (&tables::crc8::CRC8_OPENSAFETY_TABLE, false),
        #[cfg(feature = "tables-crc8")]
        CrcAlgorithm::Crc8Autosar => (&tables::crc8::CRC8_AUTOSAR_TABLE, false),
        #[cfg(feature = "tables-crc8")]
        CrcAlgorithm::Crc8MaximDow => (&tables::crc8::CRC8_MAXIM_DOW_TABLE, true),
        #[cfg(feature = "tables-crc8")]
        CrcAlgorithm::Crc8Nrsc5 => (&tables::crc8::CRC8_NRSC_5_TABLE, false),
        #[cfg(feature = "tables-crc8")]
        CrcAlgorithm::Crc8Darc => (&tables::crc8::CRC8_DARC_TABLE, true),
        #[cfg(feature = "tables-crc8")]
        CrcAlgorithm::Crc8GsmB => (&tables::crc8::CRC8_GSM_B_TABLE, false),
        #[cfg(feature = "tables-crc8")]
        CrcAlgorithm::Crc8Lte => (&tables::crc8::CRC8_LTE_TABLE, false),
        #[cfg(feature = "tables-crc8")]
        CrcAlgorithm::Crc8Wcdma => (&tables::crc8::CRC8_WCDMA_TABLE, true),
        #[cfg(feature = "tables-crc8")]
        CrcAlgorithm::Crc8Cdma2000 => (&tables::crc8::CRC8_CDMA2000_TABLE, false),
        #[cfg(feature = "tables-crc8")]
        CrcAlgorithm::Crc8Bluetooth => (&tables::crc8::CRC8_BLUETOOTH_TABLE, true),
        #[cfg(feature = "tables-crc8")]
        CrcAlgorithm::Crc8DvbS2 => (&tables::crc8::CRC8_DVB_S2_TABLE, false),
        CrcAlgorithm::CrcCustom => {
            return update_crc8_custom(state, data, params);
        }
        #[cfg(not(feature = "tables-crc8"))]
        _ => return update_crc8_custom(state, data, params),
        #[cfg(feature = "tables-crc8")]
        _ => unsafe { core::hint::unreachable_unchecked() },
    };

    finish_scaled_u32(state as u32, table, refin, data, 8) as u8
}

#[cfg(feature = "alloc")]
fn update_crc8_custom(state: u8, data: &[u8], params: &CrcParams) -> u8 {
    extern crate alloc;
    use alloc::boxed::Box;

    let refin = params.refin;

    #[cfg(any(feature = "std", feature = "cache"))]
    let table: &'static [[u32; 256]; 16] = {
        let key: Crc8Key = (
            params.poly as u32,
            params.init as u32,
            params.refin,
            params.refout,
            params.xorout as u32,
            params.check as u32,
        );

        let cache = CUSTOM_CRC8_CACHE.call_once(|| Mutex::new(HashMap::new()));
        let mut cache_guard = cache.lock();

        cache_guard.entry(key).or_insert_with(|| {
            let table = generate_table_u32(params.width, params.poly as u32, refin);
            Box::leak(Box::new(table))
        })
    };

    #[cfg(not(any(feature = "std", feature = "cache")))]
    let table: &'static [[u32; 256]; 16] = {
        let table = generate_table_u32(params.width, params.poly as u32, refin);
        Box::leak(Box::new(table))
    };

    finish_scaled_u32(state as u32, table, refin, data, 8) as u8
}

#[cfg(not(feature = "alloc"))]
fn update_crc8_custom(_state: u8, _data: &[u8], _params: &CrcParams) -> u8 {
    _state
}

// ============================================================================
// CRC-31 dispatch
// ============================================================================

#[allow(unreachable_code)] // all arms return when the width tables are disabled
fn update_crc31(state: u32, data: &[u8], params: &CrcParams) -> u32 {
    let (table, refin) = match params.algorithm {
        #[cfg(feature = "tables-crc31")]
        CrcAlgorithm::Crc31Philips => (&tables::crc31::CRC31_PHILIPS_TABLE, false),
        CrcAlgorithm::CrcCustom => {
            return update_crc31_custom(state, data, params);
        }
        #[cfg(not(feature = "tables-crc31"))]
        _ => return update_crc31_custom(state, data, params),
        #[cfg(feature = "tables-crc31")]
        _ => unsafe { core::hint::unreachable_unchecked() },
    };

    finish_scaled_u32(state, table, refin, data, 31)
}

#[cfg(feature = "alloc")]
fn update_crc31_custom(state: u32, data: &[u8], params: &CrcParams) -> u32 {
    extern crate alloc;
    use alloc::boxed::Box;

    let refin = params.refin;

    #[cfg(any(feature = "std", feature = "cache"))]
    let table: &'static [[u32; 256]; 16] = {
        let key: Crc31Key = (
            params.poly as u32,
            params.init as u32,
            params.refin,
            params.refout,
            params.xorout as u32,
            params.check as u32,
        );

        let cache = CUSTOM_CRC31_CACHE.call_once(|| Mutex::new(HashMap::new()));
        let mut cache_guard = cache.lock();

        cache_guard.entry(key).or_insert_with(|| {
            let table = generate_table_u32(params.width, params.poly as u32, refin);
            Box::leak(Box::new(table))
        })
    };

    #[cfg(not(any(feature = "std", feature = "cache")))]
    let table: &'static [[u32; 256]; 16] = {
        let table = generate_table_u32(params.width, params.poly as u32, refin);
        Box::leak(Box::new(table))
    };

    finish_scaled_u32(state, table, refin, data, 31)
}

#[cfg(not(feature = "alloc"))]
fn update_crc31_custom(_state: u32, _data: &[u8], _params: &CrcParams) -> u32 {
    _state
}

// ============================================================================
// CRC-16 dispatch
// ============================================================================

#[allow(unreachable_code)] // all arms return when the width tables are disabled
fn update_crc16(state: u16, data: &[u8], params: &CrcParams) -> u16 {
    let (table, refin) = match params.algorithm {
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16Arc => (&tables::crc16::CRC16_ARC_TABLE, true),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16Cdma2000 => (&tables::crc16::CRC16_CDMA2000_TABLE, false),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16Cms => (&tables::crc16::CRC16_CMS_TABLE, false),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16Dds110 => (&tables::crc16::CRC16_DDS_110_TABLE, false),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16DectR => (&tables::crc16::CRC16_DECT_R_TABLE, false),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16DectX => (&tables::crc16::CRC16_DECT_X_TABLE, false),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16Dnp => (&tables::crc16::CRC16_DNP_TABLE, true),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16En13757 => (&tables::crc16::CRC16_EN_13757_TABLE, false),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16Genibus => (&tables::crc16::CRC16_GENIBUS_TABLE, false),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16Gsm => (&tables::crc16::CRC16_GSM_TABLE, false),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16Ibm3740 => (&tables::crc16::CRC16_IBM_3740_TABLE, false),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16IbmSdlc => (&tables::crc16::CRC16_IBM_SDLC_TABLE, true),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16IsoIec144433A => (&tables::crc16::CRC16_ISO_IEC_14443_3_A_TABLE, true),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16Kermit => (&tables::crc16::CRC16_KERMIT_TABLE, true),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16Lj1200 => (&tables::crc16::CRC16_LJ1200_TABLE, false),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16M17 => (&tables::crc16::CRC16_M17_TABLE, false),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16MaximDow => (&tables::crc16::CRC16_MAXIM_DOW_TABLE, true),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16Mcrf4xx => (&tables::crc16::CRC16_MCRF4XX_TABLE, true),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16Modbus => (&tables::crc16::CRC16_MODBUS_TABLE, true),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16Nrsc5 => (&tables::crc16::CRC16_NRSC_5_TABLE, true),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16OpensafetyA => (&tables::crc16::CRC16_OPENSAFETY_A_TABLE, false),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16OpensafetyB => (&tables::crc16::CRC16_OPENSAFETY_B_TABLE, false),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16Profibus => (&tables::crc16::CRC16_PROFIBUS_TABLE, false),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16Riello => (&tables::crc16::CRC16_RIELLO_TABLE, true),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16SpiFujitsu => (&tables::crc16::CRC16_SPI_FUJITSU_TABLE, false),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16T10Dif => (&tables::crc16::CRC16_T10_DIF_TABLE, false),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16Teledisk => (&tables::crc16::CRC16_TELEDISK_TABLE, false),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16Tms37157 => (&tables::crc16::CRC16_TMS37157_TABLE, true),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16Umts => (&tables::crc16::CRC16_UMTS_TABLE, false),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16Usb => (&tables::crc16::CRC16_USB_TABLE, true),
        #[cfg(feature = "tables-crc16")]
        CrcAlgorithm::Crc16Xmodem => (&tables::crc16::CRC16_XMODEM_TABLE, false),
        CrcAlgorithm::CrcCustom => {
            return update_crc16_custom(state, data, params);
        }
        #[cfg(not(feature = "tables-crc16"))]
        _ => return update_crc16_custom(state, data, params),
        #[cfg(feature = "tables-crc16")]
        _ => unsafe { core::hint::unreachable_unchecked() },
    };

    native_update_u16(state, table, refin, data)
}

#[cfg(feature = "alloc")]
fn update_crc16_custom(state: u16, data: &[u8], params: &CrcParams) -> u16 {
    extern crate alloc;
    use alloc::boxed::Box;

    let refin = params.refin;

    #[cfg(any(feature = "std", feature = "cache"))]
    let table: &'static [[u16; 256]; 16] = {
        let key: Crc16Key = (
            params.poly as u16,
            params.init as u16,
            params.refin,
            params.refout,
            params.xorout as u16,
            params.check as u16,
        );

        #[cfg(any(feature = "std", feature = "cache"))]
        {
            let cache = CUSTOM_CRC16_CACHE.call_once(|| Mutex::new(HashMap::new()));
            let mut cache_guard = cache.lock();

            cache_guard.entry(key).or_insert_with(|| {
                let table = generate_table_u16(params.width, params.poly as u16, refin);
                Box::leak(Box::new(table))
            })
        }
    };

    #[cfg(not(any(feature = "std", feature = "cache")))]
    let table: &'static [[u16; 256]; 16] = {
        let table = generate_table_u16(params.width, params.poly as u16, refin);
        Box::leak(Box::new(table))
    };

    native_update_u16(state, table, refin, data)
}

#[cfg(not(feature = "alloc"))]
fn update_crc16_custom(_state: u16, _data: &[u8], _params: &CrcParams) -> u16 {
    // No alloc: custom CRC not supported, return state unchanged (panic-free)
    _state
}

// ============================================================================
// CRC-32 dispatch
// ============================================================================

#[allow(unreachable_code)] // all arms return when the width tables are disabled
fn update_crc32(state: u32, data: &[u8], params: &CrcParams) -> u32 {
    let (table, refin) = match params.algorithm {
        #[cfg(feature = "tables-crc32")]
        CrcAlgorithm::Crc32Aixm => (&tables::crc32::CRC32_AIXM_TABLE, false),
        #[cfg(feature = "tables-crc32")]
        CrcAlgorithm::Crc32Autosar => (&tables::crc32::CRC32_AUTOSAR_TABLE, true),
        #[cfg(feature = "tables-crc32")]
        CrcAlgorithm::Crc32Base91D => (&tables::crc32::CRC32_BASE91_D_TABLE, true),
        #[cfg(feature = "tables-crc32")]
        CrcAlgorithm::Crc32Bzip2 => (&tables::crc32::CRC32_BZIP2_TABLE, false),
        #[cfg(feature = "tables-crc32")]
        CrcAlgorithm::Crc32CdRomEdc => (&tables::crc32::CRC32_CD_ROM_EDC_TABLE, true),
        #[cfg(feature = "tables-crc32")]
        CrcAlgorithm::Crc32Cksum => (&tables::crc32::CRC32_CKSUM_TABLE, false),
        #[cfg(feature = "tables-crc32")]
        CrcAlgorithm::Crc32Iscsi => (&tables::crc32::CRC32_ISCSI_TABLE, true),
        #[cfg(feature = "tables-crc32")]
        CrcAlgorithm::Crc32IsoHdlc => (&tables::crc32::CRC32_ISO_HDLC_TABLE, true),
        #[cfg(feature = "tables-crc32")]
        CrcAlgorithm::Crc32Jamcrc => (&tables::crc32::CRC32_JAMCRC_TABLE, true),
        #[cfg(feature = "tables-crc32")]
        CrcAlgorithm::Crc32Mef => (&tables::crc32::CRC32_MEF_TABLE, true),
        #[cfg(feature = "tables-crc32")]
        CrcAlgorithm::Crc32Mpeg2 => (&tables::crc32::CRC32_MPEG_2_TABLE, false),
        #[cfg(feature = "tables-crc32")]
        CrcAlgorithm::Crc32Xfer => (&tables::crc32::CRC32_XFER_TABLE, false),
        CrcAlgorithm::CrcCustom => {
            return update_crc32_custom(state, data, params);
        }
        #[cfg(not(feature = "tables-crc32"))]
        _ => return update_crc32_custom(state, data, params),
        #[cfg(feature = "tables-crc32")]
        _ => unsafe { core::hint::unreachable_unchecked() },
    };

    native_update_u32(state, table, refin, data)
}

#[cfg(feature = "alloc")]
fn update_crc32_custom(state: u32, data: &[u8], params: &CrcParams) -> u32 {
    extern crate alloc;
    use alloc::boxed::Box;

    let refin = params.refin;

    #[cfg(any(feature = "std", feature = "cache"))]
    let table: &'static [[u32; 256]; 16] = {
        let key: Crc32Key = (
            params.poly as u32,
            params.init as u32,
            params.refin,
            params.refout,
            params.xorout as u32,
            params.check as u32,
        );

        #[cfg(any(feature = "std", feature = "cache"))]
        {
            let cache = CUSTOM_CRC32_CACHE.call_once(|| Mutex::new(HashMap::new()));
            let mut cache_guard = cache.lock();

            cache_guard.entry(key).or_insert_with(|| {
                let table = generate_table_u32(params.width, params.poly as u32, refin);
                Box::leak(Box::new(table))
            })
        }
    };

    #[cfg(not(any(feature = "std", feature = "cache")))]
    let table: &'static [[u32; 256]; 16] = {
        let table = generate_table_u32(params.width, params.poly as u32, refin);
        Box::leak(Box::new(table))
    };

    native_update_u32(state, table, refin, data)
}

#[cfg(not(feature = "alloc"))]
fn update_crc32_custom(_state: u32, _data: &[u8], _params: &CrcParams) -> u32 {
    _state
}

// ============================================================================
// CRC-64 dispatch
// ============================================================================

#[allow(unreachable_code)] // all arms return when the width tables are disabled
fn update_crc64(state: u64, data: &[u8], params: &CrcParams) -> u64 {
    let (table, refin) = match params.algorithm {
        #[cfg(feature = "tables-crc64")]
        CrcAlgorithm::Crc64Ecma182 => (&tables::crc64::CRC64_ECMA_182_TABLE, false),
        #[cfg(feature = "tables-crc64")]
        CrcAlgorithm::Crc64GoIso => (&tables::crc64::CRC64_GO_ISO_TABLE, true),
        #[cfg(feature = "tables-crc64")]
        CrcAlgorithm::Crc64Ms => (&tables::crc64::CRC64_MS_TABLE, true),
        #[cfg(feature = "tables-crc64")]
        CrcAlgorithm::Crc64Nvme => (&tables::crc64::CRC64_NVME_TABLE, true),
        #[cfg(feature = "tables-crc64")]
        CrcAlgorithm::Crc64Redis => (&tables::crc64::CRC64_REDIS_TABLE, true),
        #[cfg(feature = "tables-crc64")]
        CrcAlgorithm::Crc64We => (&tables::crc64::CRC64_WE_TABLE, false),
        #[cfg(feature = "tables-crc64")]
        CrcAlgorithm::Crc64Xz => (&tables::crc64::CRC64_XZ_TABLE, true),
        CrcAlgorithm::CrcCustom => {
            return update_crc64_custom(state, data, params);
        }
        #[cfg(not(feature = "tables-crc64"))]
        _ => return update_crc64_custom(state, data, params),
        #[cfg(feature = "tables-crc64")]
        _ => unsafe { core::hint::unreachable_unchecked() },
    };

    native_update_u64(state, table, refin, data)
}

#[cfg(feature = "alloc")]
fn update_crc64_custom(state: u64, data: &[u8], params: &CrcParams) -> u64 {
    extern crate alloc;
    use alloc::boxed::Box;

    let refin = params.refin;

    #[cfg(any(feature = "std", feature = "cache"))]
    let table: &'static [[u64; 256]; 16] = {
        let key: Crc64Key = (
            params.poly,
            params.init,
            params.refin,
            params.refout,
            params.xorout,
            params.check,
        );

        #[cfg(any(feature = "std", feature = "cache"))]
        {
            let cache = CUSTOM_CRC64_CACHE.call_once(|| Mutex::new(HashMap::new()));
            let mut cache_guard = cache.lock();

            cache_guard.entry(key).or_insert_with(|| {
                let table = generate_table_u64(params.width, params.poly, refin);
                Box::leak(Box::new(table))
            })
        }
    };

    #[cfg(not(any(feature = "std", feature = "cache")))]
    let table: &'static [[u64; 256]; 16] = {
        let table = generate_table_u64(params.width, params.poly, refin);
        Box::leak(Box::new(table))
    };

    native_update_u64(state, table, refin, data)
}

#[cfg(not(feature = "alloc"))]
fn update_crc64_custom(_state: u64, _data: &[u8], _params: &CrcParams) -> u64 {
    _state
}

// ============================================================================
// Native CRC Update Functions (Table<16> equivalent)
// ============================================================================

/// Native CRC-16 update function using 16-lane lookup tables.
///
/// Processes 16 bytes at a time for improved performance, then handles
/// remaining bytes with single-byte lookups.
pub(crate) fn native_update_u16(
    mut crc: u16,
    table: &[[u16; 256]; 16],
    reflect: bool,
    bytes: &[u8],
) -> u16 {
    let len = bytes.len();
    let mut i = 0;

    // Process 16 bytes at a time
    while i + 16 <= len {
        if reflect {
            let current0 = bytes[i] ^ (crc as u8);
            let current1 = bytes[i + 1] ^ ((crc >> 8) as u8);

            crc = table[0][bytes[i + 15] as usize]
                ^ table[1][bytes[i + 14] as usize]
                ^ table[2][bytes[i + 13] as usize]
                ^ table[3][bytes[i + 12] as usize]
                ^ table[4][bytes[i + 11] as usize]
                ^ table[5][bytes[i + 10] as usize]
                ^ table[6][bytes[i + 9] as usize]
                ^ table[7][bytes[i + 8] as usize]
                ^ table[8][bytes[i + 7] as usize]
                ^ table[9][bytes[i + 6] as usize]
                ^ table[10][bytes[i + 5] as usize]
                ^ table[11][bytes[i + 4] as usize]
                ^ table[12][bytes[i + 3] as usize]
                ^ table[13][bytes[i + 2] as usize]
                ^ table[14][current1 as usize]
                ^ table[15][current0 as usize];
        } else {
            let current0 = bytes[i] ^ ((crc >> 8) as u8);
            let current1 = bytes[i + 1] ^ (crc as u8);

            crc = table[0][bytes[i + 15] as usize]
                ^ table[1][bytes[i + 14] as usize]
                ^ table[2][bytes[i + 13] as usize]
                ^ table[3][bytes[i + 12] as usize]
                ^ table[4][bytes[i + 11] as usize]
                ^ table[5][bytes[i + 10] as usize]
                ^ table[6][bytes[i + 9] as usize]
                ^ table[7][bytes[i + 8] as usize]
                ^ table[8][bytes[i + 7] as usize]
                ^ table[9][bytes[i + 6] as usize]
                ^ table[10][bytes[i + 5] as usize]
                ^ table[11][bytes[i + 4] as usize]
                ^ table[12][bytes[i + 3] as usize]
                ^ table[13][bytes[i + 2] as usize]
                ^ table[14][current1 as usize]
                ^ table[15][current0 as usize];
        }
        i += 16;
    }

    // Process remaining bytes one at a time
    if reflect {
        while i < len {
            let table_index = ((crc ^ bytes[i] as u16) & 0xFF) as usize;
            crc = table[0][table_index] ^ (crc >> 8);
            i += 1;
        }
    } else {
        while i < len {
            let table_index = (((crc >> 8) ^ bytes[i] as u16) & 0xFF) as usize;
            crc = table[0][table_index] ^ (crc << 8);
            i += 1;
        }
    }

    crc
}

/// Native CRC-32 update function using 16-lane lookup tables.
///
/// Processes 16 bytes at a time for improved performance, then handles
/// remaining bytes with single-byte lookups.
pub(crate) fn native_update_u32(
    mut crc: u32,
    table: &[[u32; 256]; 16],
    reflect: bool,
    bytes: &[u8],
) -> u32 {
    let len = bytes.len();
    let mut i = 0;

    // Process 16 bytes at a time
    while i + 16 <= len {
        if reflect {
            let current0 = bytes[i] ^ (crc as u8);
            let current1 = bytes[i + 1] ^ ((crc >> 8) as u8);
            let current2 = bytes[i + 2] ^ ((crc >> 16) as u8);
            let current3 = bytes[i + 3] ^ ((crc >> 24) as u8);

            crc = table[0][bytes[i + 15] as usize]
                ^ table[1][bytes[i + 14] as usize]
                ^ table[2][bytes[i + 13] as usize]
                ^ table[3][bytes[i + 12] as usize]
                ^ table[4][bytes[i + 11] as usize]
                ^ table[5][bytes[i + 10] as usize]
                ^ table[6][bytes[i + 9] as usize]
                ^ table[7][bytes[i + 8] as usize]
                ^ table[8][bytes[i + 7] as usize]
                ^ table[9][bytes[i + 6] as usize]
                ^ table[10][bytes[i + 5] as usize]
                ^ table[11][bytes[i + 4] as usize]
                ^ table[12][current3 as usize]
                ^ table[13][current2 as usize]
                ^ table[14][current1 as usize]
                ^ table[15][current0 as usize];
        } else {
            let current0 = bytes[i] ^ ((crc >> 24) as u8);
            let current1 = bytes[i + 1] ^ ((crc >> 16) as u8);
            let current2 = bytes[i + 2] ^ ((crc >> 8) as u8);
            let current3 = bytes[i + 3] ^ (crc as u8);

            crc = table[0][bytes[i + 15] as usize]
                ^ table[1][bytes[i + 14] as usize]
                ^ table[2][bytes[i + 13] as usize]
                ^ table[3][bytes[i + 12] as usize]
                ^ table[4][bytes[i + 11] as usize]
                ^ table[5][bytes[i + 10] as usize]
                ^ table[6][bytes[i + 9] as usize]
                ^ table[7][bytes[i + 8] as usize]
                ^ table[8][bytes[i + 7] as usize]
                ^ table[9][bytes[i + 6] as usize]
                ^ table[10][bytes[i + 5] as usize]
                ^ table[11][bytes[i + 4] as usize]
                ^ table[12][current3 as usize]
                ^ table[13][current2 as usize]
                ^ table[14][current1 as usize]
                ^ table[15][current0 as usize];
        }
        i += 16;
    }

    // Process remaining bytes one at a time
    if reflect {
        while i < len {
            let table_index = ((crc ^ bytes[i] as u32) & 0xFF) as usize;
            crc = table[0][table_index] ^ (crc >> 8);
            i += 1;
        }
    } else {
        while i < len {
            let table_index = (((crc >> 24) ^ bytes[i] as u32) & 0xFF) as usize;
            crc = table[0][table_index] ^ (crc << 8);
            i += 1;
        }
    }

    crc
}

/// Native CRC-64 update function using 16-lane lookup tables.
///
/// Processes 16 bytes at a time for improved performance, then handles
/// remaining bytes with single-byte lookups.
pub(crate) fn native_update_u64(
    mut crc: u64,
    table: &[[u64; 256]; 16],
    reflect: bool,
    bytes: &[u8],
) -> u64 {
    let len = bytes.len();
    let mut i = 0;

    // Process 16 bytes at a time
    while i + 16 <= len {
        if reflect {
            let current0 = bytes[i] ^ (crc as u8);
            let current1 = bytes[i + 1] ^ ((crc >> 8) as u8);
            let current2 = bytes[i + 2] ^ ((crc >> 16) as u8);
            let current3 = bytes[i + 3] ^ ((crc >> 24) as u8);
            let current4 = bytes[i + 4] ^ ((crc >> 32) as u8);
            let current5 = bytes[i + 5] ^ ((crc >> 40) as u8);
            let current6 = bytes[i + 6] ^ ((crc >> 48) as u8);
            let current7 = bytes[i + 7] ^ ((crc >> 56) as u8);

            crc = table[0][bytes[i + 15] as usize]
                ^ table[1][bytes[i + 14] as usize]
                ^ table[2][bytes[i + 13] as usize]
                ^ table[3][bytes[i + 12] as usize]
                ^ table[4][bytes[i + 11] as usize]
                ^ table[5][bytes[i + 10] as usize]
                ^ table[6][bytes[i + 9] as usize]
                ^ table[7][bytes[i + 8] as usize]
                ^ table[8][current7 as usize]
                ^ table[9][current6 as usize]
                ^ table[10][current5 as usize]
                ^ table[11][current4 as usize]
                ^ table[12][current3 as usize]
                ^ table[13][current2 as usize]
                ^ table[14][current1 as usize]
                ^ table[15][current0 as usize];
        } else {
            let current0 = bytes[i] ^ ((crc >> 56) as u8);
            let current1 = bytes[i + 1] ^ ((crc >> 48) as u8);
            let current2 = bytes[i + 2] ^ ((crc >> 40) as u8);
            let current3 = bytes[i + 3] ^ ((crc >> 32) as u8);
            let current4 = bytes[i + 4] ^ ((crc >> 24) as u8);
            let current5 = bytes[i + 5] ^ ((crc >> 16) as u8);
            let current6 = bytes[i + 6] ^ ((crc >> 8) as u8);
            let current7 = bytes[i + 7] ^ (crc as u8);

            crc = table[0][bytes[i + 15] as usize]
                ^ table[1][bytes[i + 14] as usize]
                ^ table[2][bytes[i + 13] as usize]
                ^ table[3][bytes[i + 12] as usize]
                ^ table[4][bytes[i + 11] as usize]
                ^ table[5][bytes[i + 10] as usize]
                ^ table[6][bytes[i + 9] as usize]
                ^ table[7][bytes[i + 8] as usize]
                ^ table[8][current7 as usize]
                ^ table[9][current6 as usize]
                ^ table[10][current5 as usize]
                ^ table[11][current4 as usize]
                ^ table[12][current3 as usize]
                ^ table[13][current2 as usize]
                ^ table[14][current1 as usize]
                ^ table[15][current0 as usize];
        }
        i += 16;
    }

    // Process remaining bytes one at a time
    if reflect {
        while i < len {
            let table_index = ((crc ^ bytes[i] as u64) & 0xFF) as usize;
            crc = table[0][table_index] ^ (crc >> 8);
            i += 1;
        }
    } else {
        while i < len {
            let table_index = (((crc >> 56) ^ bytes[i] as u64) & 0xFF) as usize;
            crc = table[0][table_index] ^ (crc << 8);
            i += 1;
        }
    }

    crc
}

// ============================================================================
// Property Tests for Native Implementation
// ============================================================================

#[cfg(test)]
mod property_tests {
    use crate::test::consts::{
        RUST_CRC16_ARC, RUST_CRC16_IBM_SDLC, RUST_CRC16_T10_DIF, RUST_CRC32_BZIP2,
        RUST_CRC32_ISCSI, RUST_CRC32_ISO_HDLC, RUST_CRC64_ECMA_182, RUST_CRC64_NVME, RUST_CRC64_XZ,
        TEST_CHECK_STRING,
    };
    use crate::test::miri_compatible_proptest_config;
    use crate::{checksum, checksum_with_params, CrcAlgorithm, CrcParams, Digest};
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(miri_compatible_proptest_config())]

        /// Feature: remove-crc-runtime-dependency, Property 1: Native Implementation Correctness
        /// *For any* supported CRC algorithm and *for any* byte sequence, the native implementation
        /// SHALL produce the same checksum as the `crc` crate reference implementation.
        /// **Validates: Requirements 2.2, 2.3, 4.2, 4.3, 6.2, 6.5**
        #[test]
        fn prop_native_crc16_reflected_matches_reference(data in proptest::collection::vec(any::<u8>(), 0..1024)) {
            // Test CRC-16/IBM-SDLC (reflected)
            let our_result = checksum(CrcAlgorithm::Crc16IbmSdlc, &data);
            let reference_result = RUST_CRC16_IBM_SDLC.checksum(&data) as u64;
            prop_assert_eq!(
                our_result, reference_result,
                "CRC-16/IBM-SDLC native mismatch for {} bytes: our=0x{:04X}, ref=0x{:04X}",
                data.len(), our_result, reference_result
            );
        }

        /// Feature: remove-crc-runtime-dependency, Property 1: Native Implementation Correctness
        /// *For any* supported CRC algorithm and *for any* byte sequence, the native implementation
        /// SHALL produce the same checksum as the `crc` crate reference implementation.
        /// **Validates: Requirements 2.2, 2.3, 4.2, 4.3, 6.2, 6.5**
        #[test]
        fn prop_native_crc16_forward_matches_reference(data in proptest::collection::vec(any::<u8>(), 0..1024)) {
            // Test CRC-16/T10-DIF (forward/non-reflected)
            let our_result = checksum(CrcAlgorithm::Crc16T10Dif, &data);
            let reference_result = RUST_CRC16_T10_DIF.checksum(&data) as u64;
            prop_assert_eq!(
                our_result, reference_result,
                "CRC-16/T10-DIF native mismatch for {} bytes: our=0x{:04X}, ref=0x{:04X}",
                data.len(), our_result, reference_result
            );
        }

        /// Feature: remove-crc-runtime-dependency, Property 1: Native Implementation Correctness
        /// *For any* supported CRC algorithm and *for any* byte sequence, the native implementation
        /// SHALL produce the same checksum as the `crc` crate reference implementation.
        /// **Validates: Requirements 2.2, 2.3, 4.2, 4.3, 6.2, 6.5**
        #[test]
        fn prop_native_crc32_reflected_matches_reference(data in proptest::collection::vec(any::<u8>(), 0..1024)) {
            // Test CRC-32/ISO-HDLC (reflected)
            let our_result = checksum(CrcAlgorithm::Crc32IsoHdlc, &data);
            let reference_result = RUST_CRC32_ISO_HDLC.checksum(&data) as u64;
            prop_assert_eq!(
                our_result, reference_result,
                "CRC-32/ISO-HDLC native mismatch for {} bytes: our=0x{:08X}, ref=0x{:08X}",
                data.len(), our_result, reference_result
            );
        }

        /// Feature: remove-crc-runtime-dependency, Property 1: Native Implementation Correctness
        /// *For any* supported CRC algorithm and *for any* byte sequence, the native implementation
        /// SHALL produce the same checksum as the `crc` crate reference implementation.
        /// **Validates: Requirements 2.2, 2.3, 4.2, 4.3, 6.2, 6.5**
        #[test]
        fn prop_native_crc32_forward_matches_reference(data in proptest::collection::vec(any::<u8>(), 0..1024)) {
            // Test CRC-32/BZIP2 (forward/non-reflected)
            let our_result = checksum(CrcAlgorithm::Crc32Bzip2, &data);
            let reference_result = RUST_CRC32_BZIP2.checksum(&data) as u64;
            prop_assert_eq!(
                our_result, reference_result,
                "CRC-32/BZIP2 native mismatch for {} bytes: our=0x{:08X}, ref=0x{:08X}",
                data.len(), our_result, reference_result
            );
        }

        /// Feature: remove-crc-runtime-dependency, Property 1: Native Implementation Correctness
        /// *For any* supported CRC algorithm and *for any* byte sequence, the native implementation
        /// SHALL produce the same checksum as the `crc` crate reference implementation.
        /// **Validates: Requirements 2.2, 2.3, 4.2, 4.3, 6.2, 6.5**
        #[test]
        fn prop_native_crc64_reflected_matches_reference(data in proptest::collection::vec(any::<u8>(), 0..1024)) {
            // Test CRC-64/XZ (reflected)
            let our_result = checksum(CrcAlgorithm::Crc64Xz, &data);
            let reference_result = RUST_CRC64_XZ.checksum(&data);
            prop_assert_eq!(
                our_result, reference_result,
                "CRC-64/XZ native mismatch for {} bytes: our=0x{:016X}, ref=0x{:016X}",
                data.len(), our_result, reference_result
            );
        }

        /// Feature: remove-crc-runtime-dependency, Property 1: Native Implementation Correctness
        /// *For any* supported CRC algorithm and *for any* byte sequence, the native implementation
        /// SHALL produce the same checksum as the `crc` crate reference implementation.
        /// **Validates: Requirements 2.2, 2.3, 4.2, 4.3, 6.2, 6.5**
        #[test]
        fn prop_native_crc64_forward_matches_reference(data in proptest::collection::vec(any::<u8>(), 0..1024)) {
            // Test CRC-64/ECMA-182 (forward/non-reflected)
            let our_result = checksum(CrcAlgorithm::Crc64Ecma182, &data);
            let reference_result = RUST_CRC64_ECMA_182.checksum(&data);
            prop_assert_eq!(
                our_result, reference_result,
                "CRC-64/ECMA-182 native mismatch for {} bytes: our=0x{:016X}, ref=0x{:016X}",
                data.len(), our_result, reference_result
            );
        }

        /// Feature: remove-crc-runtime-dependency, Property 3: Incremental Update Equivalence
        /// *For any* CRC algorithm and *for any* way of partitioning input data into chunks,
        /// computing the CRC incrementally via `Digest::update()` calls SHALL produce the same
        /// result as computing it in a single `checksum()` call.
        /// **Validates: Requirements 6.3, 6.5**
        #[test]
        fn prop_incremental_update_crc32_equivalence(
            data in proptest::collection::vec(any::<u8>(), 0..1024),
            split_point in 0usize..=1024usize
        ) {
            let split_point = split_point.min(data.len());
            let (part1, part2) = data.split_at(split_point);

            // Compute incrementally
            let mut digest = Digest::new(CrcAlgorithm::Crc32IsoHdlc);
            digest.update(part1);
            digest.update(part2);
            let incremental_result = digest.finalize();

            // Compute in one shot
            let single_result = checksum(CrcAlgorithm::Crc32IsoHdlc, &data);

            prop_assert_eq!(
                incremental_result, single_result,
                "CRC-32/ISO-HDLC incremental mismatch: incremental=0x{:08X}, single=0x{:08X}, split_point={}",
                incremental_result, single_result, split_point
            );
        }

        /// Feature: remove-crc-runtime-dependency, Property 3: Incremental Update Equivalence
        /// *For any* CRC algorithm and *for any* way of partitioning input data into chunks,
        /// computing the CRC incrementally via `Digest::update()` calls SHALL produce the same
        /// result as computing it in a single `checksum()` call.
        /// **Validates: Requirements 6.3, 6.5**
        #[test]
        fn prop_incremental_update_crc64_equivalence(
            data in proptest::collection::vec(any::<u8>(), 0..1024),
            split_point in 0usize..=1024usize
        ) {
            let split_point = split_point.min(data.len());
            let (part1, part2) = data.split_at(split_point);

            // Compute incrementally
            let mut digest = Digest::new(CrcAlgorithm::Crc64Nvme);
            digest.update(part1);
            digest.update(part2);
            let incremental_result = digest.finalize();

            // Compute in one shot
            let single_result = checksum(CrcAlgorithm::Crc64Nvme, &data);

            prop_assert_eq!(
                incremental_result, single_result,
                "CRC-64/NVME incremental mismatch: incremental=0x{:016X}, single=0x{:016X}, split_point={}",
                incremental_result, single_result, split_point
            );
        }

        /// Feature: remove-crc-runtime-dependency, Property 4: Custom Parameters Correctness
        /// *For any* valid custom CRC parameters (width 16, 32, or 64) and *for any* byte sequence,
        /// the native implementation SHALL produce the same checksum as the `crc` crate when
        /// configured with equivalent parameters.
        /// **Validates: Requirements 5.1, 6.4**
        #[test]
        fn prop_custom_params_crc16_matches_reference(data in proptest::collection::vec(any::<u8>(), 0..1024)) {
            // Custom CRC-16 parameters equivalent to CRC-16/ARC
            let custom_params = CrcParams::new(
                "CRC-16/CUSTOM-ARC",
                16,
                0x8005,  // poly
                0x0000,  // init
                true,    // refin
                0x0000,  // xorout
                0xBB3D,  // check
            );
            let our_result = checksum_with_params(custom_params, &data);
            let reference_result = RUST_CRC16_ARC.checksum(&data) as u64;
            prop_assert_eq!(
                our_result, reference_result,
                "CRC-16 custom params mismatch for {} bytes: our=0x{:04X}, ref=0x{:04X}",
                data.len(), our_result, reference_result
            );
        }

        /// Feature: remove-crc-runtime-dependency, Property 4: Custom Parameters Correctness
        /// *For any* valid custom CRC parameters (width 16, 32, or 64) and *for any* byte sequence,
        /// the native implementation SHALL produce the same checksum as the `crc` crate when
        /// configured with equivalent parameters.
        /// **Validates: Requirements 5.1, 6.4**
        #[test]
        fn prop_custom_params_crc32_matches_reference(data in proptest::collection::vec(any::<u8>(), 0..1024)) {
            // Custom CRC-32 parameters equivalent to CRC-32/ISCSI
            let custom_params = CrcParams::new(
                "CRC-32/CUSTOM-ISCSI",
                32,
                0x1EDC6F41,  // poly
                0xFFFFFFFF,  // init
                true,        // refin
                0xFFFFFFFF,  // xorout
                0xE3069283,  // check
            );
            let our_result = checksum_with_params(custom_params, &data);
            let reference_result = RUST_CRC32_ISCSI.checksum(&data) as u64;
            prop_assert_eq!(
                our_result, reference_result,
                "CRC-32 custom params mismatch for {} bytes: our=0x{:08X}, ref=0x{:08X}",
                data.len(), our_result, reference_result
            );
        }

        /// Feature: remove-crc-runtime-dependency, Property 4: Custom Parameters Correctness
        /// *For any* valid custom CRC parameters (width 16, 32, or 64) and *for any* byte sequence,
        /// the native implementation SHALL produce the same checksum as the `crc` crate when
        /// configured with equivalent parameters.
        /// **Validates: Requirements 5.1, 6.4**
        #[test]
        fn prop_custom_params_crc64_matches_reference(data in proptest::collection::vec(any::<u8>(), 0..1024)) {
            // Custom CRC-64 parameters equivalent to CRC-64/NVME
            let custom_params = CrcParams::new(
                "CRC-64/CUSTOM-NVME",
                64,
                0xAD93D23594C93659,  // poly
                0xFFFFFFFFFFFFFFFF,  // init
                true,                 // refin
                0xFFFFFFFFFFFFFFFF,  // xorout
                0xAE8B14860A799888,  // check
            );
            let our_result = checksum_with_params(custom_params, &data);
            let reference_result = RUST_CRC64_NVME.checksum(&data);
            prop_assert_eq!(
                our_result, reference_result,
                "CRC-64 custom params mismatch for {} bytes: our=0x{:016X}, ref=0x{:016X}",
                data.len(), our_result, reference_result
            );
        }
    }

    /// Feature: remove-crc-runtime-dependency, Property 2: Check Value Verification
    /// *For any* known CRC algorithm constant, computing the CRC of the byte sequence
    /// `b"123456789"` SHALL produce the documented check value from the CRC catalogue specification.
    /// **Validates: Requirements 3.2, 3.3, 3.4, 3.5**
    #[test]
    fn test_check_values_crc16() {
        use crate::crc16::consts::*;

        let test_cases: &[(&str, CrcParams, u64)] = &[
            ("CRC-16/ARC", CRC16_ARC, 0xBB3D),
            ("CRC-16/CDMA2000", CRC16_CDMA2000, 0x4C06),
            ("CRC-16/CMS", CRC16_CMS, 0xAEE7),
            ("CRC-16/DDS-110", CRC16_DDS_110, 0x9ECF),
            ("CRC-16/DECT-R", CRC16_DECT_R, 0x007E),
            ("CRC-16/DECT-X", CRC16_DECT_X, 0x007F),
            ("CRC-16/DNP", CRC16_DNP, 0xEA82),
            ("CRC-16/EN-13757", CRC16_EN_13757, 0xC2B7),
            ("CRC-16/GENIBUS", CRC16_GENIBUS, 0xD64E),
            ("CRC-16/GSM", CRC16_GSM, 0xCE3C),
            ("CRC-16/IBM-3740", CRC16_IBM_3740, 0x29B1),
            ("CRC-16/IBM-SDLC", CRC16_IBM_SDLC, 0x906E),
            ("CRC-16/ISO-IEC-14443-3-A", CRC16_ISO_IEC_14443_3_A, 0xBF05),
            ("CRC-16/KERMIT", CRC16_KERMIT, 0x2189),
            ("CRC-16/LJ1200", CRC16_LJ1200, 0xBDF4),
            ("CRC-16/M17", CRC16_M17, 0x772B),
            ("CRC-16/MAXIM-DOW", CRC16_MAXIM_DOW, 0x44C2),
            ("CRC-16/MCRF4XX", CRC16_MCRF4XX, 0x6F91),
            ("CRC-16/MODBUS", CRC16_MODBUS, 0x4B37),
            ("CRC-16/NRSC-5", CRC16_NRSC_5, 0xA066),
            ("CRC-16/OPENSAFETY-A", CRC16_OPENSAFETY_A, 0x5D38),
            ("CRC-16/OPENSAFETY-B", CRC16_OPENSAFETY_B, 0x20FE),
            ("CRC-16/PROFIBUS", CRC16_PROFIBUS, 0xA819),
            ("CRC-16/RIELLO", CRC16_RIELLO, 0x63D0),
            ("CRC-16/SPI-FUJITSU", CRC16_SPI_FUJITSU, 0xE5CC),
            ("CRC-16/T10-DIF", CRC16_T10_DIF, 0xD0DB),
            ("CRC-16/TELEDISK", CRC16_TELEDISK, 0x0FB3),
            ("CRC-16/TMS37157", CRC16_TMS37157, 0x26B1),
            ("CRC-16/UMTS", CRC16_UMTS, 0xFEE8),
            ("CRC-16/USB", CRC16_USB, 0xB4C8),
            ("CRC-16/XMODEM", CRC16_XMODEM, 0x31C3),
        ];

        for (name, params, expected_check) in test_cases {
            let result = checksum_with_params(*params, TEST_CHECK_STRING);
            assert_eq!(
                result, *expected_check,
                "{} check value mismatch: got 0x{:04X}, expected 0x{:04X}",
                name, result, expected_check
            );
        }
    }

    /// Feature: remove-crc-runtime-dependency, Property 2: Check Value Verification
    /// *For any* known CRC algorithm constant, computing the CRC of the byte sequence
    /// `b"123456789"` SHALL produce the documented check value from the CRC catalogue specification.
    /// **Validates: Requirements 3.2, 3.3, 3.4, 3.5**
    #[test]
    fn test_check_values_crc32() {
        use crate::crc32::consts::*;

        let test_cases: &[(&str, CrcParams, u64)] = &[
            ("CRC-32/AIXM", CRC32_AIXM, 0x3010BF7F),
            ("CRC-32/AUTOSAR", CRC32_AUTOSAR, 0x1697D06A),
            ("CRC-32/BASE91-D", CRC32_BASE91_D, 0x87315576),
            ("CRC-32/BZIP2", CRC32_BZIP2, 0xFC891918),
            ("CRC-32/CD-ROM-EDC", CRC32_CD_ROM_EDC, 0x6EC2EDC4),
            ("CRC-32/CKSUM", CRC32_CKSUM, 0x765E7680),
            ("CRC-32/ISCSI", CRC32_ISCSI, 0xE3069283),
            ("CRC-32/ISO-HDLC", CRC32_ISO_HDLC, 0xCBF43926),
            ("CRC-32/JAMCRC", CRC32_JAMCRC, 0x340BC6D9),
            ("CRC-32/MEF", CRC32_MEF, 0xD2C22F51),
            ("CRC-32/MPEG-2", CRC32_MPEG_2, 0x0376E6E7),
            ("CRC-32/XFER", CRC32_XFER, 0xBD0BE338),
        ];

        for (name, params, expected_check) in test_cases {
            let result = checksum_with_params(*params, TEST_CHECK_STRING);
            assert_eq!(
                result, *expected_check,
                "{} check value mismatch: got 0x{:08X}, expected 0x{:08X}",
                name, result, expected_check
            );
        }
    }

    /// Feature: remove-crc-runtime-dependency, Property 2: Check Value Verification
    /// *For any* known CRC algorithm constant, computing the CRC of the byte sequence
    /// `b"123456789"` SHALL produce the documented check value from the CRC catalogue specification.
    /// **Validates: Requirements 3.2, 3.3, 3.4, 3.5**
    #[test]
    fn test_check_values_crc64() {
        use crate::crc64::consts::*;

        let test_cases: &[(&str, CrcParams, u64)] = &[
            ("CRC-64/ECMA-182", CRC64_ECMA_182, 0x6C40DF5F0B497347),
            ("CRC-64/GO-ISO", CRC64_GO_ISO, 0xB90956C775A41001),
            ("CRC-64/MS", CRC64_MS, 0x75D4B74F024ECEEA),
            ("CRC-64/NVME", CRC64_NVME, 0xAE8B14860A799888),
            ("CRC-64/REDIS", CRC64_REDIS, 0xE9C6D914C4B8D9CA),
            ("CRC-64/WE", CRC64_WE, 0x62EC59E3F1A4F00A),
            ("CRC-64/XZ", CRC64_XZ, 0x995DC9BBDF1939FA),
        ];

        for (name, params, expected_check) in test_cases {
            let result = checksum_with_params(*params, TEST_CHECK_STRING);
            assert_eq!(
                result, *expected_check,
                "{} check value mismatch: got 0x{:016X}, expected 0x{:016X}",
                name, result, expected_check
            );
        }
    }

    /// Software fallback static tables for the newly added CRC-5/CRC-8 variants
    /// SHALL produce the catalogue check values and match the `crc` crate
    /// reference over fixed inputs, exercising `software::update` directly
    /// (independent of host SIMD support).
    #[test]
    fn test_software_fallback_new_crc5_crc8_tables() {
        use crate::crc5::consts::{CRC5_EPC_C1G2, CRC5_G_704};
        use crate::crc8::consts::{
            CRC8_AUTOSAR, CRC8_BLUETOOTH, CRC8_CDMA2000, CRC8_DARC, CRC8_DVB_S2, CRC8_GSM_A,
            CRC8_GSM_B, CRC8_HITAG, CRC8_I_432_1, CRC8_I_CODE, CRC8_LTE, CRC8_MAXIM_DOW,
            CRC8_MIFARE_MAD, CRC8_NRSC_5, CRC8_OPENSAFETY, CRC8_ROHC, CRC8_SAE_J1850, CRC8_SMBUS,
            CRC8_TECH_3250, CRC8_WCDMA,
        };
        use crate::test::consts::{
            RUST_CRC5_EPC_C1G2, RUST_CRC5_G_704, RUST_CRC8_AUTOSAR, RUST_CRC8_BLUETOOTH,
            RUST_CRC8_CDMA2000, RUST_CRC8_DARC, RUST_CRC8_DVB_S2, RUST_CRC8_GSM_A, RUST_CRC8_GSM_B,
            RUST_CRC8_HITAG, RUST_CRC8_I_432_1, RUST_CRC8_I_CODE, RUST_CRC8_LTE,
            RUST_CRC8_MAXIM_DOW, RUST_CRC8_MIFARE_MAD, RUST_CRC8_NRSC_5, RUST_CRC8_OPENSAFETY,
            RUST_CRC8_ROHC, RUST_CRC8_SAE_J1850, RUST_CRC8_SMBUS, RUST_CRC8_TECH_3250,
            RUST_CRC8_WCDMA,
        };

        let test_cases: &[(&str, CrcParams, u64)] = &[
            ("CRC-5/EPC-C1G2", CRC5_EPC_C1G2, 0x00),
            ("CRC-5/G-704", CRC5_G_704, 0x07),
            ("CRC-8/SMBUS", CRC8_SMBUS, 0xF4),
            ("CRC-8/I-432-1", CRC8_I_432_1, 0xA1),
            ("CRC-8/ROHC", CRC8_ROHC, 0xD0),
            ("CRC-8/GSM-A", CRC8_GSM_A, 0x37),
            ("CRC-8/MIFARE-MAD", CRC8_MIFARE_MAD, 0x99),
            ("CRC-8/I-CODE", CRC8_I_CODE, 0x7E),
            ("CRC-8/HITAG", CRC8_HITAG, 0xB4),
            ("CRC-8/SAE-J1850", CRC8_SAE_J1850, 0x4B),
            ("CRC-8/TECH-3250", CRC8_TECH_3250, 0x97),
            ("CRC-8/OPENSAFETY", CRC8_OPENSAFETY, 0x3E),
            ("CRC-8/AUTOSAR", CRC8_AUTOSAR, 0xDF),
            ("CRC-8/MAXIM-DOW", CRC8_MAXIM_DOW, 0xA1),
            ("CRC-8/NRSC-5", CRC8_NRSC_5, 0xF7),
            ("CRC-8/DARC", CRC8_DARC, 0x15),
            ("CRC-8/GSM-B", CRC8_GSM_B, 0x94),
            ("CRC-8/LTE", CRC8_LTE, 0xEA),
            ("CRC-8/WCDMA", CRC8_WCDMA, 0x25),
            ("CRC-8/CDMA2000", CRC8_CDMA2000, 0xDA),
            ("CRC-8/BLUETOOTH", CRC8_BLUETOOTH, 0x26),
            ("CRC-8/DVB-S2", CRC8_DVB_S2, 0xBC),
        ];

        let mut pattern_256 = [0u8; 256];
        for (i, byte) in pattern_256.iter_mut().enumerate() {
            *byte = (i & 0xFF) as u8;
        }
        let inputs: &[&[u8]] = &[TEST_CHECK_STRING, b"", &pattern_256];

        for (name, params, expected_check) in test_cases {
            for input in inputs {
                let result = super::update(params.init, input, params) ^ params.xorout;
                let mut digest = match *name {
                    "CRC-5/EPC-C1G2" => RUST_CRC5_EPC_C1G2.digest(),
                    "CRC-5/G-704" => RUST_CRC5_G_704.digest(),
                    "CRC-8/SMBUS" => RUST_CRC8_SMBUS.digest(),
                    "CRC-8/I-432-1" => RUST_CRC8_I_432_1.digest(),
                    "CRC-8/ROHC" => RUST_CRC8_ROHC.digest(),
                    "CRC-8/GSM-A" => RUST_CRC8_GSM_A.digest(),
                    "CRC-8/MIFARE-MAD" => RUST_CRC8_MIFARE_MAD.digest(),
                    "CRC-8/I-CODE" => RUST_CRC8_I_CODE.digest(),
                    "CRC-8/HITAG" => RUST_CRC8_HITAG.digest(),
                    "CRC-8/SAE-J1850" => RUST_CRC8_SAE_J1850.digest(),
                    "CRC-8/TECH-3250" => RUST_CRC8_TECH_3250.digest(),
                    "CRC-8/OPENSAFETY" => RUST_CRC8_OPENSAFETY.digest(),
                    "CRC-8/AUTOSAR" => RUST_CRC8_AUTOSAR.digest(),
                    "CRC-8/MAXIM-DOW" => RUST_CRC8_MAXIM_DOW.digest(),
                    "CRC-8/NRSC-5" => RUST_CRC8_NRSC_5.digest(),
                    "CRC-8/DARC" => RUST_CRC8_DARC.digest(),
                    "CRC-8/GSM-B" => RUST_CRC8_GSM_B.digest(),
                    "CRC-8/LTE" => RUST_CRC8_LTE.digest(),
                    "CRC-8/WCDMA" => RUST_CRC8_WCDMA.digest(),
                    "CRC-8/CDMA2000" => RUST_CRC8_CDMA2000.digest(),
                    "CRC-8/BLUETOOTH" => RUST_CRC8_BLUETOOTH.digest(),
                    "CRC-8/DVB-S2" => RUST_CRC8_DVB_S2.digest(),
                    _ => unreachable!(),
                };
                digest.update(input);
                assert_eq!(
                    result,
                    digest.finalize() as u64,
                    "{} software fallback mismatch for {} bytes",
                    name,
                    input.len()
                );
            }
            assert_eq!(
                super::update(params.init, TEST_CHECK_STRING, params) ^ params.xorout,
                *expected_check,
                "{} software fallback check value mismatch",
                name
            );
        }
    }
}

// ============================================================================
// Unit Tests for Scalar Carryless-Multiply Core
// ============================================================================

/// Tests for [`super::carryless_mul_u64`], the scalar core behind every
/// `wasm32` `ArchOps::carryless_mul_*` lane combination. Host-runnable: the
/// helper is pure integer arithmetic with no target features.
#[cfg(test)]
mod carryless_tests {
    use super::carryless_mul_u64;
    #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
    use wasm_bindgen_test::wasm_bindgen_test as test;

    /// Deterministic xorshift64* stream (fixed seed): no RNG dependency.
    fn pseudo_random_stream(seed: u64, n: usize) -> Vec<u64> {
        let mut x = seed;
        (0..n)
            .map(|_| {
                x ^= x >> 12;
                x ^= x << 25;
                x ^= x >> 27;
                x = x.wrapping_mul(0x2545F4914F6CDD1D);
                x
            })
            .collect()
    }

    #[test]
    fn test_carryless_zero_annihilates() {
        assert_eq!(carryless_mul_u64(0, 0xDEADBEEFCAFEBABE), 0);
        assert_eq!(carryless_mul_u64(0xDEADBEEFCAFEBABE, 0), 0);
    }

    #[test]
    fn test_carryless_one_is_identity() {
        for v in [
            0,
            1,
            0x8000000000000000,
            0xFFFFFFFFFFFFFFFF,
            0x123456789ABCDEF0,
        ] {
            assert_eq!(carryless_mul_u64(1, v), v as u128, "1 * {v:#x}");
            assert_eq!(carryless_mul_u64(v, 1), v as u128, "{v:#x} * 1");
        }
    }

    #[test]
    fn test_carryless_msb_by_msb() {
        assert_eq!(
            carryless_mul_u64(0x8000000000000000, 0x8000000000000000),
            1u128 << 126
        );
    }

    #[test]
    fn test_carryless_all_ones_parity() {
        // Bit k of all-ones x all-ones is the parity of its term count:
        // set exactly at even k -> 0x5555...5555 across all 128 bits.
        let mut expected: u128 = 0;
        for k in (0..128).step_by(2) {
            expected |= 1 << k;
        }
        assert_eq!(
            carryless_mul_u64(0xFFFFFFFFFFFFFFFF, 0xFFFFFFFFFFFFFFFF),
            expected
        );
    }

    #[test]
    fn test_carryless_commutative_and_distributive() {
        let xs = pseudo_random_stream(0x9E3779B97F4A7C15, 128);
        for w in xs.windows(3) {
            let (a, b, c) = (w[0], w[1], w[2]);
            assert_eq!(carryless_mul_u64(a, b), carryless_mul_u64(b, a));
            assert_eq!(
                carryless_mul_u64(a ^ b, c),
                carryless_mul_u64(a, c) ^ carryless_mul_u64(b, c)
            );
            // Top product bit (126 = 63 + 63) set iff both MSB inputs set.
            let top = (carryless_mul_u64(a, b) >> 126) as u64;
            assert_eq!(top, (a >> 63) & (b >> 63));
            // Degree bound: deg(product) = deg(a) + deg(b).
            if a != 0 && b != 0 {
                let bitlen = (64 - a.leading_zeros()) + (64 - b.leading_zeros()) - 1;
                let product = carryless_mul_u64(a, b);
                assert_eq!(product >> (bitlen - 1), 1, "deg({a:#x}) + deg({b:#x})");
            }
        }
    }
}
